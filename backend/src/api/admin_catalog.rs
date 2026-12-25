//! Admin catalog editor API: CRUD for `catalog.toml` (local and remote servers),
//! automatic `catalog.lock` generation for local servers, package installation,
//! live reload, and instance synchronization.

use std::{collections::BTreeMap, path::Path, time::Duration};

use axum::{
    Json, Router,
    extract::{Path as UrlPath, State},
    http::StatusCode,
    routing::{get, post, put},
};
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::{
    app_state::{AppState, CatalogState},
    audit,
    auth::AdminSession,
    catalog::{
        self, Backend, Catalog, EnvSpec, HttpSettings, RemoteAuth, RuntimeKind, ServerEntry,
        ServerMode, ServerTemplate, ServerType,
        install::{self, InstallError},
        lock::CatalogLock,
    },
    config, db,
    error::ApiError,
};

const CATALOG_DISABLED: &str = "catalog editing is disabled by the operator";

pub fn routes() -> Router<AppState> {
    Router::new()
        .route("/catalog", get(get_catalog))
        .route("/catalog/servers", post(create_server))
        .route(
            "/catalog/servers/{id}",
            put(update_server).delete(delete_server),
        )
        .route("/catalog/servers/{id}/reinstall", post(reinstall_server))
}

#[derive(Serialize)]
struct AdminCatalogServer {
    id: String,
    enabled: bool,
    #[serde(rename = "type")]
    server_type: ServerType,
    env: Vec<EnvSpec>,
    mode: Option<ServerMode>,
    runtime: Option<RuntimeKind>,
    package: Option<String>,
    bin: Option<String>,
    bin_args: Vec<String>,
    http: Option<HttpSettings>,
    url: Option<String>,
    auth: Option<RemoteAuth>,
    headers: BTreeMap<String, String>,
    locked: bool,
    instance_count: i64,
}

impl AdminCatalogServer {
    fn from_template(server: &ServerTemplate, locked: bool, instance_count: i64) -> Self {
        match &server.backend {
            Backend::Local(local) => Self {
                id: server.id.clone(),
                enabled: server.enabled,
                server_type: ServerType::Local,
                env: server.env.clone(),
                mode: Some(local.mode),
                runtime: Some(local.runtime),
                package: Some(local.package.clone()),
                bin: local.bin.clone(),
                bin_args: local.bin_args.clone(),
                http: local.http.clone(),
                url: None,
                auth: None,
                headers: BTreeMap::new(),
                locked,
                instance_count,
            },
            Backend::Remote(remote) => Self {
                id: server.id.clone(),
                enabled: server.enabled,
                server_type: ServerType::Remote,
                env: server.env.clone(),
                mode: None,
                runtime: None,
                package: None,
                bin: None,
                bin_args: Vec::new(),
                http: None,
                url: Some(remote.url.to_string()),
                auth: Some(remote.auth),
                headers: remote.headers.clone(),
                locked: false,
                instance_count,
            },
        }
    }
}

#[derive(Serialize)]
struct AdminCatalogResponse {
    writable: bool,
    catalog_path: String,
    lock_path: String,
    servers: Vec<AdminCatalogServer>,
}

