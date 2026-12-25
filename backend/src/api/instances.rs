//! Instance management. Env values are write-only: no response ever contains one.

use std::collections::{BTreeMap, HashMap, HashSet};

use axum::{
    Json, Router,
    extract::{Path, Query, State},
    http::StatusCode,
    routing::{get, patch, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;
use time::OffsetDateTime;
use zeroize::Zeroizing;

use crate::{
    app_state::AppState,
    audit,
    auth::CurrentSession,
    catalog::{
        Backend, CUSTOM_SERVER_ID, CustomServer, EnvSpec, RemoteAuth, RuntimeKind, ServerMode,
        ServerTemplate, ServerType, install,
    },
    crypto, db,
    db::instances::{
        DeleteProfileResult, Instance, Profile, is_valid_slug, normalize_profile_label,
    },
    error::ApiError,
    net_guard,
};

const MAX_ENV_VALUE_BYTES: usize = 64 * 1024;
const MAX_DISABLED_TOOLS: usize = 1000;
const MAX_TOOL_NAME_BYTES: usize = 1024;
const CUSTOM_SERVERS_OFF: &str = "the operator has turned custom servers off";
const CUSTOM_REMOTES_OFF: &str = "the operator has turned remote servers by URL off";
/// Set when a connection has to be made again. Also the flag `needs_attention` gets.
const RECONNECT_REQUIRED: &str = "reconnect_required";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/catalog", get(list_catalog))
        .route("/catalog/settings", get(catalog_settings))
        .route("/instances", get(list_instances).post(create_instance))
        .route(
            "/instances/{id}",
            get(get_instance)
                .patch(update_instance)
                .delete(delete_instance),
        )
        .route("/instances/{id}/profiles", post(create_profile))
        .route(
            "/instances/{id}/profiles/{profile}",
            patch(rename_profile).delete(delete_profile),
        )
        .route(
            "/instances/{id}/env/{var}",
            put(set_env_value).delete(delete_env_value),
        )
        .route("/instances/{id}/start", post(start_instance))
        .route("/instances/{id}/stop", post(stop_instance))
        .route("/instances/{id}/restart", post(restart_instance))
        .route("/instances/{id}/status", get(instance_status))
        .route("/instances/{id}/tools", get(instance_tools))
}

#[derive(Serialize)]
struct CatalogServer {
    id: String,
    #[serde(flatten)]
    source: Source,
    env: Vec<EnvSpec>,
}

/// Where a server comes from. A local one has the first three, a remote one the last two.
#[derive(Default, Serialize)]
struct Source {
    #[serde(rename = "type")]
    server_type: Option<ServerType>,
    mode: Option<ServerMode>,
    runtime: Option<RuntimeKind>,
    package: Option<String>,
    remote_url: Option<String>,
    auth: Option<RemoteAuth>,
}

impl From<&ServerTemplate> for Source {
    fn from(server: &ServerTemplate) -> Self {
        let source = Self {
            server_type: Some(server.server_type()),
            ..Self::default()
        };
        match &server.backend {
            Backend::Local(local) => Self {
                mode: Some(local.mode),
                runtime: Some(local.runtime),
                package: Some(local.package.clone()),
                ..source
            },
            Backend::Remote(remote) => Self {
                remote_url: Some(remote.url.to_string()),
                auth: Some(remote.auth),
                ..source
            },
        }
    }
}

async fn list_catalog(
    State(state): State<AppState>,
    _session: CurrentSession,
) -> Json<Vec<CatalogServer>> {
    let catalog_state = state.catalog_state();
    let servers = catalog_state
        .catalog
        .servers()
        .filter(|server| server.enabled)
        .map(|server| CatalogServer {
            id: server.id.clone(),
            source: server.into(),
            env: server.env.clone(),
        })
        .collect();
    Json(servers)
}

#[derive(Serialize)]
struct CatalogSettingsResponse {
    custom_servers: bool,
    custom_remotes: bool,
}

async fn catalog_settings(
    State(state): State<AppState>,
    session: CurrentSession,
) -> Json<CatalogSettingsResponse> {
    Json(CatalogSettingsResponse {
        custom_servers: state.can_use_custom_servers(session.is_admin),
        custom_remotes: state.can_use_custom_remotes(session.is_admin),
    })
}

#[derive(Serialize)]
struct EnvStatus {
    var: String,
    is_set: bool,
    #[serde(with = "time::serde::rfc3339")]
    updated_at: OffsetDateTime,
    in_catalog: bool,
    /// Only for vars the catalog marks `secret = false`. A secret is never returned.
    #[serde(skip_serializing_if = "Option::is_none")]
    value: Option<Zeroizing<String>>,
}

#[derive(Serialize)]
struct ConnectionStatus {
    /// `not_connected`, `connected` or `reconnect_required`.
    state: &'static str,
    issuer: Option<String>,
    #[serde(with = "time::serde::rfc3339::option")]
    connected_at: Option<OffsetDateTime>,
}

#[derive(Serialize)]
struct ProfileResponse {
    id: i64,
    label: String,
    env: Vec<EnvStatus>,
    missing_required: Vec<String>,
    /// Only for a remote server with an OAuth login. Never holds a token.
    connection: Option<ConnectionStatus>,
}

#[derive(Serialize)]
pub struct InstanceResponse {
    id: i64,
    slug: String,
    server_id: String,
    /// Fixed by the catalog or the custom definition. All `null` once the server has left it.
    #[serde(flatten)]
    source: Source,
    enabled: bool,
    needs_attention: Option<String>,
    url: String,
    profiles: Vec<ProfileResponse>,
    fallback_profile_id: Option<i64>,
    disabled_tools: Vec<String>,
    /// The owner's own definition. It holds no values: those are in each profile's `env`.
    custom: Option<CustomServer>,
    #[serde(with = "time::serde::rfc3339")]
    created_at: OffsetDateTime,
    #[serde(with = "time::serde::rfc3339")]
    updated_at: OffsetDateTime,
}

/// Decrypts one profile's non-secret values. Secrets are left out here, before anything
/// could put them in a response.
async fn readable_values(
    state: &AppState,
    session: &CurrentSession,
    instance_id: i64,
    profile_id: i64,
    template: &ServerTemplate,
) -> Result<HashMap<String, Zeroizing<String>>, ApiError> {
    let readable: Vec<_> = db::instances::env_ciphertexts(&state.pool, profile_id)
        .await?
        .into_iter()
        .filter(|row| {
            template
                .env_spec(&row.env_var)
                .is_some_and(|spec| !spec.secret)
        })
        .collect();
    if readable.is_empty() {
        return Ok(HashMap::new());
    }
    let dek = session.dek()?;
    readable
        .into_iter()
        .map(|row| {
            let value = crypto::decrypt_env(
                &dek,
                row.format_version,
                instance_id,
                profile_id,
                &row.env_var,
                &row.ciphertext,
            )?;
            Ok((row.env_var, value))
        })
        .collect()
}

/// The state of a profile's OAuth connection, or `None` if its server uses none.
async fn connection_status(
    state: &AppState,
    profile_id: i64,
    template: &ServerTemplate,
) -> Result<Option<ConnectionStatus>, ApiError> {
    let Some(server) = template
        .remote()
        .filter(|server| server.auth == RemoteAuth::Oauth)
    else {
        return Ok(None);
    };
    let connection = db::connections::get(&state.pool, profile_id).await?;
    let connection_state = match &connection {
        None => "not_connected",
        // Tokens are only for the address they were issued for.
        Some(connection) if connection.server_url != server.url.as_str() => RECONNECT_REQUIRED,
        Some(connection) if connection.reconnect_required => RECONNECT_REQUIRED,
        Some(_) => "connected",
    };
    let (issuer, connected_at) = connection
        .map(|connection| (connection.issuer, connection.connected_at))
        .unzip();
    Ok(Some(ConnectionStatus {
        state: connection_state,
        issuer,
        connected_at,
    }))
}

async fn describe_profile(
    state: &AppState,
    session: &CurrentSession,
    instance_id: i64,
    profile: Profile,
    template: Option<&ServerTemplate>,
) -> Result<ProfileResponse, ApiError> {
    let mut readable = match template {
        Some(template) => {
            readable_values(state, session, instance_id, profile.id, template).await?
        }
        None => HashMap::new(),
    };
    let connection = match template {
        Some(template) => connection_status(state, profile.id, template).await?,
        None => None,
    };
    let env: Vec<EnvStatus> = db::instances::list_env(&state.pool, profile.id)
        .await?
        .into_iter()
        .map(|entry| EnvStatus {
            in_catalog: template.is_some_and(|server| server.env_spec(&entry.env_var).is_some()),
            value: readable.remove(&entry.env_var),
            var: entry.env_var,
            is_set: true,
            updated_at: entry.updated_at,
        })
        .collect();
    let set_vars: HashSet<&str> = env.iter().map(|entry| entry.var.as_str()).collect();
    let missing_required = template.map_or_else(Vec::new, |server| {
        server
            .missing_required(&set_vars)
            .into_iter()
            .map(str::to_owned)
            .collect()
    });
    Ok(ProfileResponse {
        id: profile.id,
        label: profile.label,
        env,
        missing_required,
        connection,
    })
}

async fn describe(
    state: &AppState,
    session: &CurrentSession,
    instance: Instance,
) -> Result<InstanceResponse, ApiError> {
    let template = state.template_for(&instance, session.is_admin);
    let template = template.as_ref();
    let raw_profiles = db::instances::list_profiles(&state.pool, instance.id).await?;
    let mut profiles = Vec::with_capacity(raw_profiles.len());
    for profile in raw_profiles {
        profiles.push(describe_profile(state, session, instance.id, profile, template).await?);
    }
    let needs_reconnect = profiles.iter().any(|profile| {
        profile
            .connection
            .as_ref()
            .is_some_and(|connection| connection.state == RECONNECT_REQUIRED)
    });
    Ok(InstanceResponse {
        id: instance.id,
        url: format!("{}/mcp/{}", state.config.public_url.as_str(), instance.slug),
        slug: instance.slug,
        server_id: instance.server_id,
        source: template.map(Source::from).unwrap_or_default(),
        enabled: instance.enabled,
        needs_attention: instance
            .needs_attention
            .or_else(|| needs_reconnect.then(|| RECONNECT_REQUIRED.to_owned())),
        profiles,
        fallback_profile_id: instance.fallback_profile_id,
        disabled_tools: instance.disabled_tools.0,
        custom: instance.custom.map(|custom| custom.0),
        created_at: instance.created_at,
        updated_at: instance.updated_at,
    })
}

#[derive(Deserialize)]
pub(super) struct ProfileQuery {
    pub profile: Option<i64>,
}

/// Resolves `?profile=<id>` on an already-owned instance, defaulting to its first profile.
pub(super) async fn resolve_profile(
    state: &AppState,
    session: &CurrentSession,
    instance_id: i64,
    profile_id: Option<i64>,
) -> Result<Profile, ApiError> {
    match profile_id {
        Some(profile_id) => {
            db::instances::get_profile(&state.pool, session.user_id, instance_id, profile_id)
                .await?
                .ok_or(ApiError::NotFound)
        }
        None => db::instances::list_profiles(&state.pool, instance_id)
            .await?
            .into_iter()
            .next()
            .ok_or(ApiError::NotFound),
    }
}

pub(super) async fn owned_instance(
    state: &AppState,
    session: &CurrentSession,
    id: i64,
) -> Result<Instance, ApiError> {
    db::instances::get(&state.pool, session.user_id, id)
        .await?
        .ok_or(ApiError::NotFound)
}

pub(super) fn template_of(
    state: &AppState,
    session: &CurrentSession,
    instance: &Instance,
) -> Result<ServerTemplate, ApiError> {
    let template = state
        .template_for(instance, session.is_admin)
        .ok_or_else(|| {
            ApiError::Conflict(match &instance.custom {
                Some(custom) => custom_off(&custom.0).to_owned(),
                None => "this server was removed from the catalog".to_owned(),
            })
        })?;
    if !template.enabled {
        return Err(ApiError::Conflict(
            "the operator has turned this server off".to_owned(),
        ));
    }
    Ok(template)
}

fn validate_slug(slug: &str) -> Result<(), ApiError> {
    if is_valid_slug(slug) {
        Ok(())
    } else {
        Err(ApiError::BadRequest(
            "slug must be lowercase letters, digits, and dashes, starting with a letter or digit"
                .to_owned(),
        ))
    }
}

async fn list_instances(
    State(state): State<AppState>,
    session: CurrentSession,
) -> Result<Json<Vec<InstanceResponse>>, ApiError> {
    let mut responses = Vec::new();
    for instance in db::instances::list(&state.pool, session.user_id).await? {
        responses.push(describe(&state, &session, instance).await?);
    }
    Ok(Json(responses))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateInstance {
    /// A catalog server, or `custom` for a definition of the user's own.
    #[serde(default)]
    server_id: Option<String>,
    slug: String,
    #[serde(default)]
    custom: Option<CustomServer>,
}

fn custom_off(custom: &CustomServer) -> &'static str {
    match custom {
        CustomServer::Local(_) => CUSTOM_SERVERS_OFF,
        CustomServer::Remote(_) => CUSTOM_REMOTES_OFF,
    }
}

/// Checks a definition sent by a user, and that this hub accepts its kind for this user.
pub(super) async fn check_custom(
    state: &AppState,
    session: &CurrentSession,
    custom: &CustomServer,
) -> Result<ServerTemplate, ApiError> {
    if !state.allows_custom(custom, session.is_admin) {
        return Err(ApiError::BadRequest(custom_off(custom).to_owned()));
    }
    custom.validate().map_err(ApiError::BadRequest)?;
    let template = custom.to_template(0).map_err(ApiError::BadRequest)?;
    if let Some(remote) = template.remote() {
        if remote.is_hub(&state.config.public_url) {
            return Err(ApiError::BadRequest(
                "the URL points at this hub".to_owned(),
            ));
        }
        net_guard::check_url(&remote.url, &state.settings().network)
            .await
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    }
    Ok(template)
}

/// Installs a custom local server under its instance's id. A remote one needs nothing.
async fn install_definition(
    state: &AppState,
    custom: &CustomServer,
    instance_id: i64,
) -> Result<(), ApiError> {
    let template = custom
        .to_template(instance_id)
        .map_err(ApiError::BadRequest)?;
    if let Some(local) = template.local() {
        state
            .install_custom(local)
            .await
            .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    }
    Ok(())
}

/// What the audit trail says about a definition.
fn definition_detail(custom: &CustomServer) -> serde_json::Value {
    match custom {
        CustomServer::Local(local) => json!({ "package": local.package }),
        CustomServer::Remote(remote) => json!({ "remote_url": remote.url }),
    }
}

async fn create_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Json(request): Json<CreateInstance>,
) -> Result<(StatusCode, Json<InstanceResponse>), ApiError> {
    validate_slug(&request.slug)?;
    let catalog_state = state.catalog_state();
    let server_id = match (&request.server_id, &request.custom) {
        (Some(id), None)
            if catalog_state
                .catalog
                .get(id)
                .is_some_and(|server| server.enabled) =>
        {
            id.as_str()
        }
        (None, Some(custom)) => {
            check_custom(&state, &session, custom).await?;
            CUSTOM_SERVER_ID
        }
        _ => return Err(ApiError::BadRequest("unknown server".to_owned())),
    };
    // ponytail: two concurrent creates can pass this together. It bounds abuse, not exactly.
    let max_instances = state.settings().limits.max_instances_per_user;
    if db::instances::count(&state.pool, session.user_id).await? >= max_instances {
        return Err(ApiError::Conflict(format!(
            "you can have at most {max_instances} instances"
        )));
    }
    let instance = db::instances::create(
        &state.pool,
        session.user_id,
        &request.slug,
        server_id,
        request.custom.as_ref(),
    )
    .await?;
    let mut detail = json!({ "server_id": instance.server_id, "slug": instance.slug });
    if let Some(custom) = &request.custom {
        // Installed after the insert, as its directory is named after the instance id.
        if let Err(error) = install_definition(&state, custom, instance.id).await {
            db::instances::delete(&state.pool, session.user_id, instance.id).await?;
            return Err(error);
        }
        detail["custom"] = definition_detail(custom);
    }
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(instance.id),
        "instance_created",
        Some(detail),
    )
    .await;
    Ok((
        StatusCode::CREATED,
        Json(describe(&state, &session, instance).await?),
    ))
}

