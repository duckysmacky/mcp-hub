//! Multi-profile `/mcp/{slug}` handling (MCPHUB-1).
//!
//! When an instance has two or more profiles, the hub acts as a thin MCP proxy on top of the
//! unchanged single-profile backends: it merges `tools/list`, adds a `hub_profile` argument to
//! every tool, and routes `tools/call` to the chosen profile's credentials and session.

use std::{borrow::Cow, collections::HashMap, sync::Arc};

use axum::{
    Json,
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
};
use futures::StreamExt;
use serde_json::{Map, Value, json};

use super::{
    INVALID_PARAMS, McpError, Message, Resolved, SESSION_HEADER, Target, ToolListPage, http,
    json_error, remember_tools, remote, required_session_id, stdio,
};
use crate::{
    audit,
    bridge::{json_rpc_error, strip_client_capabilities, tools::filter_tool_list},
    catalog::{Backend, ServerMode},
    db::instances::Profile,
    supervisor::{ProfileClientSession, UpstreamSessionState},
};

const METHOD_NOT_FOUND: i64 = -32601;
const PROTOCOL_VERSION_HEADER: HeaderName = HeaderName::from_static("mcp-protocol-version");
const MCP_METHOD_HEADER: HeaderName = HeaderName::from_static("mcp-method");
const MCP_NAME_HEADER: HeaderName = HeaderName::from_static("mcp-name");
const MCP_PARAM_PREFIX: &str = "mcp-param-";
const MCP_PARAM_PROFILE: &str = "mcp-param-hub_profile";
const MCP_PARAM_CURSOR: HeaderName = HeaderName::from_static("mcp-param-cursor");

const PROFILE_ARG: &str = "hub_profile";
const MAX_TOOL_PAGES_PER_PROFILE: usize = 20;
const MAX_MERGED_TOOLS: usize = 5000;

pub async fn post(
    resolved: &Resolved<'_>,
    headers: &HeaderMap,
    kind: Message,
    mut message: Value,
) -> Result<Response, McpError> {
    let method = message["method"].as_str().unwrap_or_default().to_owned();
    if matches!(kind, Message::Initialize) {
        if headers.contains_key(SESSION_HEADER) {
            return Err(McpError::BadRequest(
                "initialize must not carry an Mcp-Session-Id",
            ));
        }
        strip_client_capabilities(&mut message);
        return initialize(resolved, headers, message).await;
    }

    if matches!(kind, Message::Request) && method == "server/discover" {
        return discover(resolved, headers, message).await;
    }

    let client_session = resolve_client_session(resolved, headers)?;

    if matches!(kind, Message::NoResponseExpected) {
        if method == "notifications/cancelled"
            && let Some(session) = &client_session
        {
            forward_cancelled(resolved, session, headers, &message).await;
        }
        return Ok(StatusCode::ACCEPTED.into_response());
    }

    let id = message["id"].clone();
    match method.as_str() {
        "ping" => Ok(Json(json!({ "jsonrpc": "2.0", "id": id, "result": {} })).into_response()),
        "tools/list" => list_tools(resolved, client_session.as_ref(), headers, &id).await,
        "tools/call" => call_tool(resolved, client_session.as_ref(), headers, message).await,
        _ => Ok(Json(json_rpc_error(&id, METHOD_NOT_FOUND, "method not found")).into_response()),
    }
}

/// Multi-profile endpoints have no server-to-client SSE stream.
pub fn get() -> Response {
    (
        StatusCode::METHOD_NOT_ALLOWED,
        [(header::ALLOW, "POST, DELETE")],
    )
        .into_response()
}

pub async fn delete(resolved: &Resolved<'_>, headers: &HeaderMap) -> Result<Response, McpError> {
    let session_id = required_session_id(headers)?;
    let session = resolved
        .state
        .supervisor
        .end_profile_session(session_id, resolved.auth.user_id, resolved.instance.id)
        .ok_or(McpError::NotFound)?;
    close_upstream_sessions(resolved, &session).await;
    Ok(StatusCode::NO_CONTENT.into_response())
}

fn resolve_client_session(
    resolved: &Resolved<'_>,
    headers: &HeaderMap,
) -> Result<Option<Arc<ProfileClientSession>>, McpError> {
    if headers.contains_key(SESSION_HEADER) {
        let session_id = required_session_id(headers)?;
        let session = resolved
            .state
            .supervisor
            .profile_session(session_id, resolved.auth.user_id, resolved.instance.id)
            .ok_or(McpError::NotFound)?;
        return Ok(Some(session));
    }
    if resolved.template.remote().is_some() {
        return Ok(None);
    }
    Err(McpError::BadRequest("Mcp-Session-Id header is required"))
}

