//! `/mcp/{slug}`: the MCP Streamable HTTP endpoint (BRIDGE.md). Every request is
//! authenticated first, then resolved through the token's user to one instance.

mod auth;
mod http;
mod profiles;
mod relay;
mod remote;
mod stdio;

use axum::{
    Json, Router,
    body::Bytes,
    extract::{Path, State},
    http::{HeaderMap, HeaderName, HeaderValue, StatusCode, header},
    response::{IntoResponse, Response},
    routing::post,
};
use serde_json::{Value, json};
use std::time::Duration;

use crate::{
    app_state::AppState,
    audit,
    bridge::{json_rpc_error, tools::ToolSummary},
    catalog::{Backend, LocalServer, ServerMode, ServerTemplate, install::ResolvedServer},
    crypto, db,
    db::instances::{Instance, Profile},
    error::ApiError,
    net_guard,
    process::EnvValue,
    supervisor::SupervisorError,
};
use auth::Authenticated;

const SESSION_HEADER: HeaderName = HeaderName::from_static("mcp-session-id");
const INTERNAL_ERROR: i64 = -32603;
const INVALID_PARAMS: i64 = -32602;
const RATE_LIMIT_RETRY_SECS: &str = "60";

pub fn routes() -> Router<AppState> {
    Router::new().route(
        "/mcp/{slug}",
        post(handle_post).get(handle_get).delete(handle_delete),
    )
}

/// Transport and auth failures. MCP-level problems are JSON-RPC errors in a 200 instead.
#[derive(Debug, thiserror::Error)]
pub enum McpError {
    #[error("missing or invalid bearer token")]
    Unauthorized { challenge: Option<HeaderValue> },
    #[error("not found")]
    NotFound,
    #[error("{0}")]
    BadRequest(&'static str),
    #[error("Accept must include text/event-stream")]
    NotAcceptable,
    #[error("too many processes started recently")]
    RateLimited,
    #[error("the hub is at its process limit")]
    Unavailable,
    #[error("the server keeps crashing")]
    CoolingDown { retry_after_secs: u64 },
    #[error(transparent)]
    Internal(#[from] ApiError),
}

impl From<sqlx::Error> for McpError {
    fn from(error: sqlx::Error) -> Self {
        Self::Internal(error.into())
    }
}

impl From<crypto::CryptoError> for McpError {
    fn from(error: crypto::CryptoError) -> Self {
        Self::Internal(error.into())
    }
}

impl IntoResponse for McpError {
    fn into_response(self) -> Response {
        let text = self.to_string();
        match self {
            Self::Unauthorized { challenge } => {
                let mut response = StatusCode::UNAUTHORIZED.into_response();
                if let Some(challenge) = challenge {
                    response
                        .headers_mut()
                        .insert(header::WWW_AUTHENTICATE, challenge);
                }
                response
            }
            Self::NotFound => StatusCode::NOT_FOUND.into_response(),
            Self::BadRequest(_) => (StatusCode::BAD_REQUEST, text).into_response(),
            Self::NotAcceptable => (StatusCode::NOT_ACCEPTABLE, text).into_response(),
            Self::RateLimited => (
                StatusCode::TOO_MANY_REQUESTS,
                [(header::RETRY_AFTER, RATE_LIMIT_RETRY_SECS)],
                text,
            )
                .into_response(),
            Self::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, text).into_response(),
            Self::CoolingDown { retry_after_secs } => (
                StatusCode::SERVICE_UNAVAILABLE,
                [(header::RETRY_AFTER, retry_after_secs.to_string())],
                text,
            )
                .into_response(),
            Self::Internal(error) => error.into_response(),
        }
    }
}

/// How a parsed POST body should be treated. `id` + `method` is the only shape that
/// gets a response; notifications and responses to the server are just passed on.
enum Message {
    Initialize,
    Request,
    NoResponseExpected,
}

fn classify(message: &Value) -> Result<Message, McpError> {
    if message.is_array() {
        return Err(McpError::BadRequest("JSON-RPC batches are not supported"));
    }
    if !message.is_object() {
        return Err(McpError::BadRequest("body must be a JSON-RPC message"));
    }
    let id = message.get("id");
    if id.is_some_and(Value::is_null) {
        return Err(McpError::BadRequest("id must not be null"));
    }
    match (id, message.get("method").and_then(Value::as_str)) {
        (Some(_), Some("initialize")) => Ok(Message::Initialize),
        (None, Some("initialize")) => Err(McpError::BadRequest("initialize must have an id")),
        (Some(_), Some(_)) => Ok(Message::Request),
        _ => Ok(Message::NoResponseExpected),
    }
}

fn session_id(headers: &HeaderMap) -> Option<&str> {
    headers.get(SESSION_HEADER)?.to_str().ok()
}

fn required_session_id(headers: &HeaderMap) -> Result<&str, McpError> {
    match headers.get(SESSION_HEADER) {
        None => Err(McpError::BadRequest("Mcp-Session-Id header is required")),
        // A value that can't be a real id can't match any session.
        Some(_) => session_id(headers).ok_or(McpError::NotFound),
    }
}

/// An authenticated `/mcp/{slug}` request with its instance and profiles loaded.
struct Resolved<'a> {
    state: &'a AppState,
    auth: Authenticated,
    instance: Instance,
    profiles: Vec<Profile>,
    template: ServerTemplate,
}

