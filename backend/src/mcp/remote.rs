//! `/mcp/{slug}` for remote servers: the same proxying as `http` mode, to a server the hub
//! doesn't run. The client and the server settle the spec version between themselves, so
//! statuses and bodies pass through as they are.

use std::{sync::Arc, time::Duration};

use axum::{
    http::{HeaderMap, HeaderName, Method, StatusCode, header},
    response::Response,
};
use serde_json::Value;
use zeroize::Zeroizing;

use super::{
    McpError, Message, SESSION_HEADER, Target, relay, required_session_id, tool_list_page,
};
use crate::{
    bridge::remote::RemoteUpstream,
    catalog::{RemoteAuth, RemoteServer},
    connect::{self, TokenRequest, TokenUnavailable},
};

/// Headers the 2026-07-28 spec repeats parts of the body in. The server checks that they
/// match it, and the hub never decides anything by them.
const MESSAGE_HEADERS: [HeaderName; 2] = [
    HeaderName::from_static("mcp-method"),
    HeaderName::from_static("mcp-name"),
];
const PARAM_HEADER_PREFIX: &str = "mcp-param-";

pub async fn post(
    target: &Target<'_>,
    server: &RemoteServer,
    headers: &HeaderMap,
    kind: Message,
    message: Value,
) -> Result<Response, McpError> {
    let id = message.get("id").cloned();
    let tool_list = tool_list_page(&message);
    let timeout = match kind {
        Message::Initialize => target.initialize_timeout(),
        _ => target.request_timeout(),
    };
    let request = Request {
        method: Method::POST,
        headers,
        body: Some(message.to_string()),
        timeout,
    };
    let answer = match send(target, server, request).await? {
        Ok(answer) => answer,
        Err(reason) => return Ok(relay::failure(id.as_ref(), &reason)),
    };
    match (tool_list, &id) {
        (Some(page), Some(id)) => relay::respond_tool_list(target, answer, id, page).await,
        _ => relay::respond(answer, id.as_ref()),
    }
}

pub async fn get(
    target: &Target<'_>,
    server: &RemoteServer,
    headers: &HeaderMap,
) -> Result<Response, McpError> {
    let request = Request {
        method: Method::GET,
        headers,
        body: None,
        timeout: target.request_timeout(),
    };
    match send(target, server, request).await? {
        Ok(answer) => relay::respond_stream(target, answer),
        Err(reason) => Ok(relay::failure(None, &reason)),
    }
}

pub async fn delete(
    target: &Target<'_>,
    server: &RemoteServer,
    headers: &HeaderMap,
) -> Result<Response, McpError> {
    let request = Request {
        method: Method::DELETE,
        headers,
        body: None,
        timeout: target.request_timeout(),
    };
    match send(target, server, request).await? {
        Ok(answer) => relay::respond(answer, None),
        Err(reason) => Ok(relay::failure(None, &reason)),
    }
}

struct Request<'a> {
    method: Method,
    headers: &'a HeaderMap,
    body: Option<String>,
    timeout: Duration,
}