fn sub_target<'a>(resolved: &'a Resolved<'a>, profile_id: i64) -> Target<'a> {
    Target {
        state: resolved.state,
        auth: &resolved.auth,
        instance: &resolved.instance,
        profile_id,
        template: Cow::Borrowed(resolved.template.as_ref()),
        filter_tools: false,
    }
}

async fn call_backend(
    target: &Target<'_>,
    headers: &HeaderMap,
    kind: Message,
    message: Value,
) -> Result<Response, McpError> {
    match &target.template.backend {
        Backend::Remote(server) => remote::post(target, server, headers, kind, message).await,
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => stdio::post(target, server, headers, kind, message).await,
            ServerMode::Http => http::post(target, server, headers, kind, message).await,
        },
    }
}

async fn delete_backend(target: &Target<'_>, headers: &HeaderMap) -> Result<Response, McpError> {
    match &target.template.backend {
        Backend::Remote(server) => remote::delete(target, server, headers).await,
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => stdio::delete(target, headers),
            ServerMode::Http => http::delete(target, server, headers).await,
        },
    }
}

fn upstream_session_alive(target: &Target<'_>, upstream_session_id: &str) -> bool {
    let supervisor = &target.state.supervisor;
    match &target.template.backend {
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => supervisor
                .session(
                    upstream_session_id,
                    target.auth.user_id,
                    target.instance.id,
                    target.profile_id,
                )
                .is_some(),
            ServerMode::Http => supervisor
                .upstream(target.profile_id)
                .is_some_and(|upstream| {
                    upstream.owner_user_id == target.auth.user_id
                        && upstream.sessions.contains(upstream_session_id)
                }),
        },
        Backend::Remote(_) => supervisor
            .remote(target.auth.user_id, target.instance.id, target.profile_id)
            .sessions
            .contains(upstream_session_id),
    }
}

fn keep_only_tools_capability(message: &mut Value) {
    if let Some(capabilities) = message
        .pointer_mut("/result/capabilities")
        .and_then(Value::as_object_mut)
    {
        capabilities.retain(|key, _| key == "tools");
    }
}

/// Headers for a synthesized sub-request (`initialize`, `notifications/initialized`,
/// `tools/list`, `server/discover`, `notifications/cancelled`).
fn sub_request_headers(
    client_headers: &HeaderMap,
    method: &str,
    protocol_version: Option<&str>,
    upstream_session_id: Option<&str>,
    cursor: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/json"),
    );
    headers.insert(
        header::ACCEPT,
        HeaderValue::from_static("application/json, text/event-stream"),
    );
    if let Some(version) = protocol_version
        && let Ok(value) = HeaderValue::from_str(version)
    {
        headers.insert(PROTOCOL_VERSION_HEADER, value);
    } else if let Some(value) = client_headers.get(PROTOCOL_VERSION_HEADER) {
        headers.insert(PROTOCOL_VERSION_HEADER, value.clone());
    }
    if let Some(session_id) = upstream_session_id
        && let Ok(value) = HeaderValue::from_str(session_id)
    {
        headers.insert(SESSION_HEADER, value);
    }
    // 2026-07-28 clients send Mcp-Method; keep it matching the synthesized body.
    if client_headers.contains_key(MCP_METHOD_HEADER)
        && let Ok(value) = HeaderValue::from_str(method)
    {
        headers.insert(MCP_METHOD_HEADER, value);
        if let Some(cursor) = cursor
            && let Ok(cursor_value) = HeaderValue::from_str(cursor)
        {
            headers.insert(MCP_PARAM_CURSOR, cursor_value);
        }
    }
    headers
}

/// Headers for a forwarded `tools/call`: strips `Mcp-Param-hub_profile` so 2026-07-28 servers
/// see headers matching the rewritten body, and swaps in the profile's upstream session id.
fn tool_call_headers(
    client_headers: &HeaderMap,
    protocol_version: Option<&str>,
    upstream_session_id: Option<&str>,
) -> HeaderMap {
    let mut headers = HeaderMap::new();
    for name in [
        header::CONTENT_TYPE,
        header::ACCEPT,
        PROTOCOL_VERSION_HEADER,
        MCP_METHOD_HEADER,
        MCP_NAME_HEADER,
    ] {
        for value in client_headers.get_all(&name) {
            headers.append(&name, value.clone());
        }
    }
    if !headers.contains_key(PROTOCOL_VERSION_HEADER)
        && let Some(version) = protocol_version
        && let Ok(value) = HeaderValue::from_str(version)
    {
        headers.insert(PROTOCOL_VERSION_HEADER, value);
    }
    for (name, value) in client_headers {
        let lower = name.as_str();
        if lower.starts_with(MCP_PARAM_PREFIX) && lower != MCP_PARAM_PROFILE {
            headers.append(name, value.clone());
        }
    }
    if let Some(session_id) = upstream_session_id
        && let Ok(value) = HeaderValue::from_str(session_id)
    {
        headers.insert(SESSION_HEADER, value);
    }
    headers
}