/// One profile targeted by a single-profile request or by a multi-profile sub-request.
struct Target<'a> {
    state: &'a AppState,
    auth: &'a Authenticated,
    instance: &'a Instance,
    profile_id: i64,
    template: &'a ServerTemplate,
    filter_tools: bool,
}

async fn resolve<'a>(
    state: &'a AppState,
    headers: &HeaderMap,
    slug: &str,
) -> Result<Resolved<'a>, McpError> {
    let auth = auth::authenticate(state, headers, slug).await?;
    // Bound by id as well as URL, so a recreated slug doesn't revive old tokens.
    let instance = db::instances::get(&state.pool, auth.user_id, auth.instance_id)
        .await?
        .filter(|instance| instance.enabled && instance.slug == slug)
        .ok_or(McpError::NotFound)?;
    let template = state
        .template_for(&instance, auth.is_admin)
        .ok_or(McpError::NotFound)?;
    let profiles = db::instances::list_profiles(&state.pool, instance.id).await?;
    if profiles.is_empty() {
        return Err(McpError::NotFound);
    }
    Ok(Resolved {
        state,
        auth,
        instance,
        profiles,
        template,
    })
}

impl<'a> Resolved<'a> {
    fn single_target(&'a self) -> Target<'a> {
        Target {
            state: self.state,
            auth: &self.auth,
            instance: &self.instance,
            profile_id: self.profiles[0].id,
            template: &self.template,
            filter_tools: true,
        }
    }
}

impl Target<'_> {
    fn initialize_timeout(&self) -> Duration {
        Duration::from_secs(self.state.settings().limits.initialize_timeout_secs)
    }

    fn request_timeout(&self) -> Duration {
        Duration::from_secs(self.state.settings().limits.request_timeout_secs)
    }

    async fn audit(&self, event: &str, detail: Option<Value>) {
        audit::record(
            &self.state.pool,
            Some(self.auth.user_id),
            Some(self.instance.id),
            event,
            detail,
        )
        .await;
    }

    /// Decrypts every value of this profile that the catalog still allows.
    async fn decrypt_env(&self) -> Result<Vec<EnvValue>, McpError> {
        let dek = self.auth.dek()?;
        let rows = db::instances::env_ciphertexts(&self.state.pool, self.profile_id).await?;
        let mut values = Vec::with_capacity(rows.len());
        for row in rows {
            if self.template.env_spec(&row.env_var).is_some() {
                let value = crypto::decrypt_env(
                    &dek,
                    row.format_version,
                    self.instance.id,
                    self.profile_id,
                    &row.env_var,
                    &row.ciphertext,
                )?;
                values.push((row.env_var, value));
            }
        }
        Ok(values)
    }

    /// Checks that nothing required is missing. The reason is for the client: never a value.
    fn check_required(&self, values: &[EnvValue]) -> Result<(), String> {
        let set_vars = values.iter().map(|(name, _)| name.as_str()).collect();
        let missing = self.template.missing_required(&set_vars);
        if missing.is_empty() {
            return Ok(());
        }
        Err(format!(
            "this instance is missing required values: {}",
            missing.join(", ")
        ))
    }

    /// Like [`Self::check_required`], and re-checks URL values because DNS may have changed
    /// since they were saved.
    async fn check_values(&self, values: &[EnvValue]) -> Result<(), String> {
        self.check_required(values)?;
        let settings = self.state.settings();
        for (name, value) in values {
            net_guard::check_env_value(value, &settings.network)
                .await
                .map_err(|error| format!("{name} was rejected: {error}"))?;
        }
        Ok(())
    }

    /// What to run. A custom server installs now if it has to, so the error is for the client,
    /// who is that server's owner: it says why their package can't be installed.
    async fn resolved_server(&self, server: &LocalServer) -> Result<ResolvedServer, String> {
        if self.instance.custom.is_some() {
            return self
                .state
                .resolved_custom(server)
                .await
                .map_err(|error| error.to_string());
        }
        self.state
            .catalog_state()
            .bin_scripts
            .get(&server.id)
            .cloned()
            .ok_or_else(|| "this server is not installed".to_owned())
    }
}

/// Whether a request is `tools/list`, whose response gets filtered, and if so which page.
fn tool_list_page(target: &Target<'_>, message: &Value) -> Option<ToolListPage> {
    (target.filter_tools && message["method"] == "tools/list").then(|| ToolListPage {
        is_later_page: message["params"]["cursor"].is_string(),
    })
}

#[derive(Clone, Copy)]
struct ToolListPage {
    is_later_page: bool,
}

/// Stores what a `tools/list` returned. Failing to is only logged: it's for display.
async fn remember_tools(
    pool: &sqlx::PgPool,
    instance_id: i64,
    tools: &[ToolSummary],
    page: ToolListPage,
) {
    if let Err(error) =
        db::instances::record_tools(pool, instance_id, tools, page.is_later_page).await
    {
        tracing::error!(%error, "could not store the tool list");
    }
}

