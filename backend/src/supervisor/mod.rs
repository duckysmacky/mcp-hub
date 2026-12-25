//! Owns every running child: registries, limits, eviction, the idle reaper, shutdown.

use std::{
    collections::{HashMap, VecDeque},
    net::TcpListener,
    path::Path,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use base64::{Engine, engine::general_purpose::URL_SAFE_NO_PAD};
use serde_json::Value;
use sqlx::{PgPool, postgres::PgListener};
use tokio_util::sync::CancellationToken;
use zeroize::Zeroizing;

use crate::{
    bridge::{
        http::{UpstreamParams, UpstreamProcess},
        remote::RemoteUpstream,
        stdio::{BridgeError, BridgeSession, SessionLimits, SpawnParams},
    },
    catalog::{HttpSettings, RuntimeKind, install::ResolvedServer},
    config::{RuntimeSettings, SharedSettings},
    process::{ChildSpec, EnvValue, InstanceOutput, build_child_command, create_scratch_dir},
};

/// The Postgres channel the operator CLI uses to reach the running hub, with a payload of
/// `user:<id>` or `server:<catalog id>`. A hub that's down has no children to stop.
pub const STOP_CHANNEL: &str = "mcp_hub_stop";

const LISTENER_RETRY: Duration = Duration::from_secs(5);
const REAPER_INTERVAL: Duration = Duration::from_secs(30);
const SPAWN_WINDOW: Duration = Duration::from_secs(60);
const SHUTDOWN_GRACE: Duration = Duration::from_millis(500);
const MAX_CRASH_BACKOFF_SECS: u64 = 60;
/// An upstream that lived this long wasn't crash-looping.
const STABLE_UPTIME: Duration = Duration::from_secs(60);
const MAX_PROFILE_CLIENT_SESSIONS: usize = 1024;

#[derive(Debug, thiserror::Error)]
pub enum SupervisorError {
    #[error("the hub is running its maximum number of processes")]
    TooManyProcesses,
    #[error("too many processes started recently")]
    SpawnRateLimited,
    #[error("the upstream process keeps crashing; retry in {retry_after_secs} seconds")]
    CrashBackoff { retry_after_secs: u64 },
    #[error("no free port in the configured range")]
    NoFreePort,
    #[error("could not create a scratch directory: {0}")]
    Scratch(std::io::Error),
    #[error(transparent)]
    Bridge(#[from] BridgeError),
}

/// What's needed to start a stdio session. `env` must come from `declared_process_env`.
pub struct StartRequest<'a> {
    pub user_id: i64,
    pub instance_id: i64,
    pub profile_id: i64,
    pub runtime: RuntimeKind,
    pub server: &'a ResolvedServer,
    pub args: &'a [String],
    pub env: Vec<EnvValue>,
    /// The profile's secret values, so that output can be redacted against them.
    pub secrets: Vec<Zeroizing<String>>,
}

/// What's needed to start an http upstream. `env` must come from `declared_process_env`.
pub struct StartUpstream<'a> {
    pub user_id: i64,
    pub instance_id: i64,
    pub profile_id: i64,
    pub runtime: RuntimeKind,
    pub server: &'a ResolvedServer,
    pub args: &'a [String],
    pub http: &'a HttpSettings,
    pub env: Vec<EnvValue>,
    /// The profile's secret values, so that output can be redacted against them.
    pub secrets: Vec<Zeroizing<String>>,
}

/// One profile's upstream session state inside a multi-profile client session.
#[derive(Clone, Debug, Default)]
pub enum UpstreamSessionState {
    #[default]
    Unopened,
    /// The upstream answered `initialize` without issuing a session id.
    Stateless,
    Session(String),
}

/// A client's session with a multi-profile instance. Each profile opens its own upstream
/// session lazily on first use, by replaying the stored `initialize` request.
pub struct ProfileClientSession {
    pub session_id: String,
    pub owner_user_id: i64,
    pub instance_id: i64,
    pub initialize_request: Value,
    pub protocol_version: Option<String>,
    last_activity: Mutex<Instant>,
    profiles: Mutex<HashMap<i64, Arc<tokio::sync::Mutex<UpstreamSessionState>>>>,
}