struct CollectedResponse {
    status: StatusCode,
    session_id: Option<String>,
    protocol_version: Option<String>,
    message: Option<Value>,
}

/// Collects a single JSON-RPC response from a JSON or SSE response, bounded by `max_bytes`.
async fn collect_json_rpc(response: Response, max_bytes: usize) -> CollectedResponse {
    let status = response.status();
    let session_id = response
        .headers()
        .get(SESSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let protocol_version = response
        .headers()
        .get(PROTOCOL_VERSION_HEADER)
        .and_then(|value| value.to_str().ok())
        .map(str::to_owned);
    let is_sse = response
        .headers()
        .get(header::CONTENT_TYPE)
        .and_then(|value| value.to_str().ok())
        .is_some_and(|value| value.starts_with("text/event-stream"));

    let mut stream = response.into_body().into_data_stream();
    let mut buffer = Vec::new();
    let mut total = 0usize;

    if is_sse {
        let mut message = None;
        while let Some(chunk) = stream.next().await {
            let Ok(chunk) = chunk else { break };
            total = total.saturating_add(chunk.len());
            if total > max_bytes {
                break;
            }
            buffer.extend_from_slice(&chunk);
            if let Some(found) = take_sse_response(&mut buffer) {
                message = Some(found);
                break;
            }
        }
        if message.is_none() && !buffer.is_empty() {
            message = parse_sse_event(&buffer);
        }
        return CollectedResponse {
            status,
            session_id,
            protocol_version,
            message,
        };
    }

    let mut exceeded = false;
    while let Some(chunk) = stream.next().await {
        let Ok(chunk) = chunk else {
            return CollectedResponse {
                status,
                session_id,
                protocol_version,
                message: None,
            };
        };
        total = total.saturating_add(chunk.len());
        if total > max_bytes {
            exceeded = true;
            break;
        }
        buffer.extend_from_slice(&chunk);
    }
    let message = (!exceeded)
        .then(|| serde_json::from_slice::<Value>(&buffer).ok())
        .flatten();
    CollectedResponse {
        status,
        session_id,
        protocol_version,
        message,
    }
}

fn take_sse_response(buffer: &mut Vec<u8>) -> Option<Value> {
    while let Some(end) = sse_event_end(buffer) {
        let event: Vec<u8> = buffer.drain(..end).collect();
        if let Some(message) = parse_sse_event(&event) {
            return Some(message);
        }
    }
    None
}

fn sse_event_end(buffer: &[u8]) -> Option<usize> {
    let lf = buffer
        .windows(2)
        .position(|window| window == b"\n\n")
        .map(|pos| pos + 2);
    let crlf = buffer
        .windows(4)
        .position(|window| window == b"\r\n\r\n")
        .map(|pos| pos + 4);
    match (lf, crlf) {
        (Some(a), Some(b)) => Some(a.min(b)),
        (a, b) => a.or(b),
    }
}

fn parse_sse_event(event: &[u8]) -> Option<Value> {
    let text = std::str::from_utf8(event).ok()?;
    let data: Vec<&str> = text
        .lines()
        .filter_map(|line| {
            let value = line.strip_prefix("data:")?;
            Some(value.strip_prefix(' ').unwrap_or(value))
        })
        .collect();
    if data.iter().all(|line| line.is_empty()) {
        return None;
    }
    let message: Value = serde_json::from_str(&data.join("\n")).ok()?;
    let is_response = message.get("method").is_none()
        && (message.get("result").is_some() || message.get("error").is_some());
    is_response.then_some(message)
}

fn max_bytes(resolved: &Resolved<'_>) -> usize {
    resolved.state.config.settings.limits.max_line_bytes
}

enum FirstFailure {
    Mcp(McpError),
    Response(StatusCode, Value),
    Message(String),
}

impl FirstFailure {
    fn into_result(self, id: &Value) -> Result<Response, McpError> {
        match self {
            Self::Mcp(error) => Err(error),
            Self::Response(status, body) => Ok((status, Json(body)).into_response()),
            Self::Message(text) => Ok(json_error(id, &text)),
        }
    }
}

async fn send_initialized_notification(
    target: &Target<'_>,
    client_headers: &HeaderMap,
    protocol_version: Option<&str>,
    upstream_session_id: Option<&str>,
) {
    let notification = json!({
        "jsonrpc": "2.0",
        "method": "notifications/initialized",
    });
    let headers = sub_request_headers(
        client_headers,
        "notifications/initialized",
        protocol_version,
        upstream_session_id,
        None,
    );
    let _ = call_backend(target, &headers, Message::NoResponseExpected, notification).await;
}

/// Sends `initialize` to the first working profile, keeping only the `tools` capability.
async fn initialize(
    resolved: &Resolved<'_>,
    headers: &HeaderMap,
    message: Value,
) -> Result<Response, McpError> {
    let id = message["id"].clone();
    let mut first_failure: Option<FirstFailure> = None;

    for profile in &resolved.profiles {
        let target = sub_target(resolved, profile.id);
        let init_headers = sub_request_headers(headers, "initialize", None, None, None);
        let response = match call_backend(
            &target,
            &init_headers,
            Message::Initialize,
            message.clone(),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                first_failure.get_or_insert(FirstFailure::Mcp(error));
                continue;
            }
        };

        let collected = collect_json_rpc(response, max_bytes(resolved)).await;
        let Some(mut body) = collected.message else {
            first_failure.get_or_insert_with(|| {
                FirstFailure::Message("the server sent an unreadable response".to_owned())
            });
            continue;
        };
        if !collected.status.is_success() || body.get("result").is_none() {
            first_failure.get_or_insert(FirstFailure::Response(collected.status, body));
            continue;
        }

        keep_only_tools_capability(&mut body);
        let protocol_version = body
            .pointer("/result/protocolVersion")
            .and_then(Value::as_str)
            .map(str::to_owned)
            .or(collected.protocol_version);

        // Complete the upstream handshake now so this profile is in the same ready state as
        // lazily opened ones; the client's own `notifications/initialized` gets 202.
        send_initialized_notification(
            &target,
            headers,
            protocol_version.as_deref(),
            collected.session_id.as_deref(),
        )
        .await;

        let mut response = Json(body).into_response();
        if let Some(version) = &protocol_version
            && let Ok(value) = HeaderValue::from_str(version)
        {
            response
                .headers_mut()
                .insert(PROTOCOL_VERSION_HEADER, value);
        }
        if let Some(upstream_session_id) = collected.session_id {
            let client_session = resolved.state.supervisor.create_profile_session(
                resolved.auth.user_id,
                resolved.instance.id,
                message,
                protocol_version,
                profile.id,
                UpstreamSessionState::Session(upstream_session_id),
            );
            let session_header = HeaderValue::from_str(&client_session.session_id)
                .expect("session ids are URL-safe base64, which is a valid header value");
            response
                .headers_mut()
                .insert(SESSION_HEADER, session_header);
        }
        return Ok(response);
    }

    match first_failure {
        Some(failure) => failure.into_result(&id),
        None => Ok(json_error(&id, "no profile could initialize")),
    }
}

