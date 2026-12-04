use std::path::Path;
use std::process::ExitCode;
use std::sync::Arc;

use chartmind::{AppState, config::Config, db, routes};
use tokio::net::TcpListener;
use tracing_subscriber::EnvFilter;

/// Directory served under `/static`, relative to the working directory.
const STATIC_DIR: &str = "static";

/// Returning `Result` from `main` would print errors with `Debug`
/// formatting, which is hard to read. Instead `run` does the work and
/// `main` prints any error with its human-readable `Display` text.
#[tokio::main]
async fn main() -> ExitCode {
    match run().await {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

async fn run() -> Result<(), Box<dyn std::error::Error>> {
    // Load `.env` before anything reads the environment (including
    // RUST_LOG below). A missing file is fine: in production the variables
    // may come from the service manager instead.
    let dotenv = dotenvy::dotenv();

    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();

    match dotenv {
        Ok(path) => tracing::info!(path = %path.display(), "loaded environment file"),
        Err(err) if err.not_found() => {
            tracing::info!("no .env file found; using process environment")
        }
        Err(err) => return Err(format!("failed to read .env: {err}").into()),
    }

    let config = Config::from_env()?;
    if config.openai_api_key.is_none() {
        tracing::warn!("OPENAI_API_KEY is not set; AI chart analysis will be unavailable");
    }

    let pool = db::connect(&config.database_url).await?;
    tracing::info!(env = config.app_env.as_str(), "database ready");

    let listener = TcpListener::bind((config.host.as_str(), config.port)).await?;
    tracing::info!("listening on http://{}", listener.local_addr()?);

    let state = AppState {
        db: pool.clone(),
        config: Arc::new(config),
    };
    let app = routes::router(state, Path::new(STATIC_DIR));

    // Stop accepting new connections when a shutdown signal arrives, then
    // let in-flight requests finish.
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal())
        .await?;

    pool.close().await;
    tracing::info!("shutdown complete");
    Ok(())
}

/// Resolves on Ctrl+C, or SIGTERM on Unix (what `systemctl stop` sends).
async fn shutdown_signal() {
    let ctrl_c = async {
        if let Err(err) = tokio::signal::ctrl_c().await {
            tracing::error!(%err, "failed to listen for Ctrl+C");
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
                tracing::error!(%err, "failed to listen for SIGTERM");
                std::future::pending::<()>().await;
            }
        }
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutdown signal received");
}