impl ProfileClientSession {
    pub fn profile_lock(&self, profile_id: i64) -> Arc<tokio::sync::Mutex<UpstreamSessionState>> {
        self.profiles
            .lock()
            .expect("no code panics holding this lock")
            .entry(profile_id)
            .or_default()
            .clone()
    }

    pub fn open_profile_ids(&self) -> Vec<i64> {
        self.profiles
            .lock()
            .expect("no code panics holding this lock")
            .keys()
            .copied()
            .collect()
    }

    pub fn touch(&self) {
        *self
            .last_activity
            .lock()
            .expect("no code panics holding this lock") = Instant::now();
    }

    pub fn last_activity(&self) -> Instant {
        *self
            .last_activity
            .lock()
            .expect("no code panics holding this lock")
    }
}

#[derive(Clone, Debug, Default)]
pub struct InstanceStatus {
    pub live_processes: usize,
    pub last_exit: Option<String>,
    pub output_tail: String,
}

#[derive(Clone, Copy)]
struct CrashRecord {
    instance_id: i64,
    consecutive: u32,
    retry_at: Instant,
}

#[derive(Default)]
struct Registry {
    sessions: HashMap<String, Arc<BridgeSession>>,
    /// Keyed by `profile_id`.
    upstreams: HashMap<i64, Arc<UpstreamProcess>>,
    /// Remote servers in use, by `profile_id`. They have no process, so no limit counts them.
    remotes: HashMap<i64, Arc<RemoteUpstream>>,
    /// Multi-profile client sessions, keyed by hub-minted session id.
    profile_sessions: HashMap<String, Arc<ProfileClientSession>>,
    recent_spawns: HashMap<i64, VecDeque<Instant>>,
    outputs: HashMap<i64, InstanceOutput>,
    /// Keyed by `profile_id`.
    crashes: HashMap<i64, CrashRecord>,
}

impl Registry {
    fn remove_dead(&mut self) {
        self.sessions.retain(|_, session| !session.is_dead());

        let crashed: Vec<Arc<UpstreamProcess>> = self
            .upstreams
            .values()
            .filter(|upstream| upstream.is_dead() && !upstream.was_stopped_by_hub())
            .cloned()
            .collect();
        for upstream in crashed {
            self.record_crash(&upstream);
        }
        self.upstreams.retain(|_, upstream| !upstream.is_dead());
    }

    fn record_crash(&mut self, upstream: &UpstreamProcess) {
        let profile_id = upstream.profile_id;
        if upstream.lived_for() >= STABLE_UPTIME {
            self.crashes.remove(&profile_id);
            return;
        }
        let consecutive = self
            .crashes
            .get(&profile_id)
            .map_or(1, |crash| crash.consecutive + 1);
        let delay = 2u64
            .saturating_pow(consecutive - 1)
            .min(MAX_CRASH_BACKOFF_SECS);
        self.crashes.insert(
            profile_id,
            CrashRecord {
                instance_id: upstream.instance_id,
                consecutive,
                retry_at: Instant::now() + Duration::from_secs(delay),
            },
        );
    }

    fn process_count(&self) -> usize {
        self.sessions.len() + self.upstreams.len()
    }

    fn user_process_count(&self, user_id: i64) -> usize {
        let sessions = self
            .sessions
            .values()
            .filter(|session| session.owner_user_id == user_id)
            .count();
        let upstreams = self
            .upstreams
            .values()
            .filter(|upstream| upstream.owner_user_id == user_id)
            .count();
        sessions + upstreams
    }

    fn instance_session_count(&self, instance_id: i64) -> usize {
        self.sessions
            .values()
            .filter(|session| session.instance_id == instance_id)
            .count()
    }

    fn profile_session_count(&self, profile_id: i64) -> usize {
        self.sessions
            .values()
            .filter(|session| session.profile_id == profile_id)
            .count()
    }

    fn instance_upstream_count(&self, instance_id: i64) -> usize {
        self.upstreams
            .values()
            .filter(|upstream| upstream.instance_id == instance_id)
            .count()
    }

    fn evict_session(&mut self, session_id: &str) {
        if let Some(session) = self.sessions.remove(session_id) {
            tracing::info!(session_id, "evicting a session at its limit");
            session.stop();
        }
    }