/// Handles 2026-07-28 `server/discover` via the first working profile, keeping only `tools`.
async fn discover(
    resolved: &Resolved<'_>,
    headers: &HeaderMap,
    message: Value,
) -> Result<Response, McpError> {
    let id = message["id"].clone();
    let mut first_failure: Option<FirstFailure> = None;

    for profile in &resolved.profiles {
        let target = sub_target(resolved, profile.id);
        let discover_headers = sub_request_headers(headers, "server/discover", None, None, None);
        let response = match call_backend(
            &target,
            &discover_headers,
            Message::Request,
            message.clone(),
        )
        .await
        {
            Ok(response) => response,
            Err(error) => {
                first_failure.get_or_insert(FirstFailure::Mcp(error));
                continue;
            }
        };

        let collected = collect_json_rpc(response, max_bytes(resolved)).await;
        let Some(mut body) = collected.message else {
            first_failure.get_or_insert_with(|| {
                FirstFailure::Message("the server sent an unreadable response".to_owned())
            });
            continue;
        };
        if !collected.status.is_success() || body.get("result").is_none() {
            first_failure.get_or_insert(FirstFailure::Response(collected.status, body));
            continue;
        }

        keep_only_tools_capability(&mut body);
        return Ok(Json(body).into_response());
    }

    match first_failure {
        Some(failure) => failure.into_result(&id),
        None => Ok(json_error(&id, "no profile answered server/discover")),
    }
}