/// Sends a request with the user's credentials. The inner error is for the client.
async fn send(
    target: &Target<'_>,
    server: &RemoteServer,
    request: Request<'_>,
) -> Result<Result<relay::Answer, String>, McpError> {
    let upstream = target
        .state
        .supervisor
        .remote(target.auth.user_id, target.instance.id);
    let session_id = known_session(&upstream, request.headers)?;

    let values = target.decrypt_env().await?;
    if let Err(reason) = target.check_required(&values) {
        return Ok(Err(reason));
    }
    let mut headers = relay::forwarded_headers(request.headers);
    for (name, value) in request.headers {
        if MESSAGE_HEADERS.contains(name) || name.as_str().starts_with(PARAM_HEADER_PREFIX) {
            headers.append(name, value.clone());
        }
    }
    relay::add_credentials(&mut headers, &server.headers, &values)?;
    drop(values);

    let mut token = None;
    if server.auth == RemoteAuth::Oauth {
        match access_token(target, server, None).await? {
            Ok(fresh) => token = Some(fresh),
            Err(reason) => return Ok(Err(reason)),
        }
    }
    let attempt = |token: Option<Zeroizing<String>>| {
        let mut headers = headers.clone();
        let (method, body) = (request.method.clone(), request.body.clone());
        let upstream = &upstream;
        async move {
            if let Some(token) = &token {
                let bearer = Zeroizing::new(format!("Bearer {}", token.as_str()));
                headers.insert(header::AUTHORIZATION, relay::secret_header(&bearer)?);
            }
            let outgoing = target
                .state
                .outbound
                .request(method, &server.url, server.trusted_url());
            let outgoing = match outgoing {
                Ok(outgoing) => outgoing,
                Err(error) => {
                    return Ok(Err(format!(
                        "the hub can't connect to this server: {error}"
                    )));
                }
            };
            let sent = tokio::select! {
                sent = relay::send(outgoing, headers, body, request.timeout) => sent,
                () = upstream.stopped.cancelled() => {
                    return Ok(Err("this instance was stopped".to_owned()));
                }
            };
            Ok::<_, McpError>(sent.ok_or_else(|| "the server can't be reached".to_owned()))
        }
    };

    let mut sent = attempt(token.clone()).await?;
    let was_refused = |sent: &Result<reqwest::Response, String>| {
        sent.as_ref()
            .is_ok_and(|response| response.status() == StatusCode::UNAUTHORIZED)
    };
    if token.is_some() && was_refused(&sent) {
        match access_token(target, server, token).await? {
            Ok(fresh) => sent = attempt(Some(fresh)).await?,
            Err(reason) => return Ok(Err(reason)),
        }
    }
    let response = match sent {
        Ok(response) => response,
        Err(reason) => return Ok(Err(reason)),
    };
    if response.status().is_redirection() {
        return Ok(Err(
            "the server answered with a redirect, which the hub doesn't follow; its address may \
             have changed"
                .to_owned(),
        ));
    }

    let stopped = upstream.stopped.clone().cancelled_owned();
    let answer = relay::Answer::new(response, ()).until(stopped);
    if let Some(issued) = answer.session_id() {
        upstream.sessions.record(issued);
    }
    let is_over = request.method == Method::DELETE || answer.status == StatusCode::NOT_FOUND;
    if let Some(session_id) = session_id
        && is_over
    {
        upstream.sessions.forget(session_id);
    }
    Ok(Ok(answer))
}

/// Not every server uses sessions, so a request may come without one. But an id has to be one
/// this hub recorded for this user and instance.
fn known_session<'h>(
    upstream: &Arc<RemoteUpstream>,
    headers: &'h HeaderMap,
) -> Result<Option<&'h str>, McpError> {
    if !headers.contains_key(SESSION_HEADER) {
        return Ok(None);
    }
    let session_id = required_session_id(headers)?;
    if !upstream.sessions.contains(session_id) {
        return Err(McpError::NotFound);
    }
    Ok(Some(session_id))
}

/// Gets the token to send. The inner error tells the client's user what to do.
async fn access_token(
    target: &Target<'_>,
    server: &RemoteServer,
    refused: Option<Zeroizing<String>>,
) -> Result<Result<Zeroizing<String>, String>, McpError> {
    let page = format!(
        "{}/instances/{}",
        target.state.config.public_url.as_str(),
        target.instance.id
    );
    let expired = || format!("the connection to this server expired; reconnect it at {page}");
    if target.instance.needs_attention.as_deref() == Some("reconnect_required") {
        return Ok(Err(expired()));
    }
    let request = TokenRequest {
        user_id: target.auth.user_id,
        instance_id: target.instance.id,
        server: server.clone(),
        refused,
    };
    let dek = target.auth.dek()?;
    match connect::access_token(target.state, dek, request).await {
        Ok(token) => Ok(Ok(token)),
        Err(TokenUnavailable::NotConnected) => Ok(Err(format!(
            "this server isn't connected yet; connect it at {page}"
        ))),
        Err(TokenUnavailable::Expired) => Ok(Err(expired())),
        Err(TokenUnavailable::Temporary) => Ok(Err(
            "this server's login service can't be reached; try again later".to_owned(),
        )),
        Err(TokenUnavailable::Internal(error)) => Err(error.into()),
    }
}
