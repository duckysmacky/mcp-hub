//! Passing HTTP messages between a client and an upstream MCP server, for `http` mode and
//! remote servers. Only the headers listed here cross in either direction.

use std::{collections::BTreeMap, time::Duration};

use axum::{
    Json,
    body::{Body, Bytes},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::{
    StreamExt,
    stream::{self, BoxStream},
};
use serde_json::Value;
use sqlx::PgPool;
use zeroize::Zeroizing;

use super::{
    McpError, SESSION_HEADER, Target, ToolListPage, json_error, no_buffering, remember_tools,
};
use crate::{
    bridge::tools::{SseToolFilter, filter_tool_list},
    catalog::render_template,
    process::EnvValue,
};

const FORWARDED_REQUEST_HEADERS: [HeaderName; 5] = [
    header::CONTENT_TYPE,
    header::ACCEPT,
    HeaderName::from_static("mcp-protocol-version"),
    SESSION_HEADER,
    HeaderName::from_static("last-event-id"),
];
const FORWARDED_RESPONSE_HEADERS: [HeaderName; 5] = [
    header::CONTENT_TYPE,
    header::CACHE_CONTROL,
    header::RETRY_AFTER,
    HeaderName::from_static("mcp-protocol-version"),
    SESSION_HEADER,
];

pub const INVALID_ANSWER: McpError = McpError::BadRequest("the upstream sent an invalid response");

/// An upstream's response, whose body may still be arriving.
pub struct Answer {
    pub status: StatusCode,
    headers: HeaderMap,
    body: BoxStream<'static, reqwest::Result<Bytes>>,
}

impl Answer {
    /// `kept` lives as long as the body does, such as a guard that marks a request as running.
    pub fn new(response: reqwest::Response, kept: impl Send + 'static) -> Self {
        Self {
            status: response.status(),
            headers: response.headers().clone(),
            body: response
                .bytes_stream()
                .map(move |chunk| {
                    let _kept = &kept;
                    chunk
                })
                .boxed(),
        }
    }

    /// Ends the body once `stopped` resolves.
    pub fn until(mut self, stopped: impl Future<Output = ()> + Send + 'static) -> Self {
        self.body = self.body.take_until(Box::pin(stopped)).boxed();
        self
    }

    pub fn session_id(&self) -> Option<&str> {
        self.headers.get(SESSION_HEADER)?.to_str().ok()
    }

    fn has_content_type(&self, media_type: &str) -> bool {
        self.headers
            .get(header::CONTENT_TYPE)
            .and_then(|value| value.to_str().ok())
            .is_some_and(|value| value.starts_with(media_type))
    }

    fn is_event_stream(&self) -> bool {
        self.has_content_type("text/event-stream")
    }

    fn response_builder(&self) -> axum::http::response::Builder {
        let mut builder = Response::builder().status(self.status);
        for name in &FORWARDED_RESPONSE_HEADERS {
            for value in self.headers.get_all(name) {
                builder = builder.header(name, value);
            }
        }
        if self.is_event_stream() {
            let (name, value) = no_buffering();
            builder = builder.header(name, value);
        }
        builder
    }

    /// Reads the whole body, or `None` if it's over the limit or the read fails.
    async fn read_bounded(mut self, max_bytes: usize) -> Option<Vec<u8>> {
        let mut body = Vec::new();
        while let Some(chunk) = self.body.next().await {
            body.extend_from_slice(&chunk.ok()?);
            if body.len() > max_bytes {
                return None;
            }
        }
        Some(body)
    }
}

/// The client's headers that go upstream. Its `Authorization` and cookies never do.
pub fn forwarded_headers(client: &HeaderMap) -> HeaderMap {
    let mut forwarded = HeaderMap::new();
    for name in &FORWARDED_REQUEST_HEADERS {
        for value in client.get_all(name) {
            forwarded.append(name, value.clone());
        }
    }
    forwarded
}

/// Adds the headers that carry the user's values. A template whose var isn't set is skipped,
/// and the upstream reports the missing credential itself.
pub fn add_credentials(
    headers: &mut HeaderMap,
    templates: &BTreeMap<String, String>,
    values: &[EnvValue],
) -> Result<(), McpError> {
    for (name, template) in templates {
        let Some(rendered) = render_template(template, values) else {
            continue;
        };
        let name = HeaderName::try_from(name.as_str())
            .map_err(|_| McpError::BadRequest("a header name of this server is not valid"))?;
        headers.insert(name, secret_header(&rendered)?);
    }
    Ok(())
}

pub fn secret_header(text: &Zeroizing<String>) -> Result<HeaderValue, McpError> {
    let mut value = HeaderValue::from_str(text)
        .map_err(|_| McpError::BadRequest("an env value can't be sent as a request header"))?;
    value.set_sensitive(true);
    Ok(value)
}

/// Sends a request upstream. The body is streamed later, so `timeout` only covers the time
/// until the response headers arrive. `None` if the upstream can't be reached: the error isn't
/// logged, as it could include the request's URL.
pub async fn send(
    request: reqwest::RequestBuilder,
    headers: HeaderMap,
    body: Option<String>,
    timeout: Duration,
) -> Option<reqwest::Response> {
    let mut request = request.headers(headers);
    if let Some(body) = body {
        request = request.body(body);
    }
    tokio::time::timeout(timeout, request.send())
        .await
        .ok()?
        .ok()
}

/// A failure only the client's user can do something about. Without an id there's nothing to
/// answer with a JSON-RPC error, so it's a 502.
pub fn failure(id: Option<&Value>, message: &str) -> Response {
    match id {
        Some(id) => json_error(id, message),
        None => (StatusCode::BAD_GATEWAY, Json(message)).into_response(),
    }
}

/// To an MCP client a 401 means "the hub's token is bad" and starts a new OAuth flow,
/// when it's really the user's upstream credential that was refused.
fn credentials_refused(status: StatusCode, id: Option<&Value>) -> Option<Response> {
    matches!(status, StatusCode::UNAUTHORIZED | StatusCode::FORBIDDEN).then(|| {
        failure(
            id,
            "the server refused the credentials; check this instance's values",
        )
    })
}

/// Passes the upstream's response on as it arrives, JSON or SSE.
pub fn respond(answer: Answer, id: Option<&Value>) -> Result<Response, McpError> {
    if let Some(refused) = credentials_refused(answer.status, id) {
        return Ok(refused);
    }
    answer
        .response_builder()
        .body(Body::from_stream(answer.body))
        .map_err(|_| INVALID_ANSWER)
}

/// Like [`respond`], for a client's `GET` stream. A resumed one can replay a tool list.
pub fn respond_stream(target: &Target<'_>, answer: Answer) -> Result<Response, McpError> {
    if !answer.is_event_stream() || !answer.status.is_success() {
        return respond(answer, None);
    }
    respond_filtered(target, answer, None)
}

/// Filters a `tools/list` response. It must never reach the client uninspected, so
/// anything that can't be read or is too large ends in an error instead.
pub async fn respond_tool_list(
    target: &Target<'_>,
    answer: Answer,
    id: &Value,
    page: ToolListPage,
) -> Result<Response, McpError> {
    if !answer.status.is_success() {
        return respond(answer, Some(id));
    }
    if answer.is_event_stream() {
        return respond_filtered(target, answer, Some(page));
    }
    if !answer.has_content_type("application/json") {
        return Ok(json_error(id, "the server sent an unreadable tool list"));
    }

    let builder = answer.response_builder();
    let Some(body) = answer.read_bounded(max_bytes(target)).await else {
        return Ok(json_error(
            id,
            "the server's tool list is too large to check",
        ));
    };
    let Ok(mut message) = serde_json::from_slice::<Value>(&body) else {
        return Ok(json_error(id, "the server sent an unreadable tool list"));
    };
    if let Some(seen) = filter_tool_list(&mut message, &target.instance.disabled_tools.0) {
        remember_tools(&target.state.pool, target.instance.id, &seen, page).await;
    }
    builder
        .body(Body::from(message.to_string()))
        .map_err(|_| INVALID_ANSWER)
}

fn max_bytes(target: &Target<'_>) -> usize {
    target.state.config.settings.limits.max_line_bytes
}

/// `page` is set when the stream answers a `tools/list`, whose tools are worth remembering.
fn respond_filtered(
    target: &Target<'_>,
    answer: Answer,
    page: Option<ToolListPage>,
) -> Result<Response, McpError> {
    let filter = SseToolFilter::new(target.instance.disabled_tools.0.clone(), max_bytes(target));
    let builder = answer.response_builder();
    let events = filtered_events(
        answer,
        filter,
        target.state.pool.clone(),
        target.instance.id,
        page,
    );
    builder
        .body(Body::from_stream(events))
        .map_err(|_| INVALID_ANSWER)
}

/// An SSE stream with every tool list filtered. Too large an event ends the stream with
/// an error, so the client sees a failed request and never an unfiltered list.
fn filtered_events(
    answer: Answer,
    filter: SseToolFilter,
    pool: PgPool,
    instance_id: i64,
    page: Option<ToolListPage>,
) -> impl futures::Stream<Item = std::io::Result<Vec<u8>>> {
    stream::try_unfold(
        (answer.body, filter, pool),
        move |(mut chunks, mut filter, pool)| async move {
            loop {
                let Some(chunk) = chunks.next().await else {
                    return Ok(None);
                };
                let chunk = chunk.map_err(std::io::Error::other)?;
                let output = filter
                    .push(&chunk)
                    .map_err(|_| std::io::Error::other("a tool list event is too large"))?;
                if let (Some(seen), Some(page)) = (&output.seen, page) {
                    remember_tools(&pool, instance_id, seen, page).await;
                }
                if !output.bytes.is_empty() {
                    return Ok(Some((output.bytes, (chunks, filter, pool))));
                }
            }
        },
    )
}