/// Ensures `profile_id` has an open, live upstream session for this client session, lazily
/// replaying `initialize` + `notifications/initialized` under that profile's async mutex.
async fn ensure_profile_session(
    resolved: &Resolved<'_>,
    client_session: Option<&Arc<ProfileClientSession>>,
    profile_id: i64,
    client_headers: &HeaderMap,
) -> Result<Option<String>, FirstFailure> {
    let Some(client_session) = client_session else {
        return Ok(None);
    };
    let target = sub_target(resolved, profile_id);
    let lock = client_session.profile_lock(profile_id);
    let mut state = lock.lock().await;

    match &*state {
        UpstreamSessionState::Stateless => return Ok(None),
        UpstreamSessionState::Session(session_id)
            if upstream_session_alive(&target, session_id) =>
        {
            return Ok(Some(session_id.clone()));
        }
        UpstreamSessionState::Unopened | UpstreamSessionState::Session(_) => {}
    }

    let init_headers = sub_request_headers(
        client_headers,
        "initialize",
        client_session.protocol_version.as_deref(),
        None,
        None,
    );
    let response = call_backend(
        &target,
        &init_headers,
        Message::Initialize,
        client_session.initialize_request.clone(),
    )
    .await
    .map_err(FirstFailure::Mcp)?;

    let collected = collect_json_rpc(response, max_bytes(resolved)).await;
    let Some(body) = collected.message else {
        return Err(FirstFailure::Message(
            "the server sent an unreadable response".to_owned(),
        ));
    };
    if !collected.status.is_success() || body.get("result").is_none() {
        return Err(FirstFailure::Response(collected.status, body));
    }

    let negotiated_version = body
        .pointer("/result/protocolVersion")
        .and_then(Value::as_str)
        .map(str::to_owned)
        .or(collected.protocol_version)
        .or_else(|| client_session.protocol_version.clone());

    send_initialized_notification(
        &target,
        client_headers,
        negotiated_version.as_deref(),
        collected.session_id.as_deref(),
    )
    .await;

    match collected.session_id {
        Some(upstream_sid) => {
            *state = UpstreamSessionState::Session(upstream_sid.clone());
            Ok(Some(upstream_sid))
        }
        None => {
            *state = UpstreamSessionState::Stateless;
            Ok(None)
        }
    }
}

enum ProfileTools {
    Ok {
        base_result: Map<String, Value>,
        tools: Vec<Value>,
    },
    SessionExpired,
    Failed(FirstFailure),
}

async fn fetch_profile_tools(
    resolved: &Resolved<'_>,
    client_session: Option<&Arc<ProfileClientSession>>,
    profile: &Profile,
    client_headers: &HeaderMap,
    id: &Value,
) -> ProfileTools {
    let upstream_session_id =
        match ensure_profile_session(resolved, client_session, profile.id, client_headers).await {
            Ok(session_id) => session_id,
            Err(failure) => return ProfileTools::Failed(failure),
        };
    let target = sub_target(resolved, profile.id);
    let protocol_version = client_session.and_then(|session| session.protocol_version.as_deref());

    let mut base_result: Option<Map<String, Value>> = None;
    let mut tools = Vec::new();
    let mut cursor: Option<String> = None;

    for _ in 0..MAX_TOOL_PAGES_PER_PROFILE {
        let request = match &cursor {
            Some(cursor) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/list",
                "params": { "cursor": cursor },
            }),
            None => json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/list",
            }),
        };
        let headers = sub_request_headers(
            client_headers,
            "tools/list",
            protocol_version,
            upstream_session_id.as_deref(),
            cursor.as_deref(),
        );
        let response = match call_backend(&target, &headers, Message::Request, request).await {
            Ok(response) => response,
            Err(McpError::NotFound) if upstream_session_id.is_some() => {
                return ProfileTools::SessionExpired;
            }
            Err(error) => return ProfileTools::Failed(FirstFailure::Mcp(error)),
        };
        if response.status() == StatusCode::NOT_FOUND && upstream_session_id.is_some() {
            return ProfileTools::SessionExpired;
        }

        let collected = collect_json_rpc(response, max_bytes(resolved)).await;
        let Some(mut body) = collected.message else {
            return ProfileTools::Failed(FirstFailure::Message(
                "the server sent an unreadable tool list".to_owned(),
            ));
        };
        if !collected.status.is_success() || body.get("result").is_none() {
            return ProfileTools::Failed(FirstFailure::Response(collected.status, body));
        }

        let Some(result_obj) = body.get_mut("result").and_then(Value::as_object_mut) else {
            return ProfileTools::Failed(FirstFailure::Message(
                "the server sent an unreadable tool list".to_owned(),
            ));
        };
        let Some(page_tools) = result_obj.remove("tools").and_then(|value| match value {
            Value::Array(items) => Some(items),
            _ => None,
        }) else {
            return ProfileTools::Failed(FirstFailure::Message(
                "the server sent an unreadable tool list".to_owned(),
            ));
        };
        let next_cursor = result_obj
            .remove("nextCursor")
            .and_then(|value| value.as_str().map(str::to_owned))
            .filter(|next| !next.is_empty());

        if base_result.is_none() {
            base_result = Some(result_obj.clone());
        }
        for tool in page_tools {
            if tools.len() >= MAX_MERGED_TOOLS {
                break;
            }
            tools.push(tool);
        }
        if tools.len() >= MAX_MERGED_TOOLS {
            break;
        }
        match next_cursor {
            Some(next) => cursor = Some(next),
            None => break,
        }
    }

    ProfileTools::Ok {
        base_result: base_result.unwrap_or_default(),
        tools,
    }
}

