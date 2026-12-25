use std::{
    collections::HashMap,
    sync::{Arc, RwLock},
    time::Duration,
};

use axum::routing::MethodRouter;
use sqlx::PgPool;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};

use crate::{
    catalog::{
        Catalog, CustomServer, LocalServer, ServerTemplate,
        install::{self, InstallError, ResolvedServer},
        lock::CatalogLock,
    },
    config::{Config, RateLimitSettings, Settings, SharedSettings},
    db::instances::Instance,
    outbound::Outbound,
    rate_limit::{LimitFn, RateLimiter, limit_by_ip},
    supervisor::Supervisor,
};

/// Enough that two instances rarely share one, which would only make them wait.
const CONNECTION_LOCKS: usize = 64;

/// Atomic snapshot of the active catalog, its lockfile, and resolved server scripts.
pub struct CatalogState {
    pub catalog: Catalog,
    pub bin_scripts: HashMap<String, ResolvedServer>,
    pub lock: CatalogLock,
}

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub settings: SharedSettings,
    pub pool: PgPool,
    catalog_state: Arc<RwLock<Arc<CatalogState>>>,
    pub supervisor: Arc<Supervisor>,
    pub rate_limiter: Arc<RateLimiter>,
    pub outbound: Arc<Outbound>,
    password_hashes: Arc<Semaphore>,
    // ponytail: one custom install at a time across all users, and a slow one holds up the
    // rest. Fine for the small hubs this is meant for; use per-instance locks if it isn't.
    custom_installs: Arc<Mutex<()>>,
    connection_locks: Arc<[Mutex<()>; CONNECTION_LOCKS]>,
    /// Serializes admin mutations to settings.toml.
    pub config_write_lock: Arc<Mutex<()>>,
    /// Serializes admin mutations to catalog.toml, catalog.lock, and package installs.
    pub catalog_write_lock: Arc<Mutex<()>>,
}

impl AppState {
    pub fn new(
        config: Arc<Config>,
        settings: SharedSettings,
        pool: PgPool,
        catalog: Catalog,
        bin_scripts: HashMap<String, ResolvedServer>,
        lock: CatalogLock,
        supervisor: Arc<Supervisor>,
    ) -> Self {
        let outbound = Outbound::new(settings.clone());
        let max_hashes = settings.get().limits.max_concurrent_password_hashes;
        let catalog_state = CatalogState {
            catalog,
            bin_scripts,
            lock,
        };
        Self {
            config,
            settings,
            pool,
            catalog_state: Arc::new(RwLock::new(Arc::new(catalog_state))),
            supervisor,
            rate_limiter: Arc::default(),
            outbound: Arc::new(outbound),
            password_hashes: Arc::new(Semaphore::new(max_hashes)),
            custom_installs: Arc::default(),
            connection_locks: Arc::new(std::array::from_fn(|_| Mutex::default())),
            config_write_lock: Arc::default(),
            catalog_write_lock: Arc::default(),
        }
    }

    /// Held while a profile's connection is refreshed.
    pub fn connection_lock(&self, profile_id: i64) -> &Mutex<()> {
        &self.connection_locks[profile_id.unsigned_abs() as usize % CONNECTION_LOCKS]
    }

    /// Returns the current live settings snapshot.
    pub fn settings(&self) -> Arc<Settings> {
        self.settings.get()
    }

    /// Returns the current live catalog, lockfile, and resolved binaries snapshot.
    pub fn catalog_state(&self) -> Arc<CatalogState> {
        self.catalog_state
            .read()
            .expect("no code panics holding the catalog lock")
            .clone()
    }

    /// Replaces the live catalog, lockfile, and resolved binaries atomically.
    pub fn replace_catalog_state(&self, next: CatalogState) {
        let mut guard = self
            .catalog_state
            .write()
            .expect("no code panics holding the catalog lock");
        *guard = Arc::new(next);
    }

    /// Whether a user with `is_admin` may create, edit, and run custom local servers.
    pub fn can_use_custom_servers(&self, is_admin: bool) -> bool {
        let settings = self.settings();
        settings.catalog.allow_custom_servers || (is_admin && settings.admin.allow_custom_servers)
    }

    /// Whether a user with `is_admin` may create and run custom remote servers.
    pub fn can_use_custom_remotes(&self, is_admin: bool) -> bool {
        let settings = self.settings();
        settings.catalog.allow_custom_remotes || (is_admin && settings.admin.allow_custom_servers)
    }

    /// Whether the hub lets a user define servers of this kind.
    pub fn allows_custom(&self, custom: &CustomServer, is_admin: bool) -> bool {
        match custom {
            CustomServer::Local(_) => self.can_use_custom_servers(is_admin),
            CustomServer::Remote(_) => self.can_use_custom_remotes(is_admin),
        }
    }

    /// What an instance runs. `None` once its catalog server is gone, or for a custom instance
    /// when its owner is not allowed to run that kind of custom server.
    pub fn template_for(
        &self,
        instance: &Instance,
        owner_is_admin: bool,
    ) -> Option<ServerTemplate> {
        match &instance.custom {
            Some(custom) if !self.allows_custom(&custom.0, owner_is_admin) => None,
            Some(custom) => custom.0.to_template(instance.id).ok(),
            None => self
                .catalog_state()
                .catalog
                .get(&instance.server_id)
                .cloned(),
        }
    }

    pub async fn install_custom(
        &self,
        server: &LocalServer,
    ) -> Result<ResolvedServer, InstallError> {
        let _guard = self.custom_installs.lock().await;
        self.install_custom_locked(server).await
    }

    /// What a custom server runs, installing it if needed: the packages volume may be new.
    pub async fn resolved_custom(
        &self,
        server: &LocalServer,
    ) -> Result<ResolvedServer, InstallError> {
        let _guard = self.custom_installs.lock().await;
        let settings = self.settings();
        match install::resolve_custom(server, &settings) {
            Ok(resolved) => Ok(resolved),
            Err(_) => self.install_custom_locked(server).await,
        }
    }

    /// The package tools are killed when the timeout drops them.
    async fn install_custom_locked(
        &self,
        server: &LocalServer,
    ) -> Result<ResolvedServer, InstallError> {
        let settings = self.settings();
        let limit = Duration::from_secs(settings.catalog.custom_install_timeout_secs);
        tokio::time::timeout(limit, install::install_custom(server, &settings))
            .await
            .unwrap_or_else(|_| {
                Err(InstallError::Failed {
                    server: server.id.clone(),
                    reason: "installing took too long".to_owned(),
                })
            })
    }

    /// Waits for a slot to hash a password in. Hold it for as long as the hashing runs.
    pub async fn password_hash_slot(&self) -> SemaphorePermit<'_> {
        self.password_hashes
            .acquire()
            .await
            .expect("this semaphore is never closed")
    }

    /// Limits a route using the live rate-limit setting returned by `limit_fn`.
    pub fn limited(
        &self,
        bucket: &'static str,
        limit_fn: fn(&RateLimitSettings) -> u32,
        route: MethodRouter<AppState>,
    ) -> MethodRouter<AppState> {
        route.layer(axum::middleware::from_fn_with_state(
            (self.clone(), bucket, limit_fn as LimitFn),
            limit_by_ip,
        ))
    }
}