    fn evict_oldest_profile_session(&mut self, profile_id: i64) {
        let oldest = self
            .sessions
            .values()
            .filter(|session| session.profile_id == profile_id)
            .min_by_key(|session| session.last_activity())
            .map(|session| session.session_id.clone());
        if let Some(session_id) = oldest {
            self.evict_session(&session_id);
        }
    }

    /// Evicts the user's least recently used session or upstream process.
    fn evict_oldest_user_process(&mut self, user_id: i64) {
        let oldest_session = self
            .sessions
            .values()
            .filter(|session| session.owner_user_id == user_id)
            .min_by_key(|session| session.last_activity())
            .map(|session| (session.last_activity(), session.session_id.clone()));
        let oldest_upstream = self
            .upstreams
            .values()
            .filter(|upstream| upstream.owner_user_id == user_id)
            .min_by_key(|upstream| upstream.last_activity())
            .map(|upstream| (upstream.last_activity(), upstream.profile_id));

        match (oldest_session, oldest_upstream) {
            (Some((session_time, _)), Some((upstream_time, profile_id)))
                if upstream_time < session_time =>
            {
                self.evict_upstream(profile_id);
            }
            (Some((_, session_id)), _) => self.evict_session(&session_id),
            (None, Some((_, profile_id))) => self.evict_upstream(profile_id),
            (None, None) => {}
        }
    }

    fn evict_upstream(&mut self, profile_id: i64) {
        if let Some(upstream) = self.upstreams.remove(&profile_id) {
            tracing::info!(
                instance_id = upstream.instance_id,
                profile_id,
                "evicting an upstream process at its limit"
            );
            upstream.stop();
        }
    }

    fn output_for(&mut self, instance_id: i64, capacity: usize) -> InstanceOutput {
        self.outputs
            .entry(instance_id)
            .or_insert_with(|| InstanceOutput::new(capacity))
            .clone()
    }
}

pub struct Supervisor {
    settings: SharedSettings,
    registry: Mutex<Registry>,
    // ponytail: serializes every spawn across all users. A spawn takes milliseconds,
    // so this is fine at this scale; use per-instance locks if startups ever queue up.
    spawn_lock: tokio::sync::Mutex<()>,
    shutting_down: CancellationToken,
    upstream_client: reqwest::Client,
}

impl Supervisor {
    pub fn new(settings: SharedSettings) -> Arc<Self> {
        let upstream_client = reqwest::Client::builder()
            // A redirect must never carry injected credentials anywhere else.
            .redirect(reqwest::redirect::Policy::none())
            .no_proxy()
            .build()
            .expect("only fixed settings are used, and they are valid");
        Arc::new(Self {
            settings,
            registry: Mutex::default(),
            spawn_lock: tokio::sync::Mutex::new(()),
            shutting_down: CancellationToken::new(),
            upstream_client,
        })
    }

