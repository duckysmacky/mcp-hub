//! `/mcp/{slug}` for `http` servers: a reverse proxy that injects the user's
//! credentials as headers. The client's own `Authorization` never reaches the upstream.

use std::{sync::Arc, time::Duration};

use axum::{
    http::{HeaderMap, Method, StatusCode},
    response::{IntoResponse, Response},
};
use serde_json::Value;

use super::{
    McpError, Message, Target, json_error, relay, required_session_id, start_failure,
    tool_list_page,
};
use crate::{
    bridge::http::UpstreamProcess,
    catalog::{HttpSettings, LocalServer},
    crypto, db,
    process::{EnvValue, declared_process_env, secret_values},
    supervisor::StartUpstream,
};

pub async fn post(
    target: &Target<'_>,
    server: &LocalServer,
    headers: &HeaderMap,
    kind: Message,
    message: Value,
) -> Result<Response, McpError> {
    if matches!(kind, Message::Initialize) {
        return initialize(target, server, headers, message).await;
    }
    let session_id = required_session_id(headers)?;
    let upstream = find_session_upstream(target, session_id)?;
    let in_flight = upstream.begin_request();
    let id = message.get("id").cloned();
    let tool_list = tool_list_page(target, &message);
    let response = forward(
        target,
        server,
        &upstream,
        Forward {
            method: Method::POST,
            headers,
            body: Some(message.to_string()),
            timeout: target.request_timeout(),
        },
    )
    .await?
    // The process went away between the lookup and the request.
    .ok_or(McpError::NotFound)?;
    let answer = relay::Answer::new(response, in_flight);
    if answer.status == StatusCode::NOT_FOUND {
        upstream.sessions.forget(session_id);
    }
    match (tool_list, &id) {
        (Some(page), Some(id)) => relay::respond_tool_list(target, answer, id, page).await,
        _ => relay::respond(answer, id.as_ref()),
    }
}

/// Starts the instance's process if needed, forwards `initialize`, records the session.
async fn initialize(
    target: &Target<'_>,
    server: &LocalServer,
    headers: &HeaderMap,
    message: Value,
) -> Result<Response, McpError> {
    let id = message["id"].clone();
    let http = http_settings(server)?;
    let values = target.decrypt_env().await?;
    if let Err(reason) = target.check_values(&values).await {
        return Ok(json_error(&id, &reason));
    }

    let resolved = match target.resolved_server(server).await {
        Ok(resolved) => resolved,
        Err(reason) => return Ok(json_error(&id, &reason)),
    };
    let secrets = secret_values(&target.template, &values);
    let already_running = target
        .state
        .supervisor
        .upstream(target.profile_id)
        .is_some();
    let started = target
        .state
        .supervisor
        .ensure_upstream(StartUpstream {
            user_id: target.auth.user_id,
            instance_id: target.instance.id,
            profile_id: target.profile_id,
            runtime: server.runtime,
            server: &resolved,
            args: &server.bin_args,
            http,
            env: declared_process_env(&target.template, values),
            secrets,
        })
        .await;
    let upstream = match started {
        Ok(upstream) => upstream,
        Err(error) => return start_failure(&id, error),
    };
    if !already_running {
        target.audit("process_spawned", None).await;
    }
    if !upstream.wait_ready().await {
        return Ok(json_error(
            &id,
            "the server did not start; check the instance status",
        ));
    }

    let in_flight = upstream.begin_request();
    let forwarded = forward(
        target,
        server,
        &upstream,
        Forward {
            method: Method::POST,
            headers,
            body: Some(message.to_string()),
            timeout: target.initialize_timeout(),
        },
    )
    .await?;
    let Some(response) = forwarded else {
        return Ok(json_error(
            &id,
            "the server stopped responding; check the instance status",
        ));
    };
    let answer = relay::Answer::new(response, in_flight);
    if let Some(session_id) = answer.session_id() {
        upstream.sessions.record(session_id);
    }
    relay::respond(answer, Some(&id))
}

/// Streams server-initiated messages. An open stream doesn't count as activity.
pub async fn get(
    target: &Target<'_>,
    server: &LocalServer,
    headers: &HeaderMap,
) -> Result<Response, McpError> {
    let session_id = required_session_id(headers)?;
    let upstream = find_session_upstream(target, session_id)?;
    let response = forward(
        target,
        server,
        &upstream,
        Forward {
            method: Method::GET,
            headers,
            body: None,
            timeout: target.request_timeout(),
        },
    )
    .await?
    .ok_or(McpError::NotFound)?;
    relay::respond_stream(target, relay::Answer::new(response, ()))
}

pub async fn delete(
    target: &Target<'_>,
    server: &LocalServer,
    headers: &HeaderMap,
) -> Result<Response, McpError> {
    let session_id = required_session_id(headers)?;
    let upstream = find_session_upstream(target, session_id)?;
    let forwarded = forward(
        target,
        server,
        &upstream,
        Forward {
            method: Method::DELETE,
            headers,
            body: None,
            timeout: target.request_timeout(),
        },
    )
    .await;
    upstream.sessions.forget(session_id);
    let answer = relay::Answer::new(forwarded?.ok_or(McpError::NotFound)?, ());
    if answer.status.is_success() {
        return Ok(StatusCode::NO_CONTENT.into_response());
    }
    relay::respond(answer, None)
}

fn http_settings(server: &LocalServer) -> Result<&HttpSettings, McpError> {
    server.http.as_ref().ok_or(McpError::NotFound)
}

/// The session must be one this hub recorded on this instance's process, and the instance
/// was already resolved through the token's user: an id from the request isn't enough.
fn find_session_upstream(
    target: &Target<'_>,
    session_id: &str,
) -> Result<Arc<UpstreamProcess>, McpError> {
    let upstream = target
        .state
        .supervisor
        .upstream(target.profile_id)
        .filter(|upstream| {
            upstream.owner_user_id == target.auth.user_id
                && upstream.instance_id == target.instance.id
        })
        .ok_or(McpError::NotFound)?;
    if !upstream.sessions.contains(session_id) {
        return Err(McpError::NotFound);
    }
    upstream.touch();
    Ok(upstream)
}

struct Forward<'a> {
    method: Method,
    headers: &'a HeaderMap,
    body: Option<String>,
    timeout: Duration,
}

/// Sends one request to the process. `None` if it can't be reached.
async fn forward(
    target: &Target<'_>,
    server: &LocalServer,
    upstream: &UpstreamProcess,
    request: Forward<'_>,
) -> Result<Option<reqwest::Response>, McpError> {
    let http = http_settings(server)?;
    let mut headers = relay::forwarded_headers(request.headers);
    let values = header_values(target, http).await?;
    relay::add_credentials(&mut headers, &http.headers, &values)?;
    drop(values);

    let outgoing = target
        .state
        .supervisor
        .upstream_client()
        .request(request.method, upstream.url());
    Ok(relay::send(outgoing, headers, request.body, request.timeout).await)
}

/// Decrypts only the values used in header templates, for this one request.
async fn header_values(
    target: &Target<'_>,
    http: &HttpSettings,
) -> Result<Vec<EnvValue>, McpError> {
    let header_vars = http.header_vars();
    let dek = target.auth.dek()?;
    let mut values = Vec::new();
    for row in db::instances::env_ciphertexts(&target.state.pool, target.profile_id).await? {
        if header_vars.contains(row.env_var.as_str()) {
            let value = crypto::decrypt_env(
                &dek,
                row.format_version,
                target.instance.id,
                target.profile_id,
                &row.env_var,
                &row.ciphertext,
            )?;
            values.push((row.env_var, value));
        }
    }
    Ok(values)
}
