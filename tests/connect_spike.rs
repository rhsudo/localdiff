use std::net::SocketAddr;
use std::sync::Arc;

use actix_web::dev::ServerHandle;
use actix_web::{App, HttpServer, web};
use connectrpc::ErrorCode;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::config::Config;
use localdiff::embed::UiSource;
use localdiff::proto::diffusers::v1::{
    JobSpec, JobsClient, ListModelsRequest, Mode, ModelEvent, ModelsClient, PrepareModelRequest,
    SubmitJobRequest,
};
use localdiff::{AppState, api, http::routes};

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
            tx.send((addr, handle)).expect("send actix server handle");
            if let Err(err) = srv.await {
                panic!("actix test server failed: {err}");
            }
        });
    });
    rx.recv().expect("receive actix server address")
}

async fn start_stack() -> (SocketAddr, ServerHandle, Arc<Config>) {
    let config = Arc::new(Config::from_toml(include_str!("../config/localdiff.toml")).unwrap());
    let connect_addr = api::connect::start(config.clone())
        .await
        .expect("start internal connectrpc server");
    let state = AppState::from_shared(config.clone(), UiSource::embedded(), connect_addr);
    let (addr, handle) = spawn_actix(state);
    (addr, handle, config)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_unary_and_streaming_work_through_actix_proxy() {
    let (addr, handle, _config) = start_stack().await;
    let uri: connectrpc::http::Uri = format!("http://{addr}").parse().unwrap();
    let http = HttpClient::plaintext();
    let client_config = ClientConfig::new(uri);
    let models = ModelsClient::new(http.clone(), client_config.clone());

    let resp = models
        .list_models(ListModelsRequest::default())
        .await
        .expect("ListModels through the actix proxy");
    let owned = resp.into_owned();
    assert_eq!(owned.models.len(), 4);
    let qwen = owned
        .models
        .iter()
        .find(|model| model.key == "qwen-image-2.1-turbo")
        .expect("qwen model in ListModels");
    assert_eq!(qwen.label, "Qwen-Image 2.1 Turbo");
    assert!(qwen.modes.iter().any(|m| m.as_known() == Some(Mode::IMAGE)));
    assert_eq!(qwen.state, "not_loaded");

    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "qwen-image-2.1-turbo".to_string(),
            ..Default::default()
        })
        .await
        .expect("PrepareModel stream through the actix proxy");
    let mut states = Vec::new();
    while let Some(message) = stream
        .message::<ModelEvent>()
        .await
        .expect("stream message")
    {
        states.push(message.to_owned_message().state);
    }
    assert_eq!(states, vec!["loading", "ready"]);

    let mut missing_stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "does-not-exist".to_string(),
            ..Default::default()
        })
        .await
        .expect("server-streaming calls open the stream before reporting the error");
    let missing_err = missing_stream
        .message::<ModelEvent>()
        .await
        .expect_err("unknown model reports NOT_FOUND on the stream");
    assert_eq!(missing_err.code, ErrorCode::NotFound);

    let jobs = JobsClient::new(http, client_config);
    let err = jobs
        .submit_job(SubmitJobRequest::default())
        .await
        .expect_err("Jobs stub returns unimplemented");
    assert_eq!(err.code, ErrorCode::Unimplemented);

    handle.stop(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_json_unary_works_through_actix_proxy() {
    let (addr, handle, _config) = start_stack().await;

    let uri: connectrpc::http::Uri = format!("http://{addr}").parse().unwrap();
    let http = HttpClient::plaintext();
    let models = ModelsClient::new(http, ClientConfig::new(uri).json());

    let resp = models
        .list_models(ListModelsRequest::default())
        .await
        .expect("JSON-encoded ListModels through the actix proxy");
    let owned = resp.into_owned();
    assert_eq!(owned.models.len(), 4);
    let keys: Vec<&str> = owned
        .models
        .iter()
        .map(|model| model.key.as_str())
        .collect();
    assert!(keys.contains(&"qwen-image-2.1-turbo"));
    assert!(keys.contains(&"wan-2.1-1.3b"));
    assert!(keys.contains(&"ace-step-1.5-xl-turbo"));
    assert!(keys.contains(&"kandinsky-imagesr-2.0"));

    handle.stop(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_limits_allow_5_mib_and_reject_over_upload_budget() {
    let (addr, handle, _config) = start_stack().await;
    let uri: connectrpc::http::Uri = format!("http://{addr}").parse().unwrap();
    let jobs = JobsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));

    // 5 MiB is above connectrpc's default 4 MiB; it must reach the handler (stub jobs => Unimplemented).
    let within_budget = SubmitJobRequest {
        spec: buffa::MessageField::some(JobSpec {
            input_image: vec![7u8; 5 * 1024 * 1024],
            ..Default::default()
        }),
        ..Default::default()
    };
    let err = jobs
        .submit_job(within_budget)
        .await
        .expect_err("Jobs stub returns an error");
    assert_eq!(
        err.code,
        ErrorCode::Unimplemented,
        "5 MiB request was rejected before the handler: {err:?}"
    );

    // 18 MiB exceeds max_upload_mb (16) + 1 MiB overhead; the internal Connect server rejects it.
    let over_budget = SubmitJobRequest {
        spec: buffa::MessageField::some(JobSpec {
            input_image: vec![7u8; 18 * 1024 * 1024],
            ..Default::default()
        }),
        ..Default::default()
    };
    let err = jobs
        .submit_job(over_budget)
        .await
        .expect_err("oversized request must fail");
    assert_eq!(
        err.code,
        ErrorCode::ResourceExhausted,
        "oversized request returned the wrong error: {err:?}"
    );

    handle.stop(true).await;
}
