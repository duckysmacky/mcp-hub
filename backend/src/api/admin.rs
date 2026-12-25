//! Admin API: user management, invites, and live server configuration.

use axum::{
    Json, Router,
    extract::{Path, State},
    http::StatusCode,
    routing::{delete, get, post},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::{
    app_state::AppState,
    audit,
    auth::{self, AdminSession},
    cli::MAX_INVITE_DAYS,
    config::{
        self, AdminSettings, AuditSettings, CatalogSettings, HttpModeSettings, LimitSettings,
        NetworkSettings, OAuthSettings, PasswordKdfSettings, PathSettings, RateLimitSettings,
        RuntimeSettings, ServerSettings, SessionSettings, Settings,
    },
    crypto::{self, Dek, INVITE_CODE_PREFIX, Token, WrapKind},
    db,
    error::ApiError,
};

const MAX_INVITE_NOTE_CHARS: usize = 256;
const USERS_DISABLED: &str = "user management is disabled by the operator";
const ADMINS_DISABLED: &str = "admin promotion is disabled by the operator";
const CONFIG_DISABLED: &str = "config editing is disabled by the operator";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/users", get(list_users))
        .route("/users/{id}/promote", post(promote_user))
        .route("/users/{id}/demote", post(demote_user))
        .route("/users/{id}/disable", post(disable_user))
        .route("/users/{id}/enable", post(enable_user))
        .route("/users/{id}/reset-password", post(reset_password))
        .route("/invites", get(list_invites).post(create_invite))
        .route("/invites/{id}", delete(revoke_invite))
        .route("/config", get(get_config).put(update_config))
}

#[derive(Serialize)]
struct AdminUserResponse {
    id: i64,
    username: String,
    is_admin: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    disabled_at: Option<OffsetDateTime>,
    instance_count: i64,
}

async fn list_users(
    State(state): State<AppState>,
    admin: AdminSession,
) -> Result<Json<Vec<AdminUserResponse>>, ApiError> {
    admin.require(state.settings().admin.manage_users, USERS_DISABLED)?;
    let users = db::users::list_for_admin(&state.pool)
        .await?
        .into_iter()
        .map(|user| AdminUserResponse {
            id: user.id,
            username: user.username,
            is_admin: user.is_admin,
            created_at: user.created_at,
            disabled_at: user.disabled_at,
            instance_count: user.instance_count,
        })
        .collect();
    Ok(Json(users))
}

