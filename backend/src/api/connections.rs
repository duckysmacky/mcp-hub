//! Connecting instances to remote servers.

use std::collections::BTreeMap;

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    response::{IntoResponse, Redirect, Response},
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use super::instances::{ProfileQuery, check_custom, owned_instance, resolve_profile, template_of};
use crate::{
    app_state::AppState,
    audit,
    auth::CurrentSession,
    catalog::{CustomRemote, CustomServer, RemoteAuth},
    connect::{self, CALLBACK_PATH, Callback, DetectedAuth, Finished},
    db,
    error::ApiError,
};

/// One budget for every route here that makes the hub call somewhere.
const BUCKET: &str = "remote_connect";

pub fn routes(state: &AppState) -> Router<AppState> {
    Router::new()
        .route(
            "/remote/check",
            state.limited(BUCKET, |limits| limits.remote_connect, post(check_remote)),
        )
        .route(
            "/instances/{id}/connect",
            state.limited(
                BUCKET,
                |limits| limits.remote_connect,
                post(connect_instance),
            ),
        )
        .route("/instances/{id}/connection", delete(disconnect_instance))
}

/// Where login services send the browser back to. It changes state on a `GET`, which the
/// single-use `state` parameter makes safe.
pub fn callback_route(state: &AppState) -> Router<AppState> {
    Router::new().route(
        CALLBACK_PATH,
        state.limited(BUCKET, |limits| limits.remote_connect, get(callback)),
    )
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CheckRemote {
    url: String,
}

#[derive(Serialize)]
struct CheckResponse {
    /// `null` when the server doesn't make it clear.
    auth: Option<DetectedAuth>,
}

async fn check_remote(
    State(state): State<AppState>,
    session: CurrentSession,
    Json(request): Json<CheckRemote>,
) -> Result<Json<CheckResponse>, ApiError> {
    let custom = CustomServer::Remote(CustomRemote {
        url: request.url,
        auth: RemoteAuth::None,
        headers: BTreeMap::new(),
        env: Vec::new(),
    });
    let template = check_custom(&state, &session, &custom).await?;
    let server = template.remote().ok_or(ApiError::NotFound)?;
    // The user can still pick for themselves, so a server that's down isn't an error.
    let auth = connect::detect_auth(&state, server).await.unwrap_or(None);
    Ok(Json(CheckResponse { auth }))
}

#[derive(Serialize)]
struct ConnectResponse {
    authorize_url: String,
}

async fn connect_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
    Query(query): Query<ProfileQuery>,
) -> Result<Json<ConnectResponse>, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    let template = template_of(&state, &session, &instance)?;
    let server = template
        .remote()
        .filter(|server| server.auth == RemoteAuth::Oauth)
        .ok_or_else(|| ApiError::BadRequest("this server has no login to connect".to_owned()))?;
    let profile = resolve_profile(&state, &session, id, query.profile).await?;
    let dek = session.dek()?;
    let authorize_url = connect::begin(&state, session.user_id, profile.id, server, &dek).await?;
    Ok(Json(ConnectResponse {
        authorize_url: authorize_url.into(),
    }))
}

async fn disconnect_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
    Query(query): Query<ProfileQuery>,
) -> Result<StatusCode, ApiError> {
    owned_instance(&state, &session, id).await?;
    let profile = resolve_profile(&state, &session, id, query.profile).await?;
    if !db::connections::delete(&state.pool, session.user_id, id, profile.id).await? {
        return Err(ApiError::NotFound);
    }
    state.supervisor.stop_instance(id);
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "disconnected",
        Some(json!({ "profile_id": profile.id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn callback(
    State(state): State<AppState>,
    session: Result<CurrentSession, ApiError>,
    Query(callback): Query<Callback>,
) -> Response {
    let finished = match session {
        Ok(session) => finish(&state, &session, callback).await,
        Err(ApiError::Unauthorized) => Ok(Finished::Unknown),
        Err(error) => Err(error),
    };
    let to_instance = |id: i64, result: &str| format!("/instances/{id}?connection={result}");
    let destination = match finished {
        Ok(Finished::Connected { instance_id }) => to_instance(instance_id, "connected"),
        Ok(Finished::Denied { instance_id }) => to_instance(instance_id, "denied"),
        Ok(Finished::Failed { instance_id }) => to_instance(instance_id, "failed"),
        Ok(Finished::Unknown) => "/instances?connection=expired".to_owned(),
        Err(error) => return error.into_response(),
    };
    Redirect::to(&destination).into_response()
}

async fn finish(
    state: &AppState,
    session: &CurrentSession,
    callback: Callback,
) -> Result<Finished, ApiError> {
    let dek = session.dek()?;
    connect::finish(state, session.user_id, session.is_admin, &dek, callback).await
}