async fn list_tools(
    resolved: &Resolved<'_>,
    client_session: Option<&Arc<ProfileClientSession>>,
    client_headers: &HeaderMap,
    id: &Value,
) -> Result<Response, McpError> {
    let results =
        futures::future::join_all(resolved.profiles.iter().map(|profile| {
            fetch_profile_tools(resolved, client_session, profile, client_headers, id)
        }))
        .await;

    let mut base_result: Option<Map<String, Value>> = None;
    let mut merged: Vec<(Value, Vec<String>)> = Vec::new();
    let mut index_by_name: HashMap<String, usize> = HashMap::new();
    let mut failed_labels: Vec<String> = Vec::new();
    let mut first_failure: Option<FirstFailure> = None;
    let mut succeeded = 0usize;

    for (profile, outcome) in resolved.profiles.iter().zip(results) {
        match outcome {
            ProfileTools::SessionExpired => {
                if let Some(session) = client_session {
                    expire_client_session(resolved, session).await;
                }
                return Err(McpError::NotFound);
            }
            ProfileTools::Failed(failure) => {
                failed_labels.push(profile.label.clone());
                first_failure.get_or_insert(failure);
            }
            ProfileTools::Ok {
                base_result: result,
                tools,
            } => {
                succeeded += 1;
                if base_result.is_none() {
                    base_result = Some(result);
                }
                for tool in tools {
                    let Some(name) = tool.get("name").and_then(Value::as_str) else {
                        continue;
                    };
                    if let Some(&index) = index_by_name.get(name) {
                        let available = &mut merged[index].1;
                        if !available.iter().any(|existing| existing == &profile.label) {
                            available.push(profile.label.clone());
                        }
                    } else if merged.len() < MAX_MERGED_TOOLS {
                        index_by_name.insert(name.to_owned(), merged.len());
                        merged.push((tool, vec![profile.label.clone()]));
                    }
                }
            }
        }
    }

    if succeeded == 0 {
        return match first_failure {
            Some(failure) => failure.into_result(id),
            None => Ok(json_error(id, "no profile returned a tool list")),
        };
    }

    let fallback_label = resolved
        .instance
        .fallback_profile_id
        .and_then(|fallback_id| {
            resolved
                .profiles
                .iter()
                .find(|profile| profile.id == fallback_id)
                .map(|profile| profile.label.as_str())
        });

    let tools: Vec<Value> = merged
        .into_iter()
        .map(|(mut tool, available)| {
            inject_profile_argument(&mut tool, &available, fallback_label, &failed_labels);
            tool
        })
        .collect();

    let mut result = base_result.unwrap_or_default();
    result.remove("nextCursor");
    if result.contains_key("cacheScope") {
        result.insert("cacheScope".to_owned(), json!("private"));
    }
    result.insert("tools".to_owned(), Value::Array(tools));

    let mut response = json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": result,
    });
    if let Some(seen) = filter_tool_list(&mut response, &resolved.instance.disabled_tools.0) {
        remember_tools(
            &resolved.state.pool,
            resolved.instance.id,
            &seen,
            ToolListPage {
                is_later_page: false,
            },
        )
        .await;
    }
    Ok(Json(response).into_response())
}

