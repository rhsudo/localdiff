use std::net::SocketAddr;
use std::sync::Arc;

use anyhow::{Context, Result};
use connectrpc::{ConnectRpcService, Limits, Router, Server};

use crate::actors::ActorHandles;
use crate::api::jobs::JobsService;
use crate::api::models::ModelsService;
use crate::config::Config;

/// Connect limits derived from the configured upload budget, plus 1 MiB of protobuf/envelope overhead.
fn limits_for(config: &Config) -> Limits {
    let limit = config
        .server
        .max_upload_mb
        .saturating_mul(1024 * 1024)
        .saturating_add(1024 * 1024);
    Limits::default()
        .with_max_request_body_size(limit)
        .with_max_message_size(limit)
}

pub fn router(config: Arc<Config>, handles: ActorHandles) -> Router {
    Router::new()
        .add_service(Arc::new(ModelsService::new(
            config,
            handles.model_supervisor,
        )))
        .add_service(Arc::new(JobsService::new(handles.job_supervisor)))
}

/// Bind the internal ConnectRPC server on an ephemeral loopback port and serve it.
/// The returned address is reachable only from this machine; actix proxies `/localdiff.v1.*` to it.
pub async fn start(config: Arc<Config>, handles: ActorHandles) -> Result<SocketAddr> {
    let limits = limits_for(&config);
    let bound = Server::bind("127.0.0.1:0")
        .await
        .map_err(|err| anyhow::anyhow!("failed to bind internal connectrpc listener: {err}"))?;
    let addr = bound
        .local_addr()
        .context("reading internal connectrpc listener address")?;
    let service = ConnectRpcService::new(router(config, handles)).with_limits(limits);
    tokio::spawn(async move {
        if let Err(err) = bound.serve_with_service(service).await {
            tracing::error!(error = %err, "internal connectrpc server exited");
        }
    });
    tracing::info!(%addr, "internal connectrpc server listening");
    Ok(addr)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn limits_follow_max_upload_mb() {
        let mut config = Config::default();
        config.server.max_upload_mb = 16;
        let limits = limits_for(&config);
        assert_eq!(limits.max_request_body_size(), 17 * 1024 * 1024);
        assert_eq!(limits.max_message_size(), 17 * 1024 * 1024);

        config.server.max_upload_mb = 4;
        let limits = limits_for(&config);
        assert_eq!(limits.max_request_body_size(), 5 * 1024 * 1024);
        assert_eq!(limits.max_message_size(), 5 * 1024 * 1024);
    }
}
