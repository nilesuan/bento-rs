//! The bento binary.
//!
//! `bento` serves the API; `bento migrate` applies pending migrations and
//! exits. All wiring lives in the `server` library so that tests build the
//! same app; this file only reads configuration and runs the process.

use std::sync::Arc;

use anyhow::{Context, bail};
use kernel::SystemClock;
use platform::{config::Config, database, telemetry};
use server::{App, Modules, migrators};

enum Command {
    Serve,
    Migrate,
}

#[tokio::main]
async fn main() -> anyhow::Result<()> {
    let command = match std::env::args().nth(1).as_deref() {
        None | Some("serve") => Command::Serve,
        Some("migrate") => Command::Migrate,
        Some(other) => bail!("unknown command {other:?}; expected `serve` (default) or `migrate`"),
    };

    // A missing .env is fine: deployments set real environment variables.
    dotenvy::dotenv().ok();
    let config = Config::from_env().context("reading configuration")?;
    telemetry::init(&config.log).context("setting up logging")?;

    let pool = database::connect(&config.database)
        .await
        .context("connecting to Postgres")?;

    let migrate_only = matches!(command, Command::Migrate);
    if migrate_only || config.database.run_migrations {
        database::migrate(&pool, &migrators())
            .await
            .context("running migrations")?;
        tracing::info!("migrations applied");
    }
    if migrate_only {
        return Ok(());
    }

    let app = App {
        modules: Modules::postgres(pool.clone(), Arc::new(SystemClock)),
        database: Some(pool),
        request_timeout: config.http.request_timeout,
    };

    let addr = config.http.addr();
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("binding {addr}"))?;
    tracing::info!(%addr, "listening");

    axum::serve(listener, app.router())
        .with_graceful_shutdown(shutdown_signal())
        .await
        .context("serving HTTP")?;
    tracing::info!("stopped");
    Ok(())
}

/// Resolves on Ctrl-C or SIGTERM, so in-flight requests can finish.
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(error = %err, "cannot listen for Ctrl-C");
            std::future::pending::<()>().await;
        }
    };

    #[cfg(unix)]
    let terminate = async {
        use tokio::signal::unix::{SignalKind, signal};
        match signal(SignalKind::terminate()) {
            Ok(mut sigterm) => {
                sigterm.recv().await;
            }
            Err(err) => {
                tracing::error!(error = %err, "cannot listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        () = ctrl_c => {}
        () = terminate => {}
    }
    tracing::info!("shutting down");
}