/// A failed start, as MCP sees it: the client shows the message to the user.
fn start_failure(id: &Value, error: SupervisorError) -> Result<Response, McpError> {
    match error {
        SupervisorError::SpawnRateLimited => Err(McpError::RateLimited),
        SupervisorError::TooManyProcesses | SupervisorError::NoFreePort => {
            Err(McpError::Unavailable)
        }
        SupervisorError::CrashBackoff { retry_after_secs } => {
            Err(McpError::CoolingDown { retry_after_secs })
        }
        SupervisorError::Scratch(_) | SupervisorError::Bridge(_) => {
            tracing::error!(%error, "could not start a child process");
            Ok(json_error(id, "could not start the server"))
        }
    }
}

fn json_error(id: &Value, message: &str) -> Response {
    Json(json_rpc_error(id, INTERNAL_ERROR, message)).into_response()
}

fn no_buffering() -> (HeaderName, HeaderValue) {
    (
        HeaderName::from_static("x-accel-buffering"),
        HeaderValue::from_static("no"),
    )
}

async fn handle_post(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
    body: Bytes,
) -> Result<Response, McpError> {
    let resolved = resolve(&state, &headers, &slug).await?;
    let mut message: Value = serde_json::from_slice(&body)
        .map_err(|_| McpError::BadRequest("body must be valid JSON"))?;
    let kind = classify(&message)?;
    tracing::info!(
        user_id = resolved.auth.user_id,
        instance_id = resolved.instance.id,
        method = message["method"].as_str().unwrap_or("response"),
        "mcp request"
    );
    if resolved.profiles.len() > 1 {
        return profiles::post(&resolved, &headers, kind, message).await;
    }

    let target = resolved.single_target();
    if matches!(kind, Message::Initialize) {
        if headers.contains_key(SESSION_HEADER) {
            return Err(McpError::BadRequest(
                "initialize must not carry an Mcp-Session-Id",
            ));
        }
        // A relay to a remote server can carry the server's questions back to the client.
        if target.template.local().is_some() {
            crate::bridge::strip_client_capabilities(&mut message);
        }
    }
    if message["method"] == "tools/call" {
        let tool = message["params"]["name"].as_str().unwrap_or_default();
        let detail = Some(json!({ "tool": audit::bounded(tool) }));
        if target
            .instance
            .disabled_tools
            .0
            .iter()
            .any(|name| name == tool)
        {
            target.audit("tool_call_blocked", detail).await;
            // Without an id it's a notification, which nothing can answer: just drop it.
            return Ok(match message.get("id") {
                Some(id) => Json(json_rpc_error(
                    id,
                    INVALID_PARAMS,
                    "tool disabled by MCP Hub",
                ))
                .into_response(),
                None => StatusCode::ACCEPTED.into_response(),
            });
        }
        target.audit("tool_call", detail).await;
    }
    match &target.template.backend {
        Backend::Remote(server) => remote::post(&target, server, &headers, kind, message).await,
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => stdio::post(&target, server, &headers, kind, message).await,
            ServerMode::Http => http::post(&target, server, &headers, kind, message).await,
        },
    }
}

async fn handle_get(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response, McpError> {
    let resolved = resolve(&state, &headers, &slug).await?;
    if resolved.profiles.len() > 1 {
        return Ok(profiles::get());
    }
    let target = resolved.single_target();
    match &target.template.backend {
        Backend::Remote(server) => remote::get(&target, server, &headers).await,
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => stdio::get(&target, &headers),
            ServerMode::Http => http::get(&target, server, &headers).await,
        },
    }
}

async fn handle_delete(
    State(state): State<AppState>,
    Path(slug): Path<String>,
    headers: HeaderMap,
) -> Result<Response, McpError> {
    let resolved = resolve(&state, &headers, &slug).await?;
    if resolved.profiles.len() > 1 {
        return profiles::delete(&resolved, &headers).await;
    }
    let target = resolved.single_target();
    match &target.template.backend {
        Backend::Remote(server) => remote::delete(&target, server, &headers).await,
        Backend::Local(server) => match server.mode {
            ServerMode::Stdio => stdio::delete(&target, &headers),
            ServerMode::Http => http::delete(&target, server, &headers).await,
        },
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn classifies_message_shapes() {
        assert!(matches!(
            classify(&json!({ "id": 1, "method": "initialize" })),
            Ok(Message::Initialize)
        ));
        assert!(matches!(
            classify(&json!({ "id": 1, "method": "tools/list" })),
            Ok(Message::Request)
        ));
        assert!(matches!(
            classify(&json!({ "method": "notifications/initialized" })),
            Ok(Message::NoResponseExpected)
        ));
        assert!(matches!(
            classify(&json!({ "id": 1, "result": {} })),
            Ok(Message::NoResponseExpected)
        ));
        for invalid in [
            json!([]),
            json!("text"),
            json!(1),
            json!({ "method": "initialize" }),
            json!({ "id": null, "method": "ping" }),
        ] {
            assert!(classify(&invalid).is_err(), "{invalid}");
        }
    }
}