fn inject_profile_argument(
    tool: &mut Value,
    available_profiles: &[String],
    fallback_label: Option<&str>,
    failed_labels: &[String],
) {
    let Some(tool_obj) = tool.as_object_mut() else {
        return;
    };
    let schema = tool_obj
        .entry("inputSchema".to_owned())
        .or_insert_with(|| json!({ "type": "object", "properties": {} }));
    if !schema.is_object() {
        *schema = json!({ "type": "object", "properties": {} });
    }
    let schema_obj = schema.as_object_mut().expect("schema is an object");
    schema_obj
        .entry("type".to_owned())
        .or_insert_with(|| json!("object"));
    let properties = schema_obj
        .entry("properties".to_owned())
        .or_insert_with(|| json!({}));
    if !properties.is_object() {
        *properties = json!({});
    }

    let mut description = match fallback_label {
        Some(label) => format!("Which profile to use. Defaults to {label} if omitted."),
        None => "Which profile to use.".to_owned(),
    };
    if !failed_labels.is_empty() {
        description.push_str(" Unavailable right now: ");
        description.push_str(&failed_labels.join(", "));
        description.push('.');
    }

    properties
        .as_object_mut()
        .expect("properties is an object")
        .insert(
            PROFILE_ARG.to_owned(),
            json!({
                "type": "string",
                "enum": available_profiles,
                "description": description,
            }),
        );

    if fallback_label.is_none() {
        let required = schema_obj
            .entry("required".to_owned())
            .or_insert_with(|| json!([]));
        if !required.is_array() {
            *required = json!([]);
        }
        let required_arr = required.as_array_mut().expect("required is an array");
        if !required_arr
            .iter()
            .any(|item| item.as_str() == Some(PROFILE_ARG))
        {
            required_arr.push(json!(PROFILE_ARG));
        }
    }
}

fn choose_profile_error(id: &Value, profiles: &[Profile]) -> Response {
    let choices: Vec<&str> = profiles
        .iter()
        .map(|profile| profile.label.as_str())
        .collect();
    let text = format!("Choose a profile: {}", choices.join(", "));
    Json(json!({
        "jsonrpc": "2.0",
        "id": id,
        "result": {
            "content": [{ "type": "text", "text": text }],
            "isError": true,
        },
    }))
    .into_response()
}

fn pick_profile<'a>(resolved: &'a Resolved<'a>, message: &Value) -> Option<&'a Profile> {
    let raw = message.pointer("/params/arguments/hub_profile");
    match raw {
        None | Some(Value::Null) => {
            let fallback_id = resolved.instance.fallback_profile_id?;
            resolved
                .profiles
                .iter()
                .find(|profile| profile.id == fallback_id)
        }
        Some(Value::String(label)) => {
            let wanted = label.trim().to_lowercase();
            resolved
                .profiles
                .iter()
                .find(|profile| profile.label.to_lowercase() == wanted)
        }
        Some(_) => None,
    }
}

async fn call_tool(
    resolved: &Resolved<'_>,
    client_session: Option<&Arc<ProfileClientSession>>,
    client_headers: &HeaderMap,
    mut message: Value,
) -> Result<Response, McpError> {
    let id = message["id"].clone();
    let tool_name = message["params"]["name"]
        .as_str()
        .unwrap_or_default()
        .to_owned();

    if resolved
        .instance
        .disabled_tools
        .0
        .iter()
        .any(|name| name == &tool_name)
    {
        audit::record(
            &resolved.state.pool,
            Some(resolved.auth.user_id),
            Some(resolved.instance.id),
            "tool_call_blocked",
            Some(json!({ "tool": audit::bounded(&tool_name) })),
        )
        .await;
        return Ok(Json(json_rpc_error(
            &id,
            INVALID_PARAMS,
            "tool disabled by MCP Hub",
        ))
        .into_response());
    }

    let Some(profile) = pick_profile(resolved, &message) else {
        return Ok(choose_profile_error(&id, &resolved.profiles));
    };

    if let Some(arguments) = message
        .pointer_mut("/params/arguments")
        .and_then(Value::as_object_mut)
    {
        arguments.remove(PROFILE_ARG);
    }

    audit::record(
        &resolved.state.pool,
        Some(resolved.auth.user_id),
        Some(resolved.instance.id),
        "tool_call",
        Some(json!({
            "tool": audit::bounded(&tool_name),
            "profile": audit::bounded(&profile.label),
        })),
    )
    .await;

    let upstream_session_id =
        match ensure_profile_session(resolved, client_session, profile.id, client_headers).await {
            Ok(session_id) => session_id,
            Err(failure) => return failure.into_result(&id),
        };

    let target = sub_target(resolved, profile.id);
    let protocol_version = client_session.and_then(|session| session.protocol_version.as_deref());
    let headers = tool_call_headers(
        client_headers,
        protocol_version,
        upstream_session_id.as_deref(),
    );

    let mut response = match call_backend(&target, &headers, Message::Request, message).await {
        Ok(response) => response,
        Err(McpError::NotFound) if upstream_session_id.is_some() => {
            if let Some(session) = client_session {
                expire_client_session(resolved, session).await;
            }
            return Err(McpError::NotFound);
        }
        Err(error) => return Err(error),
    };

    if response.status() == StatusCode::NOT_FOUND && upstream_session_id.is_some() {
        if let Some(session) = client_session {
            expire_client_session(resolved, session).await;
        }
        return Err(McpError::NotFound);
    }

    // Never expose a profile's upstream session id to the client.
    response.headers_mut().remove(SESSION_HEADER);
    Ok(response)
}