async fn get_catalog(
    State(state): State<AppState>,
    admin: AdminSession,
) -> Result<Json<AdminCatalogResponse>, ApiError> {
    let settings = state.settings();
    admin.require(settings.admin.manage_catalog, CATALOG_DISABLED)?;

    let catalog_state = state.catalog_state();
    let counts = db::instances::counts_by_server(&state.pool).await?;
    let servers = catalog_state
        .catalog
        .servers()
        .map(|server| {
            let locked = catalog_state.lock.get(&server.id).is_some();
            let count = counts.get(&server.id).copied().unwrap_or(0);
            AdminCatalogServer::from_template(server, locked, count)
        })
        .collect();

    let catalog_path = &settings.paths.catalog;
    let lock_path = CatalogLock::path_for(catalog_path);
    Ok(Json(AdminCatalogResponse {
        writable: config::is_path_writable(catalog_path),
        catalog_path: catalog_path.display().to_string(),
        lock_path: lock_path.display().to_string(),
        servers,
    }))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateCatalogServer {
    #[serde(default = "default_true")]
    enabled: bool,
    #[serde(default, rename = "type")]
    server_type: ServerType,
    #[serde(default)]
    env: Vec<EnvSpec>,

    mode: Option<ServerMode>,
    runtime: Option<RuntimeKind>,
    package: Option<String>,
    #[serde(default)]
    bin: Option<String>,
    #[serde(default)]
    bin_args: Option<Vec<String>>,
    #[serde(default)]
    http: Option<HttpSettings>,

    url: Option<String>,
    auth: Option<RemoteAuth>,
    headers: Option<BTreeMap<String, String>>,
}

fn default_true() -> bool {
    true
}

impl UpdateCatalogServer {
    fn into_entry(self, id: String) -> ServerEntry {
        ServerEntry {
            id,
            enabled: self.enabled,
            server_type: self.server_type,
            env: self.env,
            mode: self.mode,
            runtime: self.runtime,
            package: self.package,
            bin: self.bin,
            bin_args: self.bin_args,
            http: self.http,
            url: self.url,
            auth: self.auth,
            headers: self.headers,
        }
    }
}

async fn create_server(
    State(state): State<AppState>,
    admin: AdminSession,
    Json(entry): Json<ServerEntry>,
) -> Result<(StatusCode, Json<AdminCatalogServer>), ApiError> {
    let _guard = state.catalog_write_lock.lock().await;
    let settings = state.settings();
    admin.require(settings.admin.manage_catalog, CATALOG_DISABLED)?;

    if state.catalog_state().catalog.get(&entry.id).is_some() {
        return Err(ApiError::Conflict(format!(
            "catalog already has a server named {}",
            entry.id
        )));
    }
    let server = entry.into_template().map_err(ApiError::BadRequest)?;
    let response = apply_upsert(&state, &admin, server, false).await?;
    Ok((StatusCode::CREATED, Json(response)))
}

async fn update_server(
    State(state): State<AppState>,
    admin: AdminSession,
    UrlPath(id): UrlPath<String>,
    Json(payload): Json<UpdateCatalogServer>,
) -> Result<Json<AdminCatalogServer>, ApiError> {
    let _guard = state.catalog_write_lock.lock().await;
    let settings = state.settings();
    admin.require(settings.admin.manage_catalog, CATALOG_DISABLED)?;

    if state.catalog_state().catalog.get(&id).is_none() {
        return Err(ApiError::NotFound);
    }
    let server = payload
        .into_entry(id)
        .into_template()
        .map_err(ApiError::BadRequest)?;
    let response = apply_upsert(&state, &admin, server, true).await?;
    Ok(Json(response))
}

async fn delete_server(
    State(state): State<AppState>,
    admin: AdminSession,
    UrlPath(id): UrlPath<String>,
) -> Result<StatusCode, ApiError> {
    let _guard = state.catalog_write_lock.lock().await;
    let settings = state.settings();
    admin.require(settings.admin.manage_catalog, CATALOG_DISABLED)?;
    require_writable(&settings.paths.catalog)?;

    let current = state.catalog_state();
    if current.catalog.get(&id).is_none() {
        return Err(ApiError::NotFound);
    }

    let remaining: Vec<ServerTemplate> = current
        .catalog
        .servers()
        .filter(|server| server.id != id)
        .cloned()
        .collect();
    let next_catalog = Catalog::from_servers(remaining)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;
    let mut next_lock = current.lock.clone();
    next_lock.remove(&id);
    let mut next_bin_scripts = current.bin_scripts.clone();
    next_bin_scripts.remove(&id);

    stop_server_instances(&state, &id).await?;

    // Write catalog.toml before catalog.lock on delete so a crash never leaves a server without its lock.
    write_catalog_files(&settings.paths.catalog, &next_catalog, &next_lock, false).await?;

    state.replace_catalog_state(CatalogState {
        catalog: next_catalog.clone(),
        bin_scripts: next_bin_scripts,
        lock: next_lock,
    });
    sync_instances(&state, &next_catalog).await?;

    let package_dir = settings.paths.packages.join(&id);
    if let Err(error) = tokio::fs::remove_dir_all(&package_dir).await
        && error.kind() != std::io::ErrorKind::NotFound
    {
        tracing::warn!(%error, server_id = %id, "could not remove deleted server files");
    }

    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "catalog_server_deleted",
        Some(json!({ "server_id": id })),
    )
    .await;
    Ok(StatusCode::NO_CONTENT)
}

