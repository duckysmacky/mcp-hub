use std::{borrow::Cow, collections::HashMap, sync::Arc, time::Duration};

use axum::routing::MethodRouter;
use sqlx::PgPool;
use tokio::sync::{Mutex, Semaphore, SemaphorePermit};

use crate::{
    catalog::{
        Catalog, CustomServer, LocalServer, ServerTemplate,
        install::{self, InstallError, ResolvedServer},
    },
    config::Config,
    db::instances::Instance,
    outbound::Outbound,
    rate_limit::{RateLimiter, limit_by_ip},
    supervisor::Supervisor,
};

/// Enough that two instances rarely share one, which would only make them wait.
const CONNECTION_LOCKS: usize = 64;

#[derive(Clone)]
pub struct AppState {
    pub config: Arc<Config>,
    pub pool: PgPool,
    pub catalog: Arc<Catalog>,
    /// Catalog server id to what its processes run.
    pub bin_scripts: Arc<HashMap<String, ResolvedServer>>,
    pub supervisor: Arc<Supervisor>,
    pub rate_limiter: Arc<RateLimiter>,
    pub outbound: Arc<Outbound>,
    password_hashes: Arc<Semaphore>,
    // ponytail: one custom install at a time across all users, and a slow one holds up the
    // rest. Fine for the small hubs this is meant for; use per-instance locks if it isn't.
    custom_installs: Arc<Mutex<()>>,
    connection_locks: Arc<[Mutex<()>; CONNECTION_LOCKS]>,
}

impl AppState {
    pub fn new(
        config: Arc<Config>,
        pool: PgPool,
        catalog: Catalog,
        bin_scripts: HashMap<String, ResolvedServer>,
        supervisor: Arc<Supervisor>,
    ) -> Self {
        let outbound = Outbound::new(&config.settings.network);
        let max_hashes = config.settings.limits.max_concurrent_password_hashes;
        Self {
            config,
            pool,
            catalog: Arc::new(catalog),
            bin_scripts: Arc::new(bin_scripts),
            supervisor,
            rate_limiter: Arc::default(),
            outbound: Arc::new(outbound),
            password_hashes: Arc::new(Semaphore::new(max_hashes)),
            custom_installs: Arc::default(),
            connection_locks: Arc::new(std::array::from_fn(|_| Mutex::default())),
        }
    }

    /// Held while an instance's connection is refreshed.
    pub fn connection_lock(&self, instance_id: i64) -> &Mutex<()> {
        &self.connection_locks[instance_id.unsigned_abs() as usize % CONNECTION_LOCKS]
    }

    /// Whether the operator lets users define servers of this kind.
    pub fn allows_custom(&self, custom: &CustomServer) -> bool {
        let settings = &self.config.settings.catalog;
        match custom {
            CustomServer::Local(_) => settings.allow_custom_servers,
            CustomServer::Remote(_) => settings.allow_custom_remotes,
        }
    }

    /// What an instance runs. `None` once its catalog server is gone, or for a custom instance
    /// while the operator has its kind of custom server turned off.
    pub fn template_for(&self, instance: &Instance) -> Option<Cow<'_, ServerTemplate>> {
        match &instance.custom {
            Some(custom) if !self.allows_custom(&custom.0) => None,
            Some(custom) => custom.0.to_template(instance.id).ok().map(Cow::Owned),
            None => self.catalog.get(&instance.server_id).map(Cow::Borrowed),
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
        match install::resolve_custom(server, &self.config.settings) {
            Ok(resolved) => Ok(resolved),
            Err(_) => self.install_custom_locked(server).await,
        }
    }

    /// The package tools are killed when the timeout drops them.
    async fn install_custom_locked(
        &self,
        server: &LocalServer,
    ) -> Result<ResolvedServer, InstallError> {
        let settings = &self.config.settings;
        let limit = Duration::from_secs(settings.catalog.custom_install_timeout_secs);
        tokio::time::timeout(limit, install::install_custom(server, settings))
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

    /// Limits a route to `limit` requests per client address per minute.
    pub fn limited(
        &self,
        bucket: &'static str,
        limit: u32,
        route: MethodRouter<AppState>,
    ) -> MethodRouter<AppState> {
        route.layer(axum::middleware::from_fn_with_state(
            (self.clone(), bucket, limit),
            limit_by_ip,
        ))
    }
}
