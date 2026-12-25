use std::{net::SocketAddr, sync::Arc, time::Duration};

use anyhow::Context;
use clap::Parser;
use mcp_hub::{
    app_state::AppState,
    build_router,
    catalog::{
        Catalog, ServerTemplate,
        install::{effective_lock, install_all},
    },
    cleanup,
    cli::{self, Cli, Command},
    config::{Config, Settings, SharedSettings, SignupMode},
    db,
    supervisor::Supervisor,
};
use tokio::signal::unix::{SignalKind, signal};
use tokio_util::sync::CancellationToken;
use tracing_subscriber::{EnvFilter, fmt::writer::BoxMakeWriter};

const DEFAULT_SETTINGS_PATH: &str = "/etc/mcp-hub/settings.toml";
const SHUTDOWN_DRAIN_TIMEOUT: Duration = Duration::from_secs(10);

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let Cli { settings, command } = Cli::parse();
    // In production the variables come from the container's environment.
    let _ = dotenvy::dotenv();
    init_tracing(matches!(command, Command::Run));

    let (settings, settings_path) = match settings {
        Some(path) => (Settings::load(&path, true)?, path),
        None => {
            let path = std::path::PathBuf::from(DEFAULT_SETTINGS_PATH);
            (Settings::load(&path, false)?, path)
        }
    };
    let config = Arc::new(Config::from_env(settings, settings_path)?);
    match command {
        Command::Run => serve(config).await,
        command => cli::run(command, &config).await,
    }
}

async fn serve(config: Arc<Config>) -> anyhow::Result<()> {
    if config.settings.server.signup == SignupMode::Enabled {
        // Same-UID stdio children can read each other's env (SECURITY.md T3).
        tracing::warn!("anyone who can reach this hub can sign up and run catalog servers");
    }
    let pool = db::connect(config.database.clone()).await?;
    db::migrate(&pool).await?;

    let catalog_settings = &config.settings.catalog;
    if catalog_settings.allow_custom_servers {
        // Their code can read this process's environment and memory (SECURITY.md T11).
        tracing::warn!(
            "catalog.allow_custom_servers is on: every account can run any code as this hub's \
             user, with access to the database credentials and every user's stored values"
        );
        if config.settings.server.signup != SignupMode::Disabled {
            tracing::warn!(
                "custom servers with sign-up open: anyone who signs up gets all of that access"
            );
        }
    }
    let catalog_path = &config.settings.paths.catalog;
    // Without a file the hub still starts, offering nothing but what custom servers allow.
    let has_catalog_file = catalog_path.exists();
    let catalog = if has_catalog_file {
        Catalog::load(catalog_path)?
    } else {
        tracing::warn!(path = %catalog_path.display(), "no catalog file: no servers are offered");
        Catalog::parse("")?
    };
    catalog.check_remotes(&config.public_url)?;
    if !config.settings.catalog.require_lock {
        tracing::warn!(
            "catalog.require_lock is off: servers without a lock entry get whatever their \
             dependencies resolve to at startup"
        );
    }
    let lock = effective_lock(&catalog, &config.settings).await?;
    let bin_scripts = install_all(
        &catalog,
        &lock,
        &config.settings.paths.packages,
        &config.settings.runtimes,
    )
    .await?;

    let (enabled, disabled): (Vec<_>, Vec<_>) =
        catalog.servers().partition(|server| server.enabled);
    let ids = |servers: Vec<&ServerTemplate>| -> Vec<String> {
        servers
            .into_iter()
            .map(|server| server.id.clone())
            .collect()
    };
    // A missing file may be a mistake, like a wrong mount, so instances keep their state.
    if has_catalog_file {
        db::instances::sync_with_catalog(&pool, &ids(enabled), &ids(disabled)).await?;
    }
    db::instances::sync_custom_servers(
        &pool,
        catalog_settings.allow_custom_servers,
        catalog_settings.allow_custom_remotes,
        config.settings.admin.allow_custom_servers,
    )
    .await?;

    let listener = tokio::net::TcpListener::bind(config.bind_addr)
        .await
        .with_context(|| format!("binding {}", config.bind_addr))?;
    tracing::info!(address = %config.bind_addr, public_url = config.public_url.as_str(), "listening");

    let shared_settings = SharedSettings::new(config.settings.clone());
    let supervisor = Supervisor::new(shared_settings.clone());
    supervisor.spawn_reaper();
    supervisor.spawn_stop_listener(pool.clone());
    let cleanup_shutdown = CancellationToken::new();
    cleanup::spawn(
        pool.clone(),
        shared_settings.clone(),
        cleanup_shutdown.clone(),
    );
    let state = AppState::new(
        config,
        shared_settings,
        pool.clone(),
        catalog,
        bin_scripts,
        lock,
        supervisor.clone(),
    );
    let (drain_started, drain_signal) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(
        listener,
        build_router(state).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async move {
        shutdown_signal().await;
        // Killing the children first also ends open SSE streams, so connections can drain.
        supervisor.shutdown().await;
        let _ = drain_started.send(());
    });

    tokio::select! {
        result = server.into_future() => result.context("serving HTTP")?,
        () = async {
            let _ = drain_signal.await;
            tokio::time::sleep(SHUTDOWN_DRAIN_TIMEOUT).await;
        } => tracing::warn!("connections still open after the drain timeout"),
    }

    cleanup_shutdown.cancel();
    pool.close().await;
    Ok(())
}

/// Operator commands log to stderr, so that their stdout is only their result.
fn init_tracing(to_stdout: bool) {
    let filter = EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info"));
    let writer = if to_stdout {
        BoxMakeWriter::new(std::io::stdout)
    } else {
        BoxMakeWriter::new(std::io::stderr)
    };
    let subscriber = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(writer);
    if cfg!(debug_assertions) {
        subscriber.pretty().init();
    } else {
        subscriber.json().init();
    }
}

async fn shutdown_signal() {
    let Ok(mut terminate) = signal(SignalKind::terminate()) else {
        tracing::error!("could not install the SIGTERM handler");
        let _ = tokio::signal::ctrl_c().await;
        return;
    };
    tokio::select! {
        _ = terminate.recv() => {}
        _ = tokio::signal::ctrl_c() => {}
    }
}