async fn reinstall_server(
    State(state): State<AppState>,
    admin: AdminSession,
    UrlPath(id): UrlPath<String>,
) -> Result<Json<AdminCatalogServer>, ApiError> {
    let _guard = state.catalog_write_lock.lock().await;
    let settings = state.settings();
    admin.require(settings.admin.manage_catalog, CATALOG_DISABLED)?;
    require_writable(&settings.paths.catalog)?;

    let current = state.catalog_state();
    let server = current
        .catalog
        .get(&id)
        .cloned()
        .ok_or(ApiError::NotFound)?;
    if !server.enabled {
        return Err(ApiError::Conflict(
            "cannot reinstall a disabled server".to_owned(),
        ));
    }
    let Some(local) = server.local() else {
        return Err(ApiError::Conflict(
            "remote servers do not need installation".to_owned(),
        ));
    };

    let timeout = Duration::from_secs(settings.catalog.custom_install_timeout_secs);
    let work_dir = settings.paths.scratch.join("catalog-lock");
    let locked = run_with_timeout(
        timeout,
        &server.id,
        install::lock_entry(
            local,
            &settings.paths.packages,
            &work_dir,
            &settings.runtimes,
        ),
    )
    .await?;

    let mut next_lock = current.lock.clone();
    next_lock.insert(server.id.clone(), locked);

    stop_server_instances(&state, &server.id).await?;
    run_with_timeout(
        timeout,
        &server.id,
        install::reinstall_server(
            local,
            &next_lock,
            &settings.paths.packages,
            &settings.runtimes,
        ),
    )
    .await?;
    let resolved = install::resolve_server(local, &settings.paths.packages)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;

    let mut next_bin_scripts = current.bin_scripts.clone();
    next_bin_scripts.insert(server.id.clone(), resolved);

    write_catalog_files(&settings.paths.catalog, &current.catalog, &next_lock, true).await?;

    state.replace_catalog_state(CatalogState {
        catalog: current.catalog.clone(),
        bin_scripts: next_bin_scripts,
        lock: next_lock,
    });

    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        "catalog_server_reinstalled",
        Some(json!({ "server_id": server.id })),
    )
    .await;

    let counts = db::instances::counts_by_server(&state.pool).await?;
    let instance_count = counts.get(&server.id).copied().unwrap_or(0);
    Ok(Json(AdminCatalogServer::from_template(
        &server,
        true,
        instance_count,
    )))
}

async fn apply_upsert(
    state: &AppState,
    admin: &AdminSession,
    server: ServerTemplate,
    is_update: bool,
) -> Result<AdminCatalogServer, ApiError> {
    let settings = state.settings();
    require_writable(&settings.paths.catalog)?;
    catalog::validate_server(&server).map_err(ApiError::BadRequest)?;
    if let Some(remote) = server.remote()
        && remote.is_hub(&state.config.public_url)
    {
        return Err(ApiError::BadRequest(
            "the URL points at this hub".to_owned(),
        ));
    }

    let current = state.catalog_state();
    let previous = current.catalog.get(&server.id);

    let mut next_servers: Vec<ServerTemplate> = current
        .catalog
        .servers()
        .filter(|existing| existing.id != server.id)
        .cloned()
        .collect();
    next_servers.push(server.clone());
    let next_catalog = Catalog::from_servers(next_servers)
        .map_err(|error| ApiError::BadRequest(error.to_string()))?;

    let mut next_lock = current.lock.clone();
    let mut next_bin_scripts = current.bin_scripts.clone();

    let timeout = Duration::from_secs(settings.catalog.custom_install_timeout_secs);
    match (server.enabled, server.local()) {
        (true, Some(local)) => {
            let prev_local = previous.and_then(|prev| prev.local());
            let needs_lock_and_install = previous.is_none_or(|prev| !prev.enabled)
                || prev_local.is_none_or(|prev| {
                    prev.package != local.package || prev.runtime != local.runtime
                })
                || current.lock.get(&server.id).is_none()
                || !current.bin_scripts.contains_key(&server.id);
            let needs_resolve_only =
                !needs_lock_and_install && prev_local.is_some_and(|prev| prev.bin != local.bin);

            if needs_lock_and_install {
                let work_dir = settings.paths.scratch.join("catalog-lock");
                let locked = run_with_timeout(
                    timeout,
                    &server.id,
                    install::lock_entry(
                        local,
                        &settings.paths.packages,
                        &work_dir,
                        &settings.runtimes,
                    ),
                )
                .await?;
                next_lock.insert(server.id.clone(), locked);

                if is_update {
                    stop_server_instances(state, &server.id).await?;
                }
                run_with_timeout(
                    timeout,
                    &server.id,
                    install::reinstall_server(
                        local,
                        &next_lock,
                        &settings.paths.packages,
                        &settings.runtimes,
                    ),
                )
                .await?;
                let resolved = install::resolve_server(local, &settings.paths.packages)
                    .map_err(|error| ApiError::BadRequest(error.to_string()))?;
                next_bin_scripts.insert(server.id.clone(), resolved);
            } else if needs_resolve_only {
                let resolved = install::resolve_server(local, &settings.paths.packages)
                    .map_err(|error| ApiError::BadRequest(error.to_string()))?;
                stop_server_instances(state, &server.id).await?;
                next_bin_scripts.insert(server.id.clone(), resolved);
            } else if is_update {
                stop_server_instances(state, &server.id).await?;
            }
        }
        _ => {
            if is_update {
                stop_server_instances(state, &server.id).await?;
            }
            next_lock.remove(&server.id);
            next_bin_scripts.remove(&server.id);
        }
    }

    // Write catalog.lock before catalog.toml so a crash never leaves an unlocked enabled server.
    write_catalog_files(&settings.paths.catalog, &next_catalog, &next_lock, true).await?;

    let is_locked = next_lock.get(&server.id).is_some();
    state.replace_catalog_state(CatalogState {
        catalog: next_catalog.clone(),
        bin_scripts: next_bin_scripts,
        lock: next_lock,
    });
    sync_instances(state, &next_catalog).await?;

    let event = if is_update {
        "catalog_server_updated"
    } else {
        "catalog_server_added"
    };
    audit::record(
        &state.pool,
        Some(admin.0.user_id),
        None,
        event,
        Some(json!({ "server_id": server.id })),
    )
    .await;

    let counts = db::instances::counts_by_server(&state.pool).await?;
    let instance_count = counts.get(&server.id).copied().unwrap_or(0);
    Ok(AdminCatalogServer::from_template(
        &server,
        is_locked,
        instance_count,
    ))
}