    fn registry(&self) -> std::sync::MutexGuard<'_, Registry> {
        self.registry
            .lock()
            .expect("no code panics holding this lock")
    }

    pub fn upstream_client(&self) -> &reqwest::Client {
        &self.upstream_client
    }

    /// Starts a child for a new stdio session, making room within the limits first.
    pub async fn start_session(
        &self,
        request: StartRequest<'_>,
    ) -> Result<Arc<BridgeSession>, SupervisorError> {
        let settings = self.settings.get();
        let limits = &settings.limits;
        let _spawn_guard = self.spawn_lock.lock().await;
        if self.shutting_down.is_cancelled() {
            return Err(SupervisorError::TooManyProcesses);
        }
        let output = self.make_room(
            request.user_id,
            request.instance_id,
            request.profile_id,
            true,
        )?;

        let session_id = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
        let scratch_dir = create_scratch_dir(&settings.paths.scratch, &session_id)
            .await
            .map_err(SupervisorError::Scratch)?;
        let command = build_child_command(&ChildSpec {
            runtime_binary: runtime_binary(&settings.runtimes, request.runtime),
            is_python: request.runtime.is_python(),
            script: &request.server.script,
            args: request.args,
            env: &request.env,
            scratch_dir: &scratch_dir,
        });

        let spawned = BridgeSession::spawn(SpawnParams {
            session_id: session_id.clone(),
            owner_user_id: request.user_id,
            instance_id: request.instance_id,
            profile_id: request.profile_id,
            command,
            scratch_dir: scratch_dir.clone(),
            limits: SessionLimits {
                max_line_bytes: limits.max_line_bytes,
                max_pending_requests: limits.max_pending_requests_per_session,
                initialize_timeout: Duration::from_secs(limits.initialize_timeout_secs),
                request_timeout: Duration::from_secs(limits.request_timeout_secs),
            },
            output,
            secrets: request.secrets,
        });
        let session = match spawned {
            Ok(session) => session,
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&scratch_dir).await;
                return Err(error.into());
            }
        };

        self.registry().sessions.insert(session_id, session.clone());
        Ok(session)
    }

    /// Returns the profile's running upstream, starting it if there is none. It may
    /// still be starting: wait on `UpstreamProcess::wait_ready`, outside any lock.
    pub async fn ensure_upstream(
        &self,
        request: StartUpstream<'_>,
    ) -> Result<Arc<UpstreamProcess>, SupervisorError> {
        let settings = self.settings.get();
        let limits = &settings.limits;
        let _spawn_guard = self.spawn_lock.lock().await;
        if self.shutting_down.is_cancelled() {
            return Err(SupervisorError::TooManyProcesses);
        }
        if let Some(upstream) = self.upstream(request.profile_id) {
            return Ok(upstream);
        }
        self.check_crash_backoff(request.profile_id)?;
        let port = self.allocate_port()?;
        let output = self.make_room(
            request.user_id,
            request.instance_id,
            request.profile_id,
            false,
        )?;

        let mut env = request.env;
        env.push((
            request.http.port_env.clone(),
            Zeroizing::new(port.to_string()),
        ));
        let directory_name = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
        let scratch_dir = create_scratch_dir(&settings.paths.scratch, &directory_name)
            .await
            .map_err(SupervisorError::Scratch)?;
        let command = build_child_command(&ChildSpec {
            runtime_binary: runtime_binary(&settings.runtimes, request.runtime),
            is_python: request.runtime.is_python(),
            script: &request.server.script,
            args: request.args,
            env: &env,
            scratch_dir: &scratch_dir,
        });

        let spawned = UpstreamProcess::spawn(UpstreamParams {
            owner_user_id: request.user_id,
            instance_id: request.instance_id,
            profile_id: request.profile_id,
            port,
            path: request.http.path.clone(),
            command,
            scratch_dir: scratch_dir.clone(),
            output,
            secrets: request.secrets,
            start_timeout: Duration::from_secs(limits.upstream_start_timeout_secs),
        });
        let upstream = match spawned {
            Ok(upstream) => upstream,
            Err(error) => {
                let _ = tokio::fs::remove_dir_all(&scratch_dir).await;
                return Err(SupervisorError::Bridge(BridgeError::Spawn(error)));
            }
        };

        self.registry()
            .upstreams
            .insert(request.profile_id, upstream.clone());
        Ok(upstream)
    }

    /// The profile's live upstream process, if it has one.
    pub fn upstream(&self, profile_id: i64) -> Option<Arc<UpstreamProcess>> {
        let mut registry = self.registry();
        registry.remove_dead();
        registry.upstreams.get(&profile_id).cloned()
    }

    /// What's kept about a profile's remote server, starting afresh after a stop.
    pub fn remote(&self, user_id: i64, instance_id: i64, profile_id: i64) -> Arc<RemoteUpstream> {
        self.registry()
            .remotes
            .entry(profile_id)
            .or_insert_with(|| {
                Arc::new(RemoteUpstream {
                    owner_user_id: user_id,
                    instance_id,
                    stopped: self.shutting_down.child_token(),
                    ..RemoteUpstream::default()
                })
            })
            .clone()
    }

    fn check_crash_backoff(&self, profile_id: i64) -> Result<(), SupervisorError> {
        let registry = self.registry();
        let Some(crash) = registry.crashes.get(&profile_id) else {
            return Ok(());
        };
        let remaining = crash.retry_at.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        Err(SupervisorError::CrashBackoff {
            retry_after_secs: remaining.as_secs() + 1,
        })
    }

    /// Finds a port that no upstream holds and that nothing else is listening on.
    fn allocate_port(&self) -> Result<u16, SupervisorError> {
        let [first, last] = self.settings.get().http_mode.port_range;
        let registry = self.registry();
        (first..=last)
            .find(|&port| {
                !registry
                    .upstreams
                    .values()
                    .any(|upstream| upstream.port == port)
                    && TcpListener::bind(("127.0.0.1", port)).is_ok()
            })
            .ok_or(SupervisorError::NoFreePort)
    }

    /// Applies the limits for one more process, and returns the instance's output buffer.
    fn make_room(
        &self,
        user_id: i64,
        instance_id: i64,
        profile_id: i64,
        is_session: bool,
    ) -> Result<InstanceOutput, SupervisorError> {
        let settings = self.settings.get();
        let limits = &settings.limits;
        let mut registry = self.registry();
        registry.remove_dead();

        let spawns = registry.recent_spawns.entry(user_id).or_default();
        while spawns
            .front()
            .is_some_and(|spawned| spawned.elapsed() >= SPAWN_WINDOW)
        {
            spawns.pop_front();
        }
        if spawns.len() >= limits.max_spawns_per_user_per_minute {
            return Err(SupervisorError::SpawnRateLimited);
        }
        spawns.push_back(Instant::now());

        if is_session {
            while registry.profile_session_count(profile_id) >= limits.max_sessions_per_instance {
                registry.evict_oldest_profile_session(profile_id);
            }
        }
        while registry.user_process_count(user_id) >= limits.max_processes_per_user {
            registry.evict_oldest_user_process(user_id);
        }
        if registry.process_count() >= limits.max_processes_total {
            return Err(SupervisorError::TooManyProcesses);
        }
        Ok(registry.output_for(instance_id, limits.output_tail_bytes))
    }

    /// Finds a live session. All parts must match: a session id alone grants nothing.
    pub fn session(
        &self,
        session_id: &str,
        user_id: i64,
        instance_id: i64,
        profile_id: i64,
    ) -> Option<Arc<BridgeSession>> {
        let mut registry = self.registry();
        let session = registry.sessions.get(session_id)?;
        if session.is_dead() {
            registry.sessions.remove(session_id);
            return None;
        }
        (session.owner_user_id == user_id
            && session.instance_id == instance_id
            && session.profile_id == profile_id)
            .then(|| session.clone())
    }

    /// Ends one session. Returns false unless it belongs to this user, instance and profile.
    pub fn end_session(
        &self,
        session_id: &str,
        user_id: i64,
        instance_id: i64,
        profile_id: i64,
    ) -> bool {
        let Some(session) = self.session(session_id, user_id, instance_id, profile_id) else {
            return false;
        };
        self.registry().sessions.remove(session_id);
        session.stop();
        true
    }

    /// Records a new multi-profile client session and returns it with its minted hub session id.
    pub fn create_profile_session(
        &self,
        user_id: i64,
        instance_id: i64,
        initialize_request: Value,
        protocol_version: Option<String>,
        first_profile_id: i64,
        first_state: UpstreamSessionState,
    ) -> Arc<ProfileClientSession> {
        let session_id = URL_SAFE_NO_PAD.encode(rand::random::<[u8; 16]>());
        let mut profiles = HashMap::new();
        profiles.insert(
            first_profile_id,
            Arc::new(tokio::sync::Mutex::new(first_state)),
        );
        let session = Arc::new(ProfileClientSession {
            session_id: session_id.clone(),
            owner_user_id: user_id,
            instance_id,
            initialize_request,
            protocol_version,
            last_activity: Mutex::new(Instant::now()),
            profiles: Mutex::new(profiles),
        });
        let mut registry = self.registry();
        let count = registry
            .profile_sessions
            .values()
            .filter(|existing| existing.instance_id == instance_id)
            .count();
        if count >= MAX_PROFILE_CLIENT_SESSIONS
            && let Some(oldest) = registry
                .profile_sessions
                .values()
                .filter(|existing| existing.instance_id == instance_id)
                .min_by_key(|existing| existing.last_activity())
                .map(|existing| existing.session_id.clone())
        {
            registry.profile_sessions.remove(&oldest);
        }
        registry
            .profile_sessions
            .insert(session_id, session.clone());
        session
    }

    /// Finds a multi-profile client session owned by `user_id` for `instance_id`.
    pub fn profile_session(
        &self,
        session_id: &str,
        user_id: i64,
        instance_id: i64,
    ) -> Option<Arc<ProfileClientSession>> {
        let registry = self.registry();
        let session = registry.profile_sessions.get(session_id)?;
        if session.owner_user_id != user_id || session.instance_id != instance_id {
            return None;
        }
        session.touch();
        Some(session.clone())
    }

    /// Removes a multi-profile client session if it belongs to `user_id` and `instance_id`.
    pub fn end_profile_session(
        &self,
        session_id: &str,
        user_id: i64,
        instance_id: i64,
    ) -> Option<Arc<ProfileClientSession>> {
        let mut registry = self.registry();
        let matches = registry
            .profile_sessions
            .get(session_id)
            .is_some_and(|session| {
                session.owner_user_id == user_id && session.instance_id == instance_id
            });
        matches
            .then(|| registry.profile_sessions.remove(session_id))
            .flatten()
    }

    /// Kills every process of an instance and ends its open streams and client sessions.
    /// Clients get 404 and re-initialize.
    pub fn stop_instance(&self, instance_id: i64) {
        let mut registry = self.registry();
        registry.sessions.retain(|_, session| {
            if session.instance_id == instance_id {
                session.stop();
            }
            session.instance_id != instance_id
        });
        registry.upstreams.retain(|_, upstream| {
            if upstream.instance_id == instance_id {
                upstream.stop();
            }
            upstream.instance_id != instance_id
        });
        registry.remotes.retain(|_, remote| {
            if remote.instance_id == instance_id {
                remote.stopped.cancel();
            }
            remote.instance_id != instance_id
        });
        registry
            .profile_sessions
            .retain(|_, session| session.instance_id != instance_id);
        // The operator or user acted, so the next start gets a clean slate.
        registry
            .crashes
            .retain(|_, crash| crash.instance_id != instance_id);
    }

    /// Kills every process of a user.
    pub fn stop_user(&self, user_id: i64) {
        let instance_ids: Vec<i64> = {
            let registry = self.registry();
            let sessions = registry
                .sessions
                .values()
                .filter(|session| session.owner_user_id == user_id)
                .map(|session| session.instance_id);
            let upstreams = registry
                .upstreams
                .values()
                .filter(|upstream| upstream.owner_user_id == user_id)
                .map(|upstream| upstream.instance_id);
            let remotes = registry
                .remotes
                .values()
                .filter(|remote| remote.owner_user_id == user_id)
                .map(|remote| remote.instance_id);
            let profile_sessions = registry
                .profile_sessions
                .values()
                .filter(|session| session.owner_user_id == user_id)
                .map(|session| session.instance_id);
            sessions
                .chain(upstreams)
                .chain(remotes)
                .chain(profile_sessions)
                .collect()
        };
        for instance_id in instance_ids {
            self.stop_instance(instance_id);
        }
    }

    /// Runs what the operator CLI asks for until shutdown. `PgListener` reconnects itself
    /// on its next `recv` after a lost connection.
    pub fn spawn_stop_listener(self: &Arc<Self>, pool: PgPool) {
        let supervisor = self.clone();
        tokio::spawn(async move {
            while !supervisor.shutting_down.is_cancelled() {
                let mut listener = match PgListener::connect_with(&pool).await {
                    Ok(listener) => listener,
                    Err(error) => {
                        tracing::error!(%error, "could not connect the stop listener");
                        tokio::select! {
                            () = supervisor.shutting_down.cancelled() => return,
                            () = tokio::time::sleep(LISTENER_RETRY) => continue,
                        }
                    }
                };
                if let Err(error) = listener.listen(STOP_CHANNEL).await {
                    tracing::error!(%error, "could not listen for stop requests");
                    tokio::select! {
                        () = supervisor.shutting_down.cancelled() => return,
                        () = tokio::time::sleep(LISTENER_RETRY) => continue,
                    }
                }
                loop {
                    let notification = tokio::select! {
                        () = supervisor.shutting_down.cancelled() => return,
                        notification = listener.recv() => notification,
                    };
                    match notification {
                        Ok(notification) => {
                            supervisor.handle_stop(&pool, notification.payload()).await
                        }
                        Err(error) => {
                            tracing::warn!(%error, "the stop listener lost its connection");
                            break;
                        }
                    }
                }
            }
        });
    }

    async fn handle_stop(&self, pool: &PgPool, payload: &str) {
        match payload.split_once(':') {
            Some(("user", user_id)) => {
                if let Ok(user_id) = user_id.parse() {
                    tracing::info!(user_id, "the operator stopped a user's processes");
                    self.stop_user(user_id);
                }
            }
            Some(("server", server_id)) => {
                tracing::info!(server_id, "the operator stopped a server's processes");
                match crate::db::instances::ids_of_server(pool, server_id).await {
                    Ok(ids) => ids.into_iter().for_each(|id| self.stop_instance(id)),
                    Err(error) => tracing::error!(%error, "could not look up a server's instances"),
                }
            }
            _ => tracing::warn!("ignoring an unknown stop request"),
        }
    }

    /// Kills an instance's processes and drops what's kept about it, once it's deleted.
    pub fn forget_instance(&self, instance_id: i64) {
        self.stop_instance(instance_id);
        self.registry().outputs.remove(&instance_id);
    }

    pub fn instance_status(&self, instance_id: i64) -> InstanceStatus {
        let mut registry = self.registry();
        registry.remove_dead();
        let live_processes = registry.instance_session_count(instance_id)
            + registry.instance_upstream_count(instance_id);
        let output = registry.outputs.get(&instance_id);
        InstanceStatus {
            live_processes,
            last_exit: output.and_then(InstanceOutput::last_exit),
            output_tail: output.map_or_else(String::new, |output| output.tail.contents()),
        }
    }

    /// Stops processes idle past the limit. Never one with a request still running.
    pub fn reap_idle(&self) {
        let idle_timeout = Duration::from_secs(self.settings.get().limits.idle_timeout_secs);
        let mut registry = self.registry();
        registry.remove_dead();
        registry.sessions.retain(|_, session| {
            let idle = session.last_activity().elapsed() >= idle_timeout
                && !session.has_requests_in_flight();
            if idle {
                tracing::info!(session_id = %session.session_id, "reaping an idle session");
                session.stop();
            }
            !idle
        });
        registry.upstreams.retain(|_, upstream| {
            let idle = upstream.last_activity().elapsed() >= idle_timeout
                && !upstream.has_requests_in_flight();
            if idle {
                tracing::info!(
                    instance_id = upstream.instance_id,
                    profile_id = upstream.profile_id,
                    "reaping an idle upstream"
                );
                upstream.stop();
            }
            !idle
        });
        registry
            .profile_sessions
            .retain(|_, session| session.last_activity().elapsed() < idle_timeout);
    }

    /// Runs the reaper until shutdown.
    pub fn spawn_reaper(self: &Arc<Self>) {
        let supervisor = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(REAPER_INTERVAL);
            loop {
                tokio::select! {
                    () = supervisor.shutting_down.cancelled() => return,
                    _ = interval.tick() => supervisor.reap_idle(),
                }
            }
        });
    }

    /// Kills everything and refuses new processes. Ends open SSE streams too.
    pub async fn shutdown(&self) {
        // Waiting for the lock means no spawn is halfway through and missed below.
        let _spawn_guard = self.spawn_lock.lock().await;
        self.shutting_down.cancel();
        {
            let mut registry = self.registry();
            for (_, session) in registry.sessions.drain() {
                session.stop();
            }
            for (_, upstream) in registry.upstreams.drain() {
                upstream.stop();
            }
            registry.profile_sessions.clear();
        }
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    }
}

/// `None` when the file runs itself: a Python entry point through its shebang, or a binary.
fn runtime_binary(runtimes: &RuntimeSettings, runtime: RuntimeKind) -> Option<&Path> {
    match runtime {
        RuntimeKind::Bun => Some(&runtimes.bun),
        RuntimeKind::Node => Some(&runtimes.node),
        RuntimeKind::Uv | RuntimeKind::Binary => None,
    }
}
