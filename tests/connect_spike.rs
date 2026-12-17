mod common;

use common::{TestStack, fake_runner};
use connectrpc::ErrorCode;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::config::Config;
use localdiff::proto::localdiff::v1::{
    JobSpec, ListModelsRequest, Mode, ModelEvent, ModelsClient, PrepareModelRequest,
    SubmitJobRequest,
};

fn localdiff_config_with_fake_runner() -> Config {
    let mut config = Config::from_toml(include_str!("../config/localdiff.toml")).unwrap();
    for (key, model) in config.models.iter_mut() {
        model.runner = fake_runner("normal", &[]);
        model.family = format!("fake-{key}");
    }
    config
}

async fn start_stack() -> TestStack {
    TestStack::start_config(localdiff_config_with_fake_runner()).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_unary_and_streaming_work_through_actix_proxy() {
    let stack = start_stack().await;
    let http = HttpClient::plaintext();
    let client_config = ClientConfig::new(stack.uri());
    let models = ModelsClient::new(http.clone(), client_config.clone());

    let resp = models
        .list_models(ListModelsRequest::default())
        .await
        .expect("ListModels through the actix proxy");
    let owned = resp.into_owned();
    assert_eq!(owned.models.len(), 7);
    let qwen = owned
        .models
        .iter()
        .find(|model| model.key == "qwen-image-2.1-turbo")
        .expect("qwen model in ListModels");
    assert_eq!(qwen.label, "Qwen-Image 2.1 Turbo");
    assert!(qwen.modes.iter().any(|m| m.as_known() == Some(Mode::IMAGE)));
    assert!(
        qwen.default_modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::IMAGE))
    );
    assert!(
        qwen.default_modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::EDIT))
    );
    assert_eq!(qwen.max_input_images, None);
    assert_eq!(qwen.state, "not_loaded");

    let bonsai = owned
        .models
        .iter()
        .find(|model| model.key == "bonsai-image-4b")
        .expect("bonsai model in ListModels");
    assert_eq!(bonsai.modes.len(), 1);
    assert!(
        bonsai
            .modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::IMAGE))
    );
    assert!(bonsai.default_modes.is_empty());
    assert_eq!(bonsai.max_input_images, None);
    assert_eq!(bonsai.estimated_bytes, 4_000_000_000);

    let flux3 = owned
        .models
        .iter()
        .find(|model| model.key == "flux-3-image-klein")
        .expect("flux3 model in ListModels");
    assert!(
        flux3
            .modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::IMAGE))
    );
    assert!(flux3.modes.iter().any(|m| m.as_known() == Some(Mode::EDIT)));
    assert!(flux3.default_modes.is_empty());
    assert_eq!(flux3.max_input_images, Some(10));
    assert_eq!(flux3.estimated_bytes, 32_000_000_000);

    let dreamlite = owned
        .models
        .iter()
        .find(|model| model.key == "dreamlite-mobile")
        .expect("dreamlite model in ListModels");
    assert!(
        dreamlite
            .modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::IMAGE))
    );
    assert!(
        dreamlite
            .modes
            .iter()
            .any(|m| m.as_known() == Some(Mode::EDIT))
    );
    assert!(dreamlite.default_modes.is_empty());
    assert_eq!(dreamlite.max_input_images, Some(1));
    assert_eq!(dreamlite.estimated_bytes, 5_100_000_000);

    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "qwen-image-2.1-turbo".to_string(),
            ..Default::default()
        })
        .await
        .expect("PrepareModel stream through the actix proxy");
    let mut events = Vec::new();
    while let Some(message) = stream
        .message::<ModelEvent>()
        .await
        .expect("stream message")
    {
        events.push(message.to_owned_message());
    }
    assert_eq!(events.first().map(|e| e.state.as_str()), Some("loading"));
    assert_eq!(events.last().map(|e| e.state.as_str()), Some("ready"));
    assert!(
        events
            .iter()
            .any(|event| event.state == "loading" && !event.parts.is_empty()),
        "expected load progress parts in PrepareModel stream"
    );

    // Idempotent: an already-loaded model returns ready without a new loading phase.
    let mut second = models
        .prepare_model(PrepareModelRequest {
            model_key: "qwen-image-2.1-turbo".to_string(),
            ..Default::default()
        })
        .await
        .expect("second PrepareModel");
    let mut second_events = Vec::new();
    while let Some(message) = second
        .message::<ModelEvent>()
        .await
        .expect("second stream message")
    {
        second_events.push(message.to_owned_message());
    }
    assert_eq!(second_events.len(), 1);
    assert_eq!(second_events[0].state, "ready");

    let mut missing_stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "does-not-exist".to_string(),
            ..Default::default()
        })
        .await
        .expect("unknown model opens the stream before reporting the error");
    let missing_err = missing_stream
        .message::<ModelEvent>()
        .await
        .expect_err("unknown model reports NOT_FOUND on the stream");
    assert_eq!(missing_err.code, ErrorCode::NotFound);

    let jobs = stack.jobs_client();
    let err = jobs
        .submit_job(SubmitJobRequest::default())
        .await
        .expect_err("empty job spec is rejected");
    assert_eq!(err.code, ErrorCode::NotFound);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_json_unary_works_through_actix_proxy() {
    let stack = start_stack().await;

    let models = ModelsClient::new(
        HttpClient::plaintext(),
        ClientConfig::new(stack.uri()).json(),
    );
    let resp = models
        .list_models(ListModelsRequest::default())
        .await
        .expect("JSON-encoded ListModels through the actix proxy");
    let owned = resp.into_owned();
    assert_eq!(owned.models.len(), 7);
    let keys: Vec<&str> = owned
        .models
        .iter()
        .map(|model| model.key.as_str())
        .collect();
    assert_eq!(
        keys,
        vec![
            "ace-step-1.5-xl-turbo",
            "bonsai-image-4b",
            "dreamlite-mobile",
            "flux-3-image-klein",
            "kandinsky-imagesr-2.0",
            "qwen-image-2.1-turbo",
            "wan-2.1-1.3b"
        ]
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn connect_limits_allow_5_mib_and_reject_over_upload_budget() {
    let stack = start_stack().await;
    let jobs = stack.jobs_client();

    // 5 MiB is above connectrpc's default 4 MiB; it must reach the handler and fail validation
    // with NOT_FOUND for the missing model rather than RESOURCE_EXHAUSTED.
    let within_budget = SubmitJobRequest {
        spec: buffa::MessageField::some(JobSpec {
            model_key: "missing-model".to_string(),
            mode: Mode::IMAGE.into(),
            input_image: vec![7u8; 5 * 1024 * 1024],
            ..Default::default()
        }),
        ..Default::default()
    };
    let err = jobs
        .submit_job(within_budget)
        .await
        .expect_err("unknown model fails validation");
    assert_eq!(
        err.code,
        ErrorCode::NotFound,
        "5 MiB request was rejected before the handler: {err:?}"
    );

    // 16 MiB + 1 reaches the handler and is rejected by the upload limit check.
    let mut spec = JobSpec {
        model_key: "qwen-image-2.1-turbo".to_string(),
        mode: Mode::IMAGE.into(),
        prompt: "test".to_string(),
        ..Default::default()
    };
    spec.input_image = vec![5u8; 16 * 1024 * 1024 + 1];
    let err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(spec),
            ..Default::default()
        })
        .await
        .expect_err("over-16 MiB image is rejected");
    assert_eq!(
        err.code,
        ErrorCode::ResourceExhausted,
        "unexpected error: {err:?}"
    );

    // 18 MiB exceeds max_upload_mb (16) + 1 MiB overhead; the internal Connect server rejects it.
    let over_budget = SubmitJobRequest {
        spec: buffa::MessageField::some(JobSpec {
            model_key: "missing-model".to_string(),
            mode: Mode::IMAGE.into(),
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

    stack.shutdown().await;
}
