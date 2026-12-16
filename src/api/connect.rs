use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use connectrpc::{Router, Server};

use crate::api::jobs::JobsService;
use crate::api::models::ModelsService;
use crate::config::Config;

pub fn router(config: Arc<Config>) -> Router {
    Router::new()
        .add_service(Arc::new(ModelsService::new(config.clone())))
        .add_service(Arc::new(JobsService::new()))
}

/// Bind the internal ConnectRPC server on an ephemeral loopback port and serve it.
/// The returned address is reachable only from this machine; actix proxies `/diffusers.v1/*` to it.
pub async fn start(config: Arc<Config>) -> Result<SocketAddr> {
    let bound = Server::bind("127.0.0.1:0")
        .await
        .map_err(|err| anyhow::anyhow!("failed to bind internal connectrpc listener: {err}"))?;
    let addr = bound
        .local_addr()
        .context("reading internal connectrpc listener address")?;
    let router = router(config);
    tokio::spawn(async move {
        if let Err(err) = bound.serve(router).await {
            tracing::error!(error = %err, "internal connectrpc server exited");
        }
    });
    tracing::info!(%addr, "internal connectrpc server listening");
    Ok(addr)
}
