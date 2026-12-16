use actix_web::{App, HttpServer, web};
use anyhow::{Context, Result, bail};
use localdiff::{AppState, cli, config::Config, embed::UiSource, routes};
use tracing_subscriber::EnvFilter;

#[actix_web::main]
async fn main() -> Result<()> {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("localdiff=info")),
        )
        .init();

    let cli = cli::parse_args(std::env::args_os().skip(1)).map_err(|msg| anyhow::anyhow!(msg))?;
    let config = Config::from_path(&cli.config)?;

    let ui = match cli.ui_dir {
        Some(dir) => {
            if !dir.is_dir() {
                bail!("--ui-dir {} is not a directory", dir.display());
            }
            UiSource::disk(dir)
        }
        None => UiSource::embedded(),
    };

    let bind = config.server.bind.clone();
    let state = web::Data::new(AppState::new(config, ui));
    tracing::info!(bind = %bind, "localdiff starting");

    HttpServer::new(move || App::new().app_data(state.clone()).configure(routes))
        .bind(&bind)
        .with_context(|| format!("failed to bind {bind}"))?
        .run()
        .await
        .context("server error")?;
    Ok(())
}
