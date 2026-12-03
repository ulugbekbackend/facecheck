use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::Duration;

use anyhow::Context;
use clap::{Parser, Subcommand};
use facecheck::config::Config;
use facecheck::state::{AppState, ModelInfo, StaticEngineHealth};
use facecheck::{db, logging, routes};
use facecheck_core::{MODEL_NAME, MODEL_VERSION};

#[derive(Parser)]
#[command(name = "facecheck", version, about = "Face verification service")]
struct Cli {
    #[command(subcommand)]
    command: Option<Command>,
}

#[derive(Subcommand)]
enum Command {
    /// Run the HTTP server (default)
    Serve,
    /// Apply database migrations
    Migrate,
    /// Create an API client and print its key once
    CreateClient {
        #[arg(long)]
        name: String,
    },
    /// Probe /health/live on the local server (for container health checks)
    Healthcheck,
}

fn main() -> ExitCode {
    let cli = Cli::parse();
    let result = match cli.command.unwrap_or(Command::Serve) {
        Command::Healthcheck => healthcheck(),
        command => run(command),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err:#}");
            ExitCode::FAILURE
        }
    }
}

#[tokio::main]
async fn run(command: Command) -> anyhow::Result<()> {
    let config = Config::from_env()?;
    let _log_guard = logging::init(&config.log_level);
    let pool = db::connect(&config)
        .await
        .context("cannot connect to the database")?;

    match command {
        Command::Migrate => {
            db::migrate(&pool).await.context("migration failed")?;
            println!("migrations applied");
        }
        Command::CreateClient { name } => {
            let (client, key) = facecheck::services::client::create_client(&pool, &name).await?;
            println!("client id: {}", client.id);
            println!("api key:   {key}");
            println!("Store this key now, it cannot be shown again.");
        }
        Command::Serve => serve(config, pool).await?,
        Command::Healthcheck => unreachable!("handled before the runtime starts"),
    }
    Ok(())
}

async fn serve(config: Config, pool: sqlx::PgPool) -> anyhow::Result<()> {
    let port = config.api_port;
    let state = AppState {
        pool,
        config: Arc::new(config),
        engine: Arc::new(StaticEngineHealth(ModelInfo {
            name: MODEL_NAME.into(),
            version: MODEL_VERSION.into(),
        })),
    };
    let addr = SocketAddr::from((Ipv4Addr::UNSPECIFIED, port));
    let listener = tokio::net::TcpListener::bind(addr)
        .await
        .with_context(|| format!("cannot listen on port {port}"))?;
    tracing::info!(port, "server started");
    axum::serve(listener, routes::app(state))
        .with_graceful_shutdown(shutdown_signal())
        .await?;
    Ok(())
}

async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut s) = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            s.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! { () = ctrl_c => {}, () = terminate => {} }
}

/// Plain HTTP GET to the local server; no HTTP client library needed.
fn healthcheck() -> anyhow::Result<()> {
    let _ = dotenvy::dotenv();
    let port: u16 = std::env::var("API_PORT")
        .context("API_PORT is required")?
        .trim()
        .parse()
        .context("API_PORT is not a valid port")?;
    let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, port));
    let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(3))?;
    stream.set_read_timeout(Some(Duration::from_secs(3)))?;
    stream
        .write_all(b"GET /health/live HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n")?;
    let mut head = [0u8; 12];
    stream.read_exact(&mut head)?;
    anyhow::ensure!(&head == b"HTTP/1.1 200", "unhealthy response");
    Ok(())
}