async fn get_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<Json<InstanceResponse>, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    Ok(Json(describe(&state, &session, instance).await?))
}

fn deserialize_optional_nullable<'de, D, T>(deserializer: D) -> Result<Option<Option<T>>, D::Error>
where
    D: serde::Deserializer<'de>,
    T: Deserialize<'de>,
{
    Ok(Some(Option::deserialize(deserializer)?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateInstance {
    slug: Option<String>,
    disabled_tools: Option<Vec<String>>,
    /// Only on a custom instance.
    custom: Option<CustomServer>,
    #[serde(default, deserialize_with = "deserialize_optional_nullable")]
    fallback_profile_id: Option<Option<i64>>,
}

async fn update_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
    Json(request): Json<UpdateInstance>,
) -> Result<Json<InstanceResponse>, ApiError> {
    if let Some(slug) = &request.slug {
        validate_slug(slug)?;
    }
    if let Some(tools) = &request.disabled_tools {
        let is_bounded = tools.len() <= MAX_DISABLED_TOOLS
            && tools
                .iter()
                .all(|name| !name.is_empty() && name.len() <= MAX_TOOL_NAME_BYTES);
        if !is_bounded {
            return Err(ApiError::BadRequest(
                "disabled_tools has too many names or an invalid one".to_owned(),
            ));
        }
    }
    if let Some(Some(profile_id)) = request.fallback_profile_id {
        owned_instance(&state, &session, id).await?;
        let exists =
            db::instances::get_profile(&state.pool, session.user_id, id, profile_id).await?;
        if exists.is_none() {
            return Err(ApiError::BadRequest("unknown profile".to_owned()));
        }
    }
    if let Some(custom) = &request.custom {
        update_custom(&state, &session, id, custom).await?;
    }
    let instance = db::instances::update(
        &state.pool,
        session.user_id,
        id,
        request.slug.as_deref(),
        request.disabled_tools.as_deref(),
        request.fallback_profile_id,
    )
    .await?
    .ok_or(ApiError::NotFound)?;
    // Running processes were started under the old slug or fallback schema. The tool filter
    // needs no restart: it's applied to every request.
    if request.slug.is_some() || request.fallback_profile_id.is_some() {
        state.supervisor.stop_instance(id);
    }
    Ok(Json(describe(&state, &session, instance).await?))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct ProfileLabelRequest {
    label: String,
}

async fn create_profile(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
    Json(request): Json<ProfileLabelRequest>,
) -> Result<(StatusCode, Json<ProfileResponse>), ApiError> {
    let label =
        normalize_profile_label(&request.label).map_err(|msg| ApiError::BadRequest(msg.into()))?;
    let instance = owned_instance(&state, &session, id).await?;
    let template = state.template_for(&instance, session.is_admin);
    let profile = db::instances::create_profile(&state.pool, session.user_id, id, &label).await?;
    state.supervisor.stop_instance(id);
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "profile_created",
        Some(json!({ "profile_id": profile.id, "label": profile.label })),
    )
    .await;
    let described = describe_profile(&state, &session, id, profile, template.as_ref()).await?;
    Ok((StatusCode::CREATED, Json(described)))
}

async fn rename_profile(
    State(state): State<AppState>,
    session: CurrentSession,
    Path((id, profile_id)): Path<(i64, i64)>,
    Json(request): Json<ProfileLabelRequest>,
) -> Result<Json<ProfileResponse>, ApiError> {
    let label =
        normalize_profile_label(&request.label).map_err(|msg| ApiError::BadRequest(msg.into()))?;
    let instance = owned_instance(&state, &session, id).await?;
    let template = state.template_for(&instance, session.is_admin);
    let profile =
        db::instances::rename_profile(&state.pool, session.user_id, id, profile_id, &label)
            .await?
            .ok_or(ApiError::NotFound)?;
    state.supervisor.stop_instance(id);
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "profile_renamed",
        Some(json!({ "profile_id": profile.id, "label": profile.label })),
    )
    .await;
    let described = describe_profile(&state, &session, id, profile, template.as_ref()).await?;
    Ok(Json(described))
}

async fn delete_profile(
    State(state): State<AppState>,
    session: CurrentSession,
    Path((id, profile_id)): Path<(i64, i64)>,
) -> Result<StatusCode, ApiError> {
    match db::instances::delete_profile(&state.pool, session.user_id, id, profile_id).await? {
        DeleteProfileResult::Deleted => {}
        DeleteProfileResult::NotFound => return Err(ApiError::NotFound),
        DeleteProfileResult::LastProfile => {
            return Err(ApiError::Conflict(
                "you can't remove the last profile".to_owned(),
            ));
        }
    }
    state.supervisor.stop_instance(id);
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "profile_deleted",
        Some(json!({ "profile_id": profile_id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

/// Replaces a definition. Running processes read the files being replaced, so they stop first,
/// and a failed install keeps the old definition, which installs again when next needed.
async fn update_custom(
    state: &AppState,
    session: &CurrentSession,
    id: i64,
    custom: &CustomServer,
) -> Result<(), ApiError> {
    let instance = owned_instance(state, session, id).await?;
    let Some(current) = &instance.custom else {
        return Err(ApiError::BadRequest(
            "only a custom instance has a definition to change".to_owned(),
        ));
    };
    let (CustomServer::Local(current), CustomServer::Local(new)) = (&current.0, custom) else {
        // Otherwise a stolen web session could send a saved token to another server.
        return Err(ApiError::BadRequest(
            "a remote server's address can't be changed; add it again instead".to_owned(),
        ));
    };
    check_custom(state, session, custom).await?;
    state.supervisor.stop_instance(id);
    if current.runtime != new.runtime || current.package != new.package {
        install_definition(state, custom, id).await?;
    }
    db::instances::update_custom(&state.pool, session.user_id, id, custom).await?;
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "custom_server_updated",
        Some(definition_detail(custom)),
    )
    .await;
    Ok(())
}

async fn delete_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !db::instances::delete(&state.pool, session.user_id, id).await? {
        return Err(ApiError::NotFound);
    }
    state.supervisor.forget_instance(id);
    let settings = state.settings();
    if let Err(error) = install::remove_custom(id, &settings).await {
        tracing::warn!(%error, instance_id = id, "could not remove a custom server's files");
    }
    let detail = json!({ "instance_id": id });
    audit::record(
        &state.pool,
        Some(session.user_id),
        None,
        "instance_deleted",
        Some(detail),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct SetEnvValue {
    value: Zeroizing<String>,
}

async fn set_env_value(
    State(state): State<AppState>,
    session: CurrentSession,
    Path((id, var)): Path<(i64, String)>,
    Query(query): Query<ProfileQuery>,
    Json(request): Json<SetEnvValue>,
) -> Result<StatusCode, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    let template = template_of(&state, &session, &instance)?;
    let profile = resolve_profile(&state, &session, id, query.profile).await?;
    let spec = template.env_spec(&var).ok_or_else(|| {
        ApiError::BadRequest("this server doesn't allow that variable".to_owned())
    })?;
    if request.value.len() > MAX_ENV_VALUE_BYTES {
        return Err(ApiError::BadRequest("value is too long".to_owned()));
    }
    // A NUL can't exist in a process env, so the child could never be spawned.
    if request.value.contains('\0') {
        return Err(ApiError::BadRequest("value contains a NUL byte".to_owned()));
    }
    spec.validate_value(&request.value)
        .map_err(ApiError::BadRequest)?;
    let existing = db::instances::list_env(&state.pool, profile.id).await?;
    if let Some(conflict) = existing
        .iter()
        .find(|entry| spec.conflicts.contains(&entry.env_var))
    {
        return Err(ApiError::Conflict(format!(
            "{var} can't be set together with {}; remove that first",
            conflict.env_var
        )));
    }
    net_guard::check_env_value(&request.value, &state.settings().network)
        .await
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;

    let dek = session.dek()?;
    let ciphertext = crypto::encrypt_env(&dek, profile.id, &var, &request.value)?;
    db::instances::set_env(&state.pool, profile.id, &var, &ciphertext).await?;
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "env_set",
        Some(json!({ "var": var, "profile_id": profile.id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn delete_env_value(
    State(state): State<AppState>,
    session: CurrentSession,
    Path((id, var)): Path<(i64, String)>,
    Query(query): Query<ProfileQuery>,
) -> Result<StatusCode, ApiError> {
    owned_instance(&state, &session, id).await?;
    let profile = resolve_profile(&state, &session, id, query.profile).await?;
    if !db::instances::delete_env(&state.pool, profile.id, &var).await? {
        return Err(ApiError::NotFound);
    }
    audit::record(
        &state.pool,
        Some(session.user_id),
        Some(id),
        "env_removed",
        Some(json!({ "var": var, "profile_id": profile.id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn start_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    let template = template_of(&state, &session, &instance)?;
    let uses_oauth = template
        .remote()
        .is_some_and(|server| server.auth == RemoteAuth::Oauth);
    let profiles = db::instances::list_profiles(&state.pool, id).await?;
    let mut first_missing_env: Option<Vec<String>> = None;
    let mut any_env_complete = false;
    let mut any_complete = false;

    for profile in &profiles {
        let existing = db::instances::list_env(&state.pool, profile.id).await?;
        let set_vars = existing
            .iter()
            .map(|entry| entry.env_var.as_str())
            .collect();
        let missing = template.missing_required(&set_vars);
        if !missing.is_empty() {
            if first_missing_env.is_none() {
                first_missing_env = Some(missing.into_iter().map(str::to_owned).collect());
            }
            continue;
        }
        any_env_complete = true;
        let connected = !uses_oauth
            || db::connections::get(&state.pool, profile.id)
                .await?
                .is_some();
        if connected {
            any_complete = true;
            break;
        }
    }

    if !any_complete {
        if !any_env_complete && let Some(missing) = first_missing_env {
            return Err(ApiError::Conflict(format!(
                "set these values first: {}",
                missing.join(", ")
            )));
        }
        return Err(ApiError::Conflict("connect this server first".to_owned()));
    }

    db::instances::set_enabled(&state.pool, session.user_id, id, true).await?;
    db::instances::clear_secrets_reset(&state.pool, id).await?;
    Ok(StatusCode::NO_CONTENT)
}

async fn stop_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    if !db::instances::set_enabled(&state.pool, session.user_id, id, false).await? {
        return Err(ApiError::NotFound);
    }
    state.supervisor.stop_instance(id);
    Ok(StatusCode::NO_CONTENT)
}

async fn restart_instance(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<StatusCode, ApiError> {
    owned_instance(&state, &session, id).await?;
    state.supervisor.stop_instance(id);
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Serialize)]
struct StatusResponse {
    enabled: bool,
    needs_attention: Option<String>,
    #[serde(flatten)]
    source: Source,
    live_processes: usize,
    last_exit: Option<String>,
    output_tail: String,
}

async fn instance_status(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<Json<StatusResponse>, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    let status = state.supervisor.instance_status(id);
    let template = state.template_for(&instance, session.is_admin);
    let template = template.as_ref();
    let needs_reconnect = match template
        .and_then(|server| server.remote())
        .filter(|server| server.auth == RemoteAuth::Oauth)
    {
        Some(server) => {
            db::connections::any_needs_reconnect(&state.pool, instance.id, server.url.as_str())
                .await?
        }
        None => false,
    };
    Ok(Json(StatusResponse {
        enabled: instance.enabled,
        source: template.map(Source::from).unwrap_or_default(),
        needs_attention: instance
            .needs_attention
            .or_else(|| needs_reconnect.then(|| RECONNECT_REQUIRED.to_owned())),
        live_processes: status.live_processes,
        last_exit: status.last_exit,
        output_tail: status.output_tail,
    }))
}

#[derive(Serialize)]
struct ToolStatus {
    name: String,
    description: Option<String>,
    disabled: bool,
}

/// The tools seen in the last `tools/list`, plus disabled ones that weren't: a filter the
/// user set must stay visible and removable.
async fn instance_tools(
    State(state): State<AppState>,
    session: CurrentSession,
    Path(id): Path<i64>,
) -> Result<Json<Vec<ToolStatus>>, ApiError> {
    let instance = owned_instance(&state, &session, id).await?;
    let disabled = instance.disabled_tools.0;
    let mut tools: BTreeMap<String, ToolStatus> = BTreeMap::new();
    for tool in db::instances::last_tools(&state.pool, id).await? {
        tools
            .entry(tool.name.clone())
            .or_insert_with(|| ToolStatus {
                disabled: disabled.contains(&tool.name),
                name: tool.name,
                description: tool.description,
            });
    }
    for name in disabled {
        tools.entry(name.clone()).or_insert(ToolStatus {
            name,
            description: None,
            disabled: true,
        });
    }
    Ok(Json(tools.into_values().collect()))
}