async fn forward_cancelled(
    resolved: &Resolved<'_>,
    client_session: &Arc<ProfileClientSession>,
    client_headers: &HeaderMap,
    message: &Value,
) {
    let protocol_version = client_session.protocol_version.as_deref();
    for profile_id in client_session.open_profile_ids() {
        let lock = client_session.profile_lock(profile_id);
        let state = lock.lock().await.clone();
        let upstream_sid = match state {
            UpstreamSessionState::Session(sid) => Some(sid),
            UpstreamSessionState::Stateless => None,
            UpstreamSessionState::Unopened => continue,
        };
        let target = sub_target(resolved, profile_id);
        if let Some(sid) = &upstream_sid
            && !upstream_session_alive(&target, sid)
        {
            continue;
        }
        let headers = sub_request_headers(
            client_headers,
            "notifications/cancelled",
            protocol_version,
            upstream_sid.as_deref(),
            None,
        );
        let _ = call_backend(
            &target,
            &headers,
            Message::NoResponseExpected,
            message.clone(),
        )
        .await;
    }
}

async fn expire_client_session(
    resolved: &Resolved<'_>,
    client_session: &Arc<ProfileClientSession>,
) {
    if let Some(removed) = resolved.state.supervisor.end_profile_session(
        &client_session.session_id,
        resolved.auth.user_id,
        resolved.instance.id,
    ) {
        close_upstream_sessions(resolved, &removed).await;
    }
}

async fn close_upstream_sessions(
    resolved: &Resolved<'_>,
    client_session: &Arc<ProfileClientSession>,
) {
    let protocol_version = client_session.protocol_version.as_deref();
    for profile_id in client_session.open_profile_ids() {
        let lock = client_session.profile_lock(profile_id);
        let state = lock.lock().await.clone();
        let UpstreamSessionState::Session(upstream_sid) = state else {
            continue;
        };
        let target = sub_target(resolved, profile_id);
        let mut headers = HeaderMap::new();
        if let Ok(value) = HeaderValue::from_str(&upstream_sid) {
            headers.insert(SESSION_HEADER, value);
        }
        if let Some(version) = protocol_version
            && let Ok(value) = HeaderValue::from_str(version)
        {
            headers.insert(PROTOCOL_VERSION_HEADER, value);
        }
        let _ = delete_backend(&target, &headers).await;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_only_tools_capability() {
        let mut message = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "result": {
                "protocolVersion": "2025-11-25",
                "capabilities": {
                    "tools": { "listChanged": true },
                    "resources": {},
                    "prompts": {},
                },
            },
        });
        keep_only_tools_capability(&mut message);
        assert_eq!(
            message["result"]["capabilities"],
            json!({ "tools": { "listChanged": true } })
        );
    }

    #[test]
    fn injects_required_or_optional_profile_argument() {
        let mut tool = json!({
            "name": "deploy",
            "inputSchema": {
                "type": "object",
                "properties": { "env": { "type": "string" } },
                "required": ["env"],
            },
        });
        inject_profile_argument(
            &mut tool,
            &["Work".to_owned()],
            None,
            &["Personal".to_owned()],
        );
        let prop = &tool["inputSchema"]["properties"]["hub_profile"];
        assert_eq!(prop["type"], "string");
        assert_eq!(prop["enum"], json!(["Work"]));
        assert!(
            prop["description"]
                .as_str()
                .unwrap()
                .contains("Unavailable right now: Personal.")
        );
        assert_eq!(
            tool["inputSchema"]["required"],
            json!(["env", "hub_profile"])
        );

        let mut optional_tool = json!({ "name": "echo" });
        inject_profile_argument(
            &mut optional_tool,
            &["Work".to_owned(), "Personal".to_owned()],
            Some("Work"),
            &[],
        );
        assert!(optional_tool["inputSchema"].get("required").is_none());
        assert!(
            optional_tool["inputSchema"]["properties"]["hub_profile"]["description"]
                .as_str()
                .unwrap()
                .contains("Defaults to Work")
        );
    }
}
