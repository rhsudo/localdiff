use std::io::IsTerminal;
use std::sync::Arc;

use actix_web::{App, HttpServer, web};
use anyhow::{Context, Result, bail};
use localdiff::config::Config;
use localdiff::daemon::{self, PidFile};
use localdiff::{AppState, actors, api, cli, embed::UiSource, http::routes};
use tracing_subscriber::EnvFilter;

#[actix_web::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("localdiff=info")),
        )
        .init();

    let cli = cli::parse_args(std::env::args_os().skip(1)).map_err(|msg| anyhow::anyhow!(msg))?;
    match cli.command.clone() {
        cli::Command::Help => {
            println!("{}", cli::USAGE);
        }
        cli::Command::Serve => {
            run_server(cli, daemon::daemon_child_requested()).await?;
        }
        cli::Command::Start => {
            daemon::start_daemon(&cli)?;
        }
        cli::Command::Stop => {
            daemon::stop_daemon(&cli)?;
        }
        cli::Command::Restart => {
            daemon::stop_daemon(&cli)?;
            daemon::start_daemon(&cli)?;
        }
        cli::Command::Status => {
            let code = daemon::status_daemon(&cli)?;
            if code != 0 {
                std::process::exit(code);
            }
        }
        cli::Command::Logs { lines, follow } => {
            daemon::logs_daemon(&cli, lines, follow)?;
        }
    }
    Ok(())
}

async fn run_server(cli: cli::Cli, daemon_child: bool) -> Result<()> {
    let config = Arc::new(Config::from_path(&cli.config)?);
    config.validate_models()?;
    config.validate_bind_auth()?;

    let ui = match cli.ui_dir {
        Some(dir) => {
            if !dir.is_dir() {
                bail!("--ui-dir {} is not a directory", dir.display());
            }
            UiSource::disk(dir)
        }
        None => UiSource::embedded(),
    };

    // Daemon children hold the PID lock for their whole lifetime.
    let _pid_guard = if daemon_child {
        Some(PidFile::acquire(&daemon::pid_path(&config))?)
    } else {
        None
    };

    let tree = actors::start(config.clone()).await?;
    let handles = tree.handles();
    let connect_addr = api::connect::start(config.clone(), handles.clone()).await?;
    let bind = config.server.bind.clone();
    let auth_enabled = localdiff::api::auth::auth_enabled(&config);
    let state =
        web::Data::new(AppState::from_shared(config, ui, connect_addr).with_actors(handles));
    tracing::info!(bind = %bind, auth_enabled, "localdiff starting");

    // Keep graceful HTTP shutdown well inside the daemon stop timeout; long-lived
    // streaming RPCs (PrepareModel/WatchJob) are closed after this grace period.
    const HTTP_SHUTDOWN_TIMEOUT_SECS: u64 = 5;
    let server = match HttpServer::new(move || App::new().app_data(state.clone()).configure(routes))
        .shutdown_timeout(HTTP_SHUTDOWN_TIMEOUT_SECS)
        .bind(&bind)
    {
        Ok(server) => server,
        Err(err) => {
            let _ = tree.shutdown().await;
            return Err(err).with_context(|| format!("failed to bind {bind}"));
        }
    };
    let server_result = server.run().await;
    tree.shutdown().await?;
    server_result.context("server error")?;
    Ok(())
}
