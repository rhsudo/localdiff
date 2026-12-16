use std::io::IsTerminal;
use std::sync::Arc;

use actix_web::{App, HttpServer, web};
use anyhow::{Context, Result, bail};
use localdiff::{AppState, actors, api, cli, config::Config, embed::UiSource, http::routes};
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
    let config = Arc::new(Config::from_path(&cli.config)?);

    let ui = match cli.ui_dir {
        Some(dir) => {
            if !dir.is_dir() {
                bail!("--ui-dir {} is not a directory", dir.display());
            }
            UiSource::disk(dir)
        }
        None => UiSource::embedded(),
    };

    let tree = actors::start(config.clone()).await?;
    let handles = tree.handles();
    let connect_addr = api::connect::start(config.clone(), handles.clone()).await?;
    let bind = config.server.bind.clone();
    let state =
        web::Data::new(AppState::from_shared(config, ui, connect_addr).with_actors(handles));
    tracing::info!(bind = %bind, "localdiff starting");

    let server = match HttpServer::new(move || App::new().app_data(state.clone()).configure(routes))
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
