#![allow(dead_code)]

use std::collections::BTreeMap;
use std::net::SocketAddr;
use std::path::Path;
use std::sync::{Arc, OnceLock};

use tokio::sync::{OwnedSemaphorePermit, Semaphore};

use actix_web::dev::ServerHandle;
use actix_web::{App, HttpServer, web};
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::actors::ActorTree;
use localdiff::config::{Config, ModelConfig, ParamSpec};
use localdiff::embed::UiSource;
use localdiff::proto::localdiff::v1::{JobsClient, ModelsClient};
use localdiff::{AppState, actors, api, http::routes};

pub const FAKE_RUNNER: &str = env!("CARGO_BIN_EXE_fake_runner");

/// Cap concurrent full-stack test servers so macOS's default 256-fd soft limit
/// is not exhausted on many-core hosts (e.g. M3 Ultra running 17 tests at once).
fn stack_semaphore() -> Arc<Semaphore> {
    static SEMAPHORE: OnceLock<Arc<Semaphore>> = OnceLock::new();
    SEMAPHORE
        .get_or_init(|| Arc::new(Semaphore::new(4)))
        .clone()
}

pub fn fake_runner(scenario: &str, extra_args: &[&str]) -> Vec<String> {
    let mut cmd = vec![
        FAKE_RUNNER.to_string(),
        "--scenario".to_string(),
        scenario.to_string(),
    ];
    cmd.extend(extra_args.iter().map(|arg| arg.to_string()));
    cmd
}

pub fn model_with(
    modes: &[&str],
    runner: Vec<String>,
    estimated_gb: f64,
    params: &[(&str, f64, f64, f64)],
) -> ModelConfig {
    let mut param_map = BTreeMap::new();
    for (name, min, max, default) in params {
        param_map.insert(
            (*name).to_string(),
            ParamSpec {
                min: *min,
                max: *max,
                default: *default,
                step: None,
            },
        );
    }
    ModelConfig {
        label: format!("Test {}", modes.join("/")),
        note: String::new(),
        modes: modes.iter().map(|s| s.to_string()).collect(),
        default_for: Vec::new(),
        max_input_images: None,
        variants: Vec::new(),
        params: param_map,
        family: "fake".to_string(),
        runner,
        checkpoint: None,
        quant: None,
        lora: None,
        estimated_gb,
    }
}

pub fn config_with(models: Vec<(&str, ModelConfig)>) -> Config {
    let mut config = Config::default();
    config.models = models
        .into_iter()
        .map(|(key, model)| (key.to_string(), model))
        .collect();
    config
}

fn spawn_actix(state: AppState) -> (SocketAddr, ServerHandle) {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let sys = actix_web::rt::System::new();
        sys.block_on(async move {
            let data = web::Data::new(state);
            let server =
                HttpServer::new(move || App::new().app_data(data.clone()).configure(routes))
                    .workers(1)
                    .bind("127.0.0.1:0")
                    .expect("bind actix test server");
            let addr = server.addrs()[0];
            let srv = server.run();
            let handle = srv.handle();
            tx.send((addr, handle)).expect("send server handle");
            if let Err(err) = srv.await {
                panic!("actix test server failed: {err}");
            }
        });
    });
    rx.recv().expect("receive server address")
}

pub struct TestStack {
    pub addr: SocketAddr,
    handle: ServerHandle,
    pub config: Arc<Config>,
    pub tree: ActorTree,
    pub tmp: tempfile::TempDir,
    _permit: OwnedSemaphorePermit,
}

impl TestStack {
    pub async fn start_config(mut config: Config) -> Self {
        let permit = stack_semaphore()
            .acquire_owned()
            .await
            .expect("test stack semaphore closed");
        let tmp = tempfile::tempdir().expect("tempdir");
        config.server.data_dir = tmp.path().to_path_buf();
        let config = Arc::new(config);
        let tree = actors::start(config.clone())
            .await
            .expect("start actor tree");
        let handles = tree.handles();
        let connect_addr = api::connect::start(config.clone(), handles.clone())
            .await
            .expect("start connectrpc server");
        let state = AppState::from_shared(config.clone(), UiSource::embedded(), connect_addr)
            .with_actors(handles);
        let (addr, handle) = spawn_actix(state);
        Self {
            addr,
            handle,
            config,
            tree,
            tmp,
            _permit: permit,
        }
    }

    pub fn uri(&self) -> connectrpc::http::Uri {
        format!("http://{}", self.addr).parse().expect("uri")
    }

    pub fn models_client(&self) -> ModelsClient<HttpClient> {
        ModelsClient::new(HttpClient::plaintext(), ClientConfig::new(self.uri()))
    }

    pub fn jobs_client(&self) -> JobsClient<HttpClient> {
        JobsClient::new(HttpClient::plaintext(), ClientConfig::new(self.uri()))
    }

    pub fn data_dir(&self) -> &Path {
        &self.config.server.data_dir
    }

    pub async fn shutdown(self) {
        self.handle.stop(true).await;
        let _ = self.tree.shutdown().await;
    }
}