async fn promote_user(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(target_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_users, USERS_DISABLED)?;
    admin.require(settings.admin.manage_admins, ADMINS_DISABLED)?;

    db::users::set_admin(&state.pool, target_id, true, false).await?;
    db::instances::sync_custom_servers(
        &state.pool,
        settings.catalog.allow_custom_servers,
        settings.catalog.allow_custom_remotes,
        settings.admin.allow_custom_servers,
    )
    .await?;
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "user_promoted",
        Some(json!({ "target_user_id": target_id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn demote_user(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(target_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_users, USERS_DISABLED)?;
    admin.require(settings.admin.manage_admins, ADMINS_DISABLED)?;
    if target_id == admin.0.user_id {
        return Err(ApiError::Conflict("you cannot demote yourself".to_owned()));
    }

    db::users::set_admin(&state.pool, target_id, false, true).await?;
    let disabled_instances = db::instances::sync_custom_servers(
        &state.pool,
        settings.catalog.allow_custom_servers,
        settings.catalog.allow_custom_remotes,
        settings.admin.allow_custom_servers,
    )
    .await?;
    for instance_id in disabled_instances {
        state.supervisor.stop_instance(instance_id);
    }
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "user_demoted",
        Some(json!({ "target_user_id": target_id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn disable_user(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(target_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    admin.require(state.settings().admin.manage_users, USERS_DISABLED)?;
    if target_id == admin.0.user_id {
        return Err(ApiError::Conflict("you cannot disable yourself".to_owned()));
    }

    db::users::disable_guarded(&state.pool, target_id).await?;
    state.supervisor.stop_user(target_id);
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "user_disabled",
        Some(json!({ "target_user_id": target_id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn enable_user(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(target_id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    admin.require(state.settings().admin.manage_users, USERS_DISABLED)?;
    if !db::users::enable(&state.pool, target_id).await? {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "user_enabled",
        Some(json!({ "target_user_id": target_id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct ResetPasswordResponse {
    password: Zeroizing<String>,
}

async fn reset_password(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(target_id): Path<i64>,
) -> Result<Json<ResetPasswordResponse>, ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_users, USERS_DISABLED)?;
    if target_id == admin.0.user_id {
        return Err(ApiError::Conflict(
            "use account settings to change your own password".to_owned(),
        ));
    }
    db::users::find_by_id(&state.pool, target_id)
        .await?
        .ok_or(ApiError::NotFound)?;

    let password = Token::generate().encode("");
    let kek_salt = crypto::generate_salt();
    let params = settings.password_kdf.params();
    let hash_slot = state.password_hash_slot().await;
    let (password_hash, kek) =
        auth::hash_new_password(password.clone(), kek_salt.clone(), params).await?;
    drop(hash_slot);

    let wrapped_dek = crypto::wrap_dek(
        &kek,
        &Dek::generate(),
        WrapKind::Password,
        target_id,
        target_id,
    )?;
    db::users::reset_password(
        &state.pool,
        target_id,
        db::users::NewPassword {
            password_hash: &password_hash,
            kek_salt: &kek_salt,
            kek_params: params,
            wrapped_dek: &wrapped_dek,
        },
    )
    .await?;
    state.supervisor.stop_user(target_id);
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "password_reset",
        Some(json!({ "target_user_id": target_id })),
    )
    .await;
    Ok(Json(ResetPasswordResponse { password }))
}

#[derive(Serialize)]
struct AdminInviteResponse {
    id: i64,
    note: Option<String>,
    is_admin: bool,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    expires_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339::option")]
    used_at: Option<OffsetDateTime>,
    used_by_username: Option<String>,
}

async fn list_invites(
    State(state): State<AppState>,
    admin: AdminSession,
) -> Result<Json<Vec<AdminInviteResponse>>, ApiError> {
    admin.require(state.settings().admin.manage_users, USERS_DISABLED)?;
    let invites = db::invites::list(&state.pool)
        .await?
        .into_iter()
        .map(|invite| AdminInviteResponse {
            id: invite.id,
            note: invite.note,
            is_admin: invite.is_admin,
            created_at: invite.created_at,
            expires_at: invite.expires_at,
            used_at: invite.used_at,
            used_by_username: invite.used_by_username,
        })
        .collect();
    Ok(Json(invites))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateInviteRequest {
    #[serde(default = "default_invite_days")]
    days: u32,
    #[serde(default)]
    note: Option<String>,
    #[serde(default)]
    is_admin: bool,
}

fn default_invite_days() -> u32 {
    7
}

#[derive(Serialize)]
struct CreateInviteResponse {
    id: i64,
    code: Zeroizing<String>,
    is_admin: bool,
    days: u32,
}

async fn create_invite(
    State(state): State<AppState>,
    admin: AdminSession,
    Json(request): Json<CreateInviteRequest>,
) -> Result<(StatusCode, Json<CreateInviteResponse>), ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_users, USERS_DISABLED)?;
    if request.is_admin {
        admin.require(settings.admin.manage_admins, ADMINS_DISABLED)?;
    }
    if !(1..=MAX_INVITE_DAYS).contains(&request.days) {
        return Err(ApiError::BadRequest(format!(
            "days must be between 1 and {MAX_INVITE_DAYS}"
        )));
    }
    let note = request
        .note
        .as_deref()
        .map(str::trim)
        .filter(|text| !text.is_empty());
    if note.is_some_and(|text| text.chars().count() > MAX_INVITE_NOTE_CHARS) {
        return Err(ApiError::BadRequest(format!(
            "note must be at most {MAX_INVITE_NOTE_CHARS} characters"
        )));
    }

    let code = Token::generate();
    let id = db::invites::create(
        &state.pool,
        &code.hash(),
        note,
        request.days,
        request.is_admin,
    )
    .await?;
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "invite_created",
        Some(json!({ "invite_id": id, "is_admin": request.is_admin })),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(CreateInviteResponse {
            id,
            code: code.encode(INVITE_CODE_PREFIX),
            is_admin: request.is_admin,
            days: request.days,
        }),
    ))
}

async fn revoke_invite(
    State(state): State<AppState>,
    admin: AdminSession,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    admin.require(state.settings().admin.manage_users, USERS_DISABLED)?;
    if !db::invites::revoke(&state.pool, id).await? {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "invite_revoked",
        Some(json!({ "invite_id": id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Settings sections an admin is allowed to edit through the web UI.
#[derive(Clone, Debug, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct EditableSettings {
    pub server: ServerSettings,
    pub catalog: CatalogSettings,
    pub limits: LimitSettings,
    pub http_mode: HttpModeSettings,
    pub network: NetworkSettings,
    pub rate_limits: RateLimitSettings,
    pub audit: AuditSettings,
    pub sessions: SessionSettings,
    pub oauth: OAuthSettings,
    pub password_kdf: PasswordKdfSettings,
}

impl From<&Settings> for EditableSettings {
    fn from(settings: &Settings) -> Self {
        Self {
            server: settings.server.clone(),
            catalog: settings.catalog.clone(),
            limits: settings.limits.clone(),
            http_mode: settings.http_mode.clone(),
            network: settings.network.clone(),
            rate_limits: settings.rate_limits.clone(),
            audit: settings.audit.clone(),
            sessions: settings.sessions.clone(),
            oauth: settings.oauth.clone(),
            password_kdf: settings.password_kdf.clone(),
        }
    }
}

/// Operator-controlled sections shown read-only in the web UI.
#[derive(Clone, Debug, Serialize)]
struct ReadonlySettings {
    admin: AdminSettings,
    paths: PathSettings,
    runtimes: RuntimeSettings,
}

impl From<&Settings> for ReadonlySettings {
    fn from(settings: &Settings) -> Self {
        Self {
            admin: settings.admin.clone(),
            paths: settings.paths.clone(),
            runtimes: settings.runtimes.clone(),
        }
    }
}

#[derive(Serialize)]
struct AdminConfigResponse {
    writable: bool,
    settings_path: String,
    editable: EditableSettings,
    readonly: ReadonlySettings,
    restart_required: bool,
    restart_required_fields: Vec<&'static str>,
}

fn config_response(state: &AppState, settings: &Settings) -> AdminConfigResponse {
    let startup = &state.config.settings;
    let restart_required = settings.limits.max_body_bytes != startup.limits.max_body_bytes
        || settings.limits.max_concurrent_password_hashes
            != startup.limits.max_concurrent_password_hashes;
    AdminConfigResponse {
        writable: config::is_path_writable(&state.config.settings_path),
        settings_path: state.config.settings_path.display().to_string(),
        editable: EditableSettings::from(settings),
        readonly: ReadonlySettings::from(settings),
        restart_required,
        restart_required_fields: vec![
            "limits.max_body_bytes",
            "limits.max_concurrent_password_hashes",
        ],
    }
}

async fn get_config(
    State(state): State<AppState>,
    admin: AdminSession,
) -> Result<Json<AdminConfigResponse>, ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_config, CONFIG_DISABLED)?;
    Ok(Json(config_response(&state, &settings)))
}

async fn update_config(
    State(state): State<AppState>,
    admin: AdminSession,
    Json(editable): Json<EditableSettings>,
) -> Result<Json<AdminConfigResponse>, ApiError> {
    let _guard = state.config_write_lock.lock().await;
    let current = state.settings();
    admin.require(current.admin.manage_config, CONFIG_DISABLED)?;

    if !config::is_path_writable(&state.config.settings_path) {
        return Err(ApiError::Conflict(
            "settings file is not writable; check mount permissions".to_owned(),
        ));
    }

    // Preserve operator-controlled sections so admins can never escalate privileges or alter paths/runtimes.
    let merged = Settings {
        server: editable.server,
        admin: current.admin.clone(),
        catalog: editable.catalog,
        paths: current.paths.clone(),
        runtimes: current.runtimes.clone(),
        limits: editable.limits,
        http_mode: editable.http_mode,
        network: editable.network,
        rate_limits: editable.rate_limits,
        audit: editable.audit,
        sessions: editable.sessions,
        oauth: editable.oauth,
        password_kdf: editable.password_kdf,
    };
    merged.validate().map_err(ApiError::BadRequest)?;

    let toml_text = merged
        .to_toml()
        .map_err(|error| ApiError::BadRequest(format!("could not serialize settings: {error}")))?;
    let path = state.config.settings_path.clone();
    tokio::task::spawn_blocking(move || config::write_atomic(&path, &toml_text))
        .await?
        .map_err(|error| {
            tracing::error!(%error, "failed to write settings file");
            ApiError::Conflict(format!("could not write settings file: {error}"))
        })?;

    let custom_changed = merged.catalog.allow_custom_servers
        != current.catalog.allow_custom_servers
        || merged.catalog.allow_custom_remotes != current.catalog.allow_custom_remotes;
    state.settings.replace(merged.clone());
    if custom_changed {
        let disabled_instances = db::instances::sync_custom_servers(
            &state.pool,
            merged.catalog.allow_custom_servers,
            merged.catalog.allow_custom_remotes,
            merged.admin.allow_custom_servers,
        )
        .await?;
        for instance_id in disabled_instances {
            state.supervisor.stop_instance(instance_id);
        }
    }

    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "config_updated",
        None,
    )
    .await;
    Ok(Json(config_response(&state, &merged)))
}