fn require_writable(catalog_path: &Path) -> Result<(), ApiError> {
    if config::is_path_writable(catalog_path) {
        Ok(())
    } else {
        Err(ApiError::Conflict(
            "catalog file is not writable; check mount permissions".to_owned(),
        ))
    }
}

async fn stop_server_instances(state: &AppState, server_id: &str) -> Result<(), ApiError> {
    for instance_id in db::instances::ids_of_server(&state.pool, server_id).await? {
        state.supervisor.stop_instance(instance_id);
    }
    Ok(())
}

async fn sync_instances(state: &AppState, catalog: &Catalog) -> Result<(), ApiError> {
    let (enabled, disabled): (Vec<_>, Vec<_>) =
        catalog.servers().partition(|server| server.enabled);
    let ids = |servers: Vec<&ServerTemplate>| -> Vec<String> {
        servers
            .into_iter()
            .map(|server| server.id.clone())
            .collect()
    };
    db::instances::sync_with_catalog(&state.pool, &ids(enabled), &ids(disabled)).await?;
    Ok(())
}

async fn write_catalog_files(
    catalog_path: &Path,
    catalog: &Catalog,
    lock: &CatalogLock,
    lock_first: bool,
) -> Result<(), ApiError> {
    let catalog_text = catalog
        .to_toml()
        .map_err(|error| ApiError::BadRequest(format!("could not serialize catalog: {error}")))?;
    let lock_text = toml::to_string_pretty(lock)
        .map_err(|error| ApiError::BadRequest(format!("could not serialize lockfile: {error}")))?;
    let catalog_path = catalog_path.to_owned();
    let lock_path = CatalogLock::path_for(&catalog_path);

    tokio::task::spawn_blocking(move || -> std::io::Result<()> {
        if lock_first {
            config::write_atomic(&lock_path, &lock_text)?;
            config::write_atomic(&catalog_path, &catalog_text)?;
        } else {
            config::write_atomic(&catalog_path, &catalog_text)?;
            config::write_atomic(&lock_path, &lock_text)?;
        }
        Ok(())
    })
    .await?
    .map_err(|error| {
        tracing::error!(%error, "failed to write catalog files");
        ApiError::Conflict(format!("could not write catalog files: {error}"))
    })
}

async fn run_with_timeout<T>(
    limit: Duration,
    server_id: &str,
    future: impl std::future::Future<Output = Result<T, InstallError>>,
) -> Result<T, ApiError> {
    match tokio::time::timeout(limit, future).await {
        Ok(Ok(value)) => Ok(value),
        Ok(Err(error)) => Err(ApiError::BadRequest(error.to_string())),
        Err(_) => Err(ApiError::BadRequest(format!(
            "server {server_id}: installing took too long"
        ))),
    }
}
