mod common;

use std::net::SocketAddr;
use std::time::Duration;

use common::{FAKE_RUNNER, TestStack, config_with, fake_runner, model_with};
use connectrpc::ErrorCode;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::config::{Config, ModelConfig};
use localdiff::proto::localdiff::v1::job_event::Kind;
use localdiff::proto::localdiff::v1::{
    CancelJobRequest, DeleteFinishedJobsRequest, DeleteJobRequest, GetJobRequest, JobEvent,
    JobFinished, JobSpec, JobStatus, JobsClient, ListJobsRequest, ListModelsRequest, Mode,
    ModelEvent, ModelInfo, ModelsClient, PrepareModelRequest, SubmitJobRequest, UnloadModelRequest,
    WatchJobRequest,
};

fn image_model(runner: Vec<String>, estimated_gb: f64) -> ModelConfig {
    model_with(
        &["image"],
        runner,
        estimated_gb,
        &[("steps", 1.0, 5.0, 3.0)],
    )
}

fn real_config_with_fake_runner() -> Config {
    let mut config = Config::from_toml(include_str!("../config/localdiff.toml")).unwrap();
    config
        .validate_models()
        .expect("repo config models are valid");
    for (key, model) in config.models.iter_mut() {
        model.runner = fake_runner("normal", &[]);
        model.family = format!("fake-{key}");
    }
    config
}

fn image_spec(model_key: &str, prompt: &str, steps: Option<u32>) -> JobSpec {
    JobSpec {
        model_key: model_key.to_string(),
        mode: Mode::IMAGE.into(),
        prompt: prompt.to_string(),
        steps,
        ..Default::default()
    }
}

async fn submit(jobs: &JobsClient<HttpClient>, spec: JobSpec) -> String {
    let response = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(spec),
            ..Default::default()
        })
        .await
        .expect("submit_job");
    response.into_owned().job_id
}

async fn watch_until_finished(jobs: &JobsClient<HttpClient>, job_id: &str) -> Vec<JobEvent> {
    let mut stream = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.to_string(),
            ..Default::default()
        })
        .await
        .expect("watch_job");
    let mut events = Vec::new();
    while let Some(message) = stream.message::<JobEvent>().await.expect("watch message") {
        let event = message.to_owned_message();
        let terminal = matches!(event.kind, Some(Kind::Finished(_)));
        events.push(event);
        if terminal {
            break;
        }
    }
    assert!(
        stream
            .message::<JobEvent>()
            .await
            .expect("watch stream after terminal")
            .is_none(),
        "WatchJob stream must close after the terminal event"
    );
    events
}

fn finished_event(events: &[JobEvent]) -> &JobFinished {
    match events.last().and_then(|event| event.kind.as_ref()) {
        Some(Kind::Finished(finished)) => finished,
        other => panic!("expected terminal finished event, got {other:?}"),
    }
}

fn finished_status(events: &[JobEvent]) -> JobStatus {
    finished_event(events)
        .status
        .as_known()
        .expect("known job status")
}

fn snapshot_status(event: &JobEvent) -> Option<JobStatus> {
    match event.kind.as_ref() {
        Some(Kind::Snapshot(snapshot)) => snapshot.status.as_known(),
        _ => None,
    }
}

fn progress_count(events: &[JobEvent]) -> usize {
    events
        .iter()
        .filter(|event| matches!(event.kind, Some(Kind::Progress(_))))
        .count()
}

async fn prepare_and_collect(
    models: &ModelsClient<HttpClient>,
    model_key: &str,
) -> Vec<ModelEvent> {
    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: model_key.to_string(),
            ..Default::default()
        })
        .await
        .expect("prepare_model");
    let mut events = Vec::new();
    while let Some(message) = stream
        .message::<ModelEvent>()
        .await
        .expect("prepare message")
    {
        events.push(message.to_owned_message());
    }
    events
}

async fn list_models(models: &ModelsClient<HttpClient>) -> Vec<ModelInfo> {
    models
        .list_models(ListModelsRequest::default())
        .await
        .expect("list_models")
        .into_owned()
        .models
}

async fn wait_model_state(
    models: &ModelsClient<HttpClient>,
    model_key: &str,
    expected: &str,
) -> ModelInfo {
    for _ in 0..250 {
        if let Some(model) = list_models(models)
            .await
            .into_iter()
            .find(|model| model.key == model_key)
        {
            if model.state == expected {
                return model;
            }
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!(
        "model {model_key} did not reach state {expected}; current: {:?}",
        list_models(models).await
    );
}

async fn raw_get(addr: SocketAddr, path: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect actix test server");
    let request = format!("GET {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n");
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8_lossy(&buf).to_string();
    let status = text
        .split_whitespace()
        .nth(1)
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    (status, text)
}

fn pid_alive(pid: u32) -> bool {
    if pid == 0 {
        return false;
    }
    let rc = unsafe { libc::kill(pid as i32, 0) };
    if rc == 0 {
        return true;
    }
    std::io::Error::last_os_error().raw_os_error() == Some(libc::EPERM)
}

async fn wait_dead(pid: u32) {
    for _ in 0..100 {
        if !pid_alive(pid) {
            return;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    panic!("runner pid {pid} is still alive");
}

fn read_pid(path: &std::path::Path) -> u32 {
    std::fs::read_to_string(path)
        .expect("read pid file")
        .trim()
        .parse()
        .expect("parse pid")
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_is_idempotent_and_unload_stops_runner() {
    let pid_dir = tempfile::tempdir().unwrap();
    let pid_path = pid_dir.path().join("runner.pid");
    let pid_str = pid_path.to_string_lossy().to_string();

    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("normal", &["--pid-file", &pid_str]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();

    let events = prepare_and_collect(&models, "fake-image").await;
    assert_eq!(events.first().map(|e| e.state.as_str()), Some("loading"));
    assert_eq!(events.last().map(|e| e.state.as_str()), Some("ready"));
    assert!(
        events
            .iter()
            .any(|event| event.state == "loading" && !event.parts.is_empty()),
        "expected load_progress parts"
    );

    let pid = read_pid(&pid_path);
    assert!(pid_alive(pid));

    let second = prepare_and_collect(&models, "fake-image").await;
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].state, "ready");
    assert_eq!(
        read_pid(&pid_path),
        pid,
        "idempotent prepare must not reload"
    );
    assert!(pid_alive(pid));

    models
        .unload_model(UnloadModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
        .expect("unload_model");
    let state = wait_model_state(&models, "fake-image", "not_loaded").await;
    assert!(!state.resident);
    wait_dead(pid).await;

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn job_lifecycle_progress_artifact_media_and_events_file() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("slow", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let job_id = submit(&jobs, image_spec("fake-image", "slow job", Some(2))).await;
    let events = watch_until_finished(&jobs, &job_id).await;

    assert!(
        matches!(
            events.first().map(|e| e.kind.as_ref()),
            Some(Some(Kind::Snapshot(_)))
        ),
        "first WatchJob event must be a snapshot"
    );
    assert!(progress_count(&events) >= 1, "expected progress events");
    assert_eq!(finished_status(&events), JobStatus::DONE);
    let finished = finished_event(&events);
    let artifact = finished
        .artifact
        .as_option()
        .expect("artifact on finished job");
    assert_eq!(artifact.url, format!("/media/{job_id}/output.png"));
    assert_eq!(artifact.mime_type, "image/png");
    assert_eq!(artifact.width, 512);
    assert_eq!(artifact.height, 512);
    assert!(artifact.bytes > 0);

    let events_path = stack
        .data_dir()
        .join("jobs")
        .join(&job_id)
        .join("events.jsonl");
    let raw = std::fs::read_to_string(&events_path).expect("events.jsonl written");
    let lines: Vec<&str> = raw.lines().filter(|line| !line.trim().is_empty()).collect();
    assert!(
        lines.len() >= 5,
        "expected job event log lines, got {}",
        lines.len()
    );
    assert!(
        raw.contains("\"progress\""),
        "events.jsonl should log progress"
    );
    assert!(
        raw.contains("\"finished\""),
        "events.jsonl should log finished"
    );

    let mut statuses = Vec::new();
    for line in &lines {
        let value: serde_json::Value = serde_json::from_str(line).expect("valid event JSON");
        if let Some(status) = value.pointer("/snapshot/status").and_then(|v| v.as_str()) {
            statuses.push(status.to_string());
        }
        if let Some(status) = value.pointer("/finished/status").and_then(|v| v.as_str()) {
            statuses.push(status.to_string());
        }
    }
    for expected in ["QUEUED", "LOADING_MODEL", "RUNNING", "SAVING", "DONE"] {
        assert!(
            statuses.iter().any(|status| status == expected),
            "missing {expected} in job status transitions: {statuses:?}"
        );
    }

    let (status, response) = raw_get(stack.addr, &format!("/media/{job_id}/output.png")).await;
    assert_eq!(status, 200);
    assert!(response.contains("FAKE-ARTIFACT"));
    assert!(response.to_lowercase().contains("content-type: image/png"));

    let (status, _) = raw_get(stack.addr, &format!("/media/{job_id}/wrong.png")).await;
    assert_eq!(status, 404);
    let (status, _) = raw_get(stack.addr, "/media/unknown-job/output.png").await;
    assert_eq!(status, 404);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn submit_validation_and_queue_limit() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("hang", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    let bad_steps = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(image_spec("fake-image", "bad", Some(9))),
            ..Default::default()
        })
        .await
        .expect_err("steps above max rejected");
    assert_eq!(bad_steps.code, ErrorCode::InvalidArgument);

    let bad_mode = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(JobSpec {
                model_key: "fake-image".to_string(),
                mode: Mode::VIDEO.into(),
                prompt: "bad mode".to_string(),
                steps: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("unsupported mode rejected");
    assert_eq!(bad_mode.code, ErrorCode::InvalidArgument);

    let unknown_model = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(image_spec("missing", "bad", Some(1))),
            ..Default::default()
        })
        .await
        .expect_err("unknown model rejected");
    assert_eq!(unknown_model.code, ErrorCode::NotFound);

    let missing_mode = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(JobSpec {
                model_key: "fake-image".to_string(),
                prompt: "no mode".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("missing mode rejected");
    assert_eq!(missing_mode.code, ErrorCode::InvalidArgument);

    // Start one long-running active job so every subsequent job stays queued.
    let _active = submit(&jobs, image_spec("fake-image", "active hang", Some(1))).await;
    wait_model_state(&models, "fake-image", "running").await;

    let mut queued_ids = Vec::new();
    for index in 0..16 {
        let id = submit(
            &jobs,
            image_spec("fake-image", &format!("queued-{index}"), Some(1)),
        )
        .await;
        queued_ids.push(id);
    }
    assert_eq!(queued_ids.len(), 16);

    let overflow = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(image_spec("fake-image", "queued-16", Some(1))),
            ..Default::default()
        })
        .await
        .expect_err("queue full rejected");
    assert_eq!(overflow.code, ErrorCode::ResourceExhausted);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_queued_and_active_jobs() {
    let pid_dir = tempfile::tempdir().unwrap();
    let pid_path = pid_dir.path().join("hang.pid");
    let pid_str = pid_path.to_string_lossy().to_string();

    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("hang", &["--pid-file", &pid_str]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    let active_id = submit(&jobs, image_spec("fake-image", "active", Some(1))).await;
    wait_model_state(&models, "fake-image", "running").await;
    let active_pid = read_pid(&pid_path);
    assert!(pid_alive(active_pid));

    let queued_id = submit(&jobs, image_spec("fake-image", "queued", Some(1))).await;
    jobs.cancel_job(CancelJobRequest {
        job_id: queued_id.clone(),
        ..Default::default()
    })
    .await
    .expect("cancel queued job");
    let queued_events = watch_until_finished(&jobs, &queued_id).await;
    assert_eq!(finished_status(&queued_events), JobStatus::CANCELLED);

    jobs.cancel_job(CancelJobRequest {
        job_id: active_id.clone(),
        ..Default::default()
    })
    .await
    .expect("cancel active job");
    let active_events = watch_until_finished(&jobs, &active_id).await;
    assert_eq!(finished_status(&active_events), JobStatus::CANCELLED);
    wait_dead(active_pid).await;

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fifo_serial_execution() {
    let order_dir = tempfile::tempdir().unwrap();
    let order_path = order_dir.path().join("order.txt");
    let order_str = order_path.to_string_lossy().to_string();

    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("slow", &["--order-file", &order_str]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let first = submit(&jobs, image_spec("fake-image", "one", Some(1))).await;
    let second = submit(&jobs, image_spec("fake-image", "two", Some(1))).await;
    let third = submit(&jobs, image_spec("fake-image", "three", Some(1))).await;

    let mut second_stream = jobs
        .watch_job(WatchJobRequest {
            job_id: second.clone(),
            ..Default::default()
        })
        .await
        .expect("watch second job");
    let first_event = second_stream
        .message::<JobEvent>()
        .await
        .expect("second job first message")
        .expect("second job event")
        .to_owned_message();
    assert_eq!(snapshot_status(&first_event), Some(JobStatus::QUEUED));
    while let Some(message) = second_stream
        .message::<JobEvent>()
        .await
        .expect("second job stream")
    {
        if matches!(message.to_owned_message().kind, Some(Kind::Finished(_))) {
            break;
        }
    }

    let third_events = watch_until_finished(&jobs, &third).await;
    assert_eq!(finished_status(&third_events), JobStatus::DONE);
    let first_events = watch_until_finished(&jobs, &first).await;
    assert_eq!(finished_status(&first_events), JobStatus::DONE);

    let order = std::fs::read_to_string(&order_path).expect("order file written");
    let lines: Vec<&str> = order.lines().collect();
    assert_eq!(
        lines,
        vec![
            format!("start:{first}"),
            format!("end:{first}"),
            format!("start:{second}"),
            format!("end:{second}"),
            format!("start:{third}"),
            format!("end:{third}"),
        ]
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reattach_receives_snapshot_and_later_events() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("slow", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let job_id = submit(&jobs, image_spec("fake-image", "reattach", Some(4))).await;

    let mut first_stream = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.clone(),
            ..Default::default()
        })
        .await
        .expect("first watch");
    loop {
        let Some(message) = first_stream.message::<JobEvent>().await.expect("watch") else {
            panic!("stream ended before progress arrived");
        };
        let event = message.to_owned_message();
        if matches!(event.kind, Some(Kind::Progress(_))) {
            break;
        }
    }
    drop(first_stream);

    let mut second_stream = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.clone(),
            ..Default::default()
        })
        .await
        .expect("second watch");
    let first_event = second_stream
        .message::<JobEvent>()
        .await
        .expect("second stream")
        .expect("snapshot event")
        .to_owned_message();
    match first_event.kind.as_ref() {
        Some(Kind::Snapshot(snapshot)) => {
            assert_eq!(snapshot.status.as_known(), Some(JobStatus::RUNNING));
            assert!(snapshot.progress.as_option().is_some());
        }
        other => panic!("expected snapshot on reattach, got {other:?}"),
    }

    let mut reattached_events = vec![first_event];
    while let Some(message) = second_stream.message::<JobEvent>().await.expect("watch") {
        let event = message.to_owned_message();
        let terminal = matches!(event.kind, Some(Kind::Finished(_)));
        reattached_events.push(event);
        if terminal {
            break;
        }
    }
    assert_eq!(finished_status(&reattached_events), JobStatus::DONE);
    assert!(progress_count(&reattached_events) >= 1);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn runner_crash_fails_job_with_stderr_and_next_job_reloads() {
    let marker_dir = tempfile::tempdir().unwrap();
    let marker_path = marker_dir.path().join("crashed.marker");
    let marker_str = marker_path.to_string_lossy().to_string();

    let config = config_with(vec![(
        "fake-image",
        image_model(
            fake_runner("crash-once", &["--marker-file", &marker_str]),
            0.1,
        ),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    let first = submit(&jobs, image_spec("fake-image", "crash", Some(1))).await;
    let events = watch_until_finished(&jobs, &first).await;
    assert_eq!(finished_status(&events), JobStatus::FAILED);
    let error = &finished_event(&events).error;
    assert!(
        error.contains("crashing mid-job"),
        "job error should include the runner stderr tail, got: {error}"
    );
    let state = wait_model_state(&models, "fake-image", "not_loaded").await;
    assert!(!state.resident);
    let log_path = stack.data_dir().join("logs").join("fake.log");
    let log_text = std::fs::read_to_string(&log_path).expect("runner stderr log written");
    assert!(log_text.contains("crashing mid-job"));

    let second = submit(&jobs, image_spec("fake-image", "survive", Some(1))).await;
    let events = watch_until_finished(&jobs, &second).await;
    assert_eq!(finished_status(&events), JobStatus::DONE);
    let state = wait_model_state(&models, "fake-image", "ready").await;
    assert!(state.resident);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn load_failure_marks_model_failed_and_fails_job() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("loadfail", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    let job_id = submit(&jobs, image_spec("fake-image", "loadfail", Some(1))).await;
    let events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&events), JobStatus::FAILED);
    assert!(
        finished_event(&events)
            .error
            .contains("simulated load failure"),
        "job error should carry the runner load error"
    );
    let model = wait_model_state(&models, "fake-image", "failed").await;
    assert!(!model.resident);

    let prepare_events = prepare_and_collect(&models, "fake-image").await;
    assert_eq!(
        prepare_events.first().map(|event| event.state.as_str()),
        Some("loading")
    );
    let last = prepare_events.last().expect("prepare events");
    assert_eq!(last.state, "failed");
    assert!(last.error.contains("simulated load failure"));

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restart_cap_marks_model_unavailable() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("crash", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    for attempt in 0..3 {
        let job_id = submit(
            &jobs,
            image_spec("fake-image", &format!("crash-{attempt}"), Some(1)),
        )
        .await;
        let events = watch_until_finished(&jobs, &job_id).await;
        assert_eq!(finished_status(&events), JobStatus::FAILED);
    }
    let model = wait_model_state(&models, "fake-image", "unavailable").await;
    assert!(!model.resident);

    let fourth = submit(&jobs, image_spec("fake-image", "after-cap", Some(1))).await;
    let events = watch_until_finished(&jobs, &fourth).await;
    assert_eq!(finished_status(&events), JobStatus::FAILED);
    assert!(
        finished_event(&events).error.contains("unavailable"),
        "expected unavailable error, got: {}",
        finished_event(&events).error
    );

    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
        .expect("prepare stream opens");
    let err = stream
        .message::<ModelEvent>()
        .await
        .expect_err("unavailable model fails PrepareModel");
    assert_eq!(err.code, ErrorCode::FailedPrecondition);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn memory_budget_evicts_idle_lru_not_active() {
    let mut config = config_with(vec![
        ("a", image_model(fake_runner("normal", &[]), 0.1)),
        ("b", image_model(fake_runner("hang", &[]), 0.1)),
        ("c", image_model(fake_runner("normal", &[]), 0.1)),
    ]);
    config.server.memory_budget_gb = 0.25;

    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();
    let jobs = stack.jobs_client();

    let events_a = prepare_and_collect(&models, "a").await;
    assert_eq!(
        events_a.last().map(|event| event.state.as_str()),
        Some("ready")
    );
    let events_b = prepare_and_collect(&models, "b").await;
    assert_eq!(
        events_b.last().map(|event| event.state.as_str()),
        Some("ready")
    );

    let job_id = submit(&jobs, image_spec("b", "keep b active", Some(1))).await;
    wait_model_state(&models, "b", "running").await;
    let busy = models
        .unload_model(UnloadModelRequest {
            model_key: "b".to_string(),
            ..Default::default()
        })
        .await
        .expect_err("cannot unload a model while its job is active");
    assert_eq!(busy.code, ErrorCode::FailedPrecondition);

    let events_c = prepare_and_collect(&models, "c").await;
    assert_eq!(
        events_c.last().map(|event| event.state.as_str()),
        Some("ready")
    );

    let listed = list_models(&models).await;
    let state_of = |key: &str| {
        listed
            .iter()
            .find(|model| model.key == key)
            .unwrap_or_else(|| panic!("missing model {key}"))
    };
    let a = state_of("a");
    assert_eq!(a.state, "not_loaded");
    assert!(!a.resident);
    let b = state_of("b");
    assert_eq!(b.state, "running");
    assert!(b.resident);
    let c = state_of("c");
    assert_eq!(c.state, "ready");
    assert!(c.resident);

    jobs.cancel_job(CancelJobRequest {
        job_id,
        ..Default::default()
    })
    .await
    .expect("cancel active job");
    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_artifact_path_is_rejected() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("evil", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let job_id = submit(&jobs, image_spec("fake-image", "evil", Some(1))).await;
    let events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&events), JobStatus::FAILED);
    let finished = finished_event(&events);
    assert!(
        finished.error.contains("invalid artifact path"),
        "expected artifact validation error, got: {}",
        finished.error
    );
    assert!(finished.artifact.as_option().is_none());

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn shutdown_kills_runner_children() {
    let pid_dir = tempfile::tempdir().unwrap();
    let pid_path = pid_dir.path().join("runner.pid");
    let pid_str = pid_path.to_string_lossy().to_string();

    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("normal", &["--pid-file", &pid_str]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();

    let events = prepare_and_collect(&models, "fake-image").await;
    assert_eq!(
        events.last().map(|event| event.state.as_str()),
        Some("ready")
    );
    let pid = read_pid(&pid_path);
    assert!(pid_alive(pid));

    stack.shutdown().await;
    wait_dead(pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_sigterm_shuts_down_and_kills_runner() {
    use std::process::{Command, Stdio};

    let tmp = tempfile::tempdir().unwrap();
    let pid_path = tmp.path().join("runner.pid");
    let data_dir = tmp.path().join("data");
    let port = {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        listener.local_addr().unwrap().port()
    };
    let escape = |value: &str| value.replace('\\', "\\\\").replace('"', "\\\"");
    let config_path = tmp.path().join("localdiff.toml");
    let config_text = format!(
        "[server]\nbind = \"127.0.0.1:{port}\"\ndata_dir = \"{}\"\nmemory_budget_gb = 60\n\n[models.fake-image]\nlabel = \"Fake Image\"\nmodes = [\"image\"]\nfamily = \"fake\"\nrunner = [\"{}\", \"--scenario\", \"normal\", \"--pid-file\", \"{}\"]\nestimated_gb = 0.1\nparams.steps = {{ default = 3, min = 1, max = 5 }}\n",
        escape(&data_dir.to_string_lossy()),
        escape(FAKE_RUNNER),
        escape(&pid_path.to_string_lossy()),
    );
    std::fs::write(&config_path, config_text).unwrap();

    let mut child = Command::new(env!("CARGO_BIN_EXE_localdiff"))
        .arg("--config")
        .arg(&config_path)
        .env("RUST_LOG", "localdiff=debug")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn localdiff binary");

    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    let mut listening = false;
    for _ in 0..200 {
        if tokio::net::TcpStream::connect(addr).await.is_ok() {
            listening = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    assert!(
        listening,
        "localdiff binary did not start listening on {port}"
    );

    let uri: connectrpc::http::Uri = format!("http://{addr}").parse().unwrap();
    let models = ModelsClient::new(HttpClient::plaintext(), ClientConfig::new(uri.clone()));
    let events = prepare_and_collect(&models, "fake-image").await;
    assert_eq!(
        events.last().map(|event| event.state.as_str()),
        Some("ready")
    );
    let runner_pid = read_pid(&pid_path);
    assert!(pid_alive(runner_pid));

    let jobs = JobsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));
    let job_id = submit(&jobs, image_spec("fake-image", "binary job", Some(1))).await;
    let job_events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&job_events), JobStatus::DONE);

    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let mut status = None;
    for _ in 0..200 {
        if let Some(exited) = child.try_wait().expect("wait localdiff") {
            status = Some(exited);
            break;
        }
        tokio::time::sleep(Duration::from_millis(25)).await;
    }
    let status = status.expect("localdiff binary did not exit after SIGTERM");
    let mut stderr = String::new();
    if let Some(mut pipe) = child.stderr.take() {
        use std::io::Read;
        let _ = pipe.read_to_string(&mut stderr);
    }
    assert!(
        status.success(),
        "localdiff exited with {status}; stderr: {stderr}"
    );
    assert!(
        stderr.contains("job_id="),
        "tracing output missing job_id: {stderr}"
    );
    assert!(
        stderr.contains("model_key="),
        "tracing output missing model_key: {stderr}"
    );
    wait_dead(runner_pid).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eviction_waits_for_victim_exit_before_loading_replacement() {
    let dir = tempfile::tempdir().unwrap();
    let a_pid_path = dir.path().join("a.pid");
    let b_pid_path = dir.path().join("b.pid");
    let shutdown_marker = dir.path().join("a.shutdown");
    let a_pid_arg = a_pid_path.to_string_lossy().to_string();
    let b_pid_arg = b_pid_path.to_string_lossy().to_string();
    let marker_arg = shutdown_marker.to_string_lossy().to_string();

    let mut config = config_with(vec![
        (
            "a",
            image_model(
                fake_runner(
                    "normal",
                    &[
                        "--pid-file",
                        &a_pid_arg,
                        "--slow-shutdown-ms",
                        "500",
                        "--shutdown-marker",
                        &marker_arg,
                    ],
                ),
                0.1,
            ),
        ),
        (
            "b",
            image_model(fake_runner("normal", &["--pid-file", &b_pid_arg]), 0.1),
        ),
    ]);
    config.server.memory_budget_gb = 0.15; // Cannot keep a and b resident together.

    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();
    let events_a = prepare_and_collect(&models, "a").await;
    assert_eq!(
        events_a.last().map(|event| event.state.as_str()),
        Some("ready")
    );
    let pid_a = read_pid(&a_pid_path);
    assert!(pid_alive(pid_a));
    assert!(!b_pid_path.exists());

    let uri = stack.uri();
    let prepare_b = tokio::spawn(async move {
        let models = ModelsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));
        prepare_and_collect(&models, "b").await
    });

    let mut saw_shutdown = false;
    for _ in 0..200 {
        if shutdown_marker.exists() {
            saw_shutdown = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(saw_shutdown, "victim runner never received shutdown");
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert!(
        pid_alive(pid_a),
        "victim should still be inside its slow shutdown"
    );
    assert!(
        !b_pid_path.exists(),
        "replacement runner started before the victim exited"
    );

    let events_b = prepare_b.await.expect("prepare b task finished");
    assert_eq!(
        events_b.last().map(|event| event.state.as_str()),
        Some("ready")
    );
    assert!(!pid_alive(pid_a), "victim should be dead once b is ready");
    let pid_b = read_pid(&b_pid_path);
    assert!(pid_alive(pid_b));

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unload_refused_while_job_is_loading_model() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("normal", &["--load-delay-ms", "500"]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();
    let jobs = stack.jobs_client();

    let job_id = submit(&jobs, image_spec("fake-image", "loading job", Some(1))).await;
    wait_model_state(&models, "fake-image", "loading").await;
    let error = models
        .unload_model(UnloadModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
        .expect_err("unload must be refused during a job's load");
    assert_eq!(error.code, ErrorCode::FailedPrecondition);

    let events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&events), JobStatus::DONE);
    wait_model_state(&models, "fake-image", "ready").await;

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn cancel_during_load_fails_open_prepare_stream() {
    let pid_dir = tempfile::tempdir().unwrap();
    let pid_path = pid_dir.path().join("runner.pid");
    let pid_arg = pid_path.to_string_lossy().to_string();
    let config = config_with(vec![(
        "fake-image",
        image_model(
            fake_runner(
                "normal",
                &["--load-delay-ms", "2000", "--pid-file", &pid_arg],
            ),
            0.1,
        ),
    )]);
    let stack = TestStack::start_config(config).await;
    let models = stack.models_client();
    let jobs = stack.jobs_client();

    let job_id = submit(&jobs, image_spec("fake-image", "cancel loading", Some(1))).await;
    wait_model_state(&models, "fake-image", "loading").await;
    let mut pid_ready = false;
    for _ in 0..200 {
        if pid_path.exists() {
            pid_ready = true;
            break;
        }
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    assert!(pid_ready, "runner pid file was not written");
    let runner_pid = read_pid(&pid_path);
    let mut prepare_stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
        .expect("prepare_model during load");

    jobs.cancel_job(CancelJobRequest {
        job_id: job_id.clone(),
        ..Default::default()
    })
    .await
    .expect("cancel job during load");

    let event = tokio::time::timeout(
        Duration::from_secs(2),
        prepare_stream.message::<ModelEvent>(),
    )
    .await
    .expect("prepare stream must terminate after cancellation")
    .expect("prepare message result")
    .expect("prepare event")
    .to_owned_message();
    assert_eq!(event.state, "failed");
    assert!(
        event.error.contains("model load cancelled"),
        "unexpected prepare error: {}",
        event.error
    );
    let next = tokio::time::timeout(
        Duration::from_secs(2),
        prepare_stream.message::<ModelEvent>(),
    )
    .await
    .expect("prepare stream should close")
    .expect("prepare close result");
    assert!(
        next.is_none(),
        "prepare stream must close after terminal event"
    );

    let job_events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&job_events), JobStatus::CANCELLED);
    wait_dead(runner_pid).await;

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn snapshots_strip_input_image_and_events_stay_small() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("normal", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let image = vec![7u8; 1024 * 1024];
    let spec = JobSpec {
        model_key: "fake-image".to_string(),
        mode: Mode::IMAGE.into(),
        prompt: "edit with image".to_string(),
        steps: Some(1),
        input_image: image.clone(),
        ..Default::default()
    };
    let job_id = submit(&jobs, spec).await;
    let events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&events), JobStatus::DONE);

    for event in &events {
        if let Some(Kind::Snapshot(snapshot)) = event.kind.as_ref() {
            let snapshot_spec = snapshot.spec.as_option().expect("snapshot has spec");
            assert!(
                snapshot_spec.input_image.is_empty(),
                "snapshots must not carry input_image bytes"
            );
            assert!(
                snapshot_spec.input_images.is_empty(),
                "snapshots must not carry input_images bytes"
            );
            assert_eq!(snapshot_spec.prompt, "edit with image");
            assert_eq!(snapshot_spec.model_key, "fake-image");
            assert_eq!(snapshot_spec.source, "api");
            assert!(snapshot.created_at_ms > 0);
            assert_eq!(snapshot.input_files, vec!["input_image_1.bin"]);
        }
    }

    let job_dir = stack.data_dir().join("jobs").join(&job_id);
    let raw = std::fs::read_to_string(job_dir.join("events.jsonl")).expect("events.jsonl");
    assert!(
        raw.len() < image.len(),
        "events.jsonl embedded image bytes ({} bytes)",
        raw.len()
    );
    let written =
        std::fs::read(job_dir.join("input_image_1.bin")).expect("input_image_1.bin written");
    assert_eq!(written, image);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn jobs_list_get_delete_and_multi_image_inputs() {
    let config = config_with(vec![(
        "fake-edit",
        model_with(
            &["image", "edit"],
            fake_runner("normal", &[]),
            0.1,
            &[("steps", 1.0, 5.0, 3.0)],
        ),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let ui_id = submit(
        &jobs,
        JobSpec {
            model_key: "fake-edit".to_string(),
            mode: Mode::IMAGE.into(),
            prompt: "ui job".to_string(),
            steps: Some(1),
            source: "ui".to_string(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &ui_id).await),
        JobStatus::DONE
    );

    tokio::time::sleep(Duration::from_millis(5)).await;
    let first_png = b"\x89PNG\r\n\x1a\nfirst".to_vec();
    let second_jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
    let edit_id = submit(
        &jobs,
        JobSpec {
            model_key: "fake-edit".to_string(),
            mode: Mode::EDIT.into(),
            prompt: "mcp edit job".to_string(),
            steps: Some(1),
            input_images: vec![first_png.clone(), second_jpeg.clone()],
            source: "mcp".to_string(),
            ..Default::default()
        },
    )
    .await;
    let edit_events = watch_until_finished(&jobs, &edit_id).await;
    assert_eq!(finished_status(&edit_events), JobStatus::DONE);
    let initial_snapshot = match edit_events.first().and_then(|event| event.kind.as_ref()) {
        Some(Kind::Snapshot(snapshot)) => snapshot,
        other => panic!("expected initial snapshot, got {other:?}"),
    };
    assert_eq!(
        initial_snapshot.input_files,
        vec!["input_image_1.png", "input_image_2.jpg"]
    );
    assert_eq!(initial_snapshot.spec.as_option().unwrap().source, "mcp");

    tokio::time::sleep(Duration::from_millis(5)).await;
    let api_id = submit(
        &jobs,
        JobSpec {
            model_key: "fake-edit".to_string(),
            mode: Mode::IMAGE.into(),
            prompt: "api default source".to_string(),
            steps: Some(1),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &api_id).await),
        JobStatus::DONE
    );

    let listed = jobs
        .list_jobs(ListJobsRequest::default())
        .await
        .expect("list_jobs")
        .into_owned()
        .jobs;
    assert_eq!(listed.len(), 3);
    assert!(
        listed
            .windows(2)
            .all(|pair| pair[0].created_at_ms >= pair[1].created_at_ms),
        "ListJobs must return newest first"
    );
    let summary = listed
        .iter()
        .find(|job| job.job_id == edit_id)
        .expect("edit job listed");
    assert_eq!(summary.source, "mcp");
    assert_eq!(summary.status.as_known(), Some(JobStatus::DONE));
    assert!(summary.created_at_ms > 0);
    assert!(summary.finished_at_ms >= summary.created_at_ms);
    assert!(summary.progress.as_option().is_some());
    assert!(
        summary
            .artifact
            .as_option()
            .is_some_and(|a| !a.url.is_empty())
    );
    assert_eq!(summary.input_artifacts.len(), 2);
    assert_eq!(
        summary.input_artifacts[0].url,
        format!("/media/{edit_id}/input_image_1.png")
    );
    assert_eq!(
        summary.input_artifacts[1].url,
        format!("/media/{edit_id}/input_image_2.jpg")
    );
    assert_eq!(
        listed
            .iter()
            .find(|job| job.job_id == api_id)
            .unwrap()
            .source,
        "api"
    );
    assert_eq!(
        listed
            .iter()
            .find(|job| job.job_id == ui_id)
            .unwrap()
            .source,
        "ui"
    );

    let edit_dir = stack.data_dir().join("jobs").join(&edit_id);
    assert_eq!(
        std::fs::read(edit_dir.join("input_image_1.png")).unwrap(),
        first_png
    );
    assert_eq!(
        std::fs::read(edit_dir.join("input_image_2.jpg")).unwrap(),
        second_jpeg
    );
    let (status, body) = raw_get(stack.addr, &format!("/media/{edit_id}/input_image_2.jpg")).await;
    assert_eq!(status, 200);
    assert!(body.contains("image/jpeg") || body.contains("input_image_2"));

    let got = jobs
        .get_job(GetJobRequest {
            job_id: edit_id.clone(),
            ..Default::default()
        })
        .await
        .expect("get_job")
        .into_owned();
    assert_eq!(got.job_id, edit_id);
    assert_eq!(got.source, "mcp");
    let missing = jobs
        .get_job(GetJobRequest {
            job_id: "missing".to_string(),
            ..Default::default()
        })
        .await
        .expect_err("unknown get_job");
    assert_eq!(missing.code, ErrorCode::NotFound);

    jobs.delete_job(DeleteJobRequest {
        job_id: edit_id.clone(),
        ..Default::default()
    })
    .await
    .expect("delete_job");
    assert!(!edit_dir.exists());
    let (status, _) = raw_get(stack.addr, &format!("/media/{edit_id}/input_image_1.png")).await;
    assert_eq!(status, 404);
    let missing_delete = jobs
        .delete_job(DeleteJobRequest {
            job_id: edit_id.clone(),
            ..Default::default()
        })
        .await
        .expect_err("unknown delete_job");
    assert_eq!(missing_delete.code, ErrorCode::NotFound);
    assert_eq!(
        jobs.list_jobs(ListJobsRequest::default())
            .await
            .unwrap()
            .into_owned()
            .jobs
            .len(),
        2
    );

    let cleared = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect("delete_finished_jobs")
        .into_owned();
    assert_eq!(cleared.deleted, 2);
    assert!(
        jobs.list_jobs(ListJobsRequest::default())
            .await
            .unwrap()
            .into_owned()
            .jobs
            .is_empty()
    );
    assert!(!stack.data_dir().join("jobs").join(&ui_id).exists());
    assert!(!stack.data_dir().join("jobs").join(&api_id).exists());
    let cleared_again = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect("delete_finished_jobs again")
        .into_owned();
    assert_eq!(cleared_again.deleted, 0);

    let both_err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(JobSpec {
                model_key: "fake-edit".to_string(),
                mode: Mode::EDIT.into(),
                prompt: "both".to_string(),
                input_image: vec![1, 2, 3],
                input_images: vec![vec![4, 5, 6]],
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("legacy and repeated input images together");
    assert_eq!(both_err.code, ErrorCode::InvalidArgument);
    let missing_image_err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(JobSpec {
                model_key: "fake-edit".to_string(),
                mode: Mode::EDIT.into(),
                prompt: "no image".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("edit without image");
    assert_eq!(missing_image_err.code, ErrorCode::InvalidArgument);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn edit_reference_limits_are_enforced() {
    let stack = TestStack::start_config(real_config_with_fake_runner()).await;
    let jobs = stack.jobs_client();
    let refs = |count: usize| -> Vec<Vec<u8>> {
        (0..count)
            .map(|_| b"\x89PNG\r\n\x1a\nref".to_vec())
            .collect()
    };
    let edit_spec = |model_key: &str, images: Vec<Vec<u8>>| JobSpec {
        model_key: model_key.to_string(),
        mode: Mode::EDIT.into(),
        prompt: "edit references".to_string(),
        input_images: images,
        ..Default::default()
    };

    let dreamlite_id = submit(&jobs, edit_spec("dreamlite-mobile", refs(1))).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &dreamlite_id).await),
        JobStatus::DONE
    );
    let flux3_id = submit(&jobs, edit_spec("flux-3-image-klein", refs(10))).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &flux3_id).await),
        JobStatus::DONE
    );
    let qwen_id = submit(&jobs, edit_spec("qwen-image-2.1-turbo", refs(2))).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &qwen_id).await),
        JobStatus::DONE
    );

    let dreamlite_err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(edit_spec("dreamlite-mobile", refs(2))),
            ..Default::default()
        })
        .await
        .expect_err("DreamLite must reject two references");
    assert_eq!(dreamlite_err.code, ErrorCode::InvalidArgument);
    let message = dreamlite_err.message.as_deref().unwrap_or("");
    assert!(
        message
            .contains("model dreamlite-mobile accepts at most 1 reference images for edit, got 2"),
        "unexpected message: {message}"
    );

    let flux3_err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(edit_spec("flux-3-image-klein", refs(11))),
            ..Default::default()
        })
        .await
        .expect_err("FLUX.3 must reject eleven references");
    assert_eq!(flux3_err.code, ErrorCode::InvalidArgument);
    let message = flux3_err.message.as_deref().unwrap_or("");
    assert!(
        message.contains(
            "model flux-3-image-klein accepts at most 10 reference images for edit, got 11"
        ),
        "unexpected message: {message}"
    );

    let legacy_id = submit(
        &jobs,
        JobSpec {
            model_key: "dreamlite-mobile".to_string(),
            mode: Mode::EDIT.into(),
            prompt: "legacy input".to_string(),
            input_image: b"\x89PNG\r\n\x1a\nref".to_vec(),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &legacy_id).await),
        JobStatus::DONE,
        "legacy input counts as one reference"
    );

    let bonsai_err = jobs
        .submit_job(SubmitJobRequest {
            spec: buffa::MessageField::some(JobSpec {
                model_key: "bonsai-image-4b".to_string(),
                mode: Mode::EDIT.into(),
                prompt: "not supported".to_string(),
                input_image: b"\x89PNG\r\n\x1a\nref".to_vec(),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect_err("Bonsai must reject edit mode");
    assert_eq!(bonsai_err.code, ErrorCode::InvalidArgument);
    let message = bonsai_err.message.as_deref().unwrap_or("");
    assert!(
        message.contains("model bonsai-image-4b does not support mode edit"),
        "unexpected message: {message}"
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_rejects_active_and_queued_and_clear_keeps_them() {
    let pid_dir = tempfile::tempdir().unwrap();
    let pid_path = pid_dir.path().join("hang.pid");
    let pid_str = pid_path.to_string_lossy().to_string();
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("hang", &["--pid-file", &pid_str]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();
    let models = stack.models_client();

    let active_id = submit(&jobs, image_spec("fake-image", "active", Some(1))).await;
    wait_model_state(&models, "fake-image", "running").await;
    let active_pid = read_pid(&pid_path);
    let queued_id = submit(&jobs, image_spec("fake-image", "queued", Some(1))).await;

    for job_id in [&active_id, &queued_id] {
        let err = jobs
            .delete_job(DeleteJobRequest {
                job_id: job_id.clone(),
                ..Default::default()
            })
            .await
            .expect_err("active/queued job delete must fail");
        assert_eq!(err.code, ErrorCode::FailedPrecondition);
        assert!(stack.data_dir().join("jobs").join(job_id).is_dir());
    }
    let cleared = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect("clear with only active/queued")
        .into_owned();
    assert_eq!(cleared.deleted, 0);
    assert_eq!(
        jobs.list_jobs(ListJobsRequest::default())
            .await
            .unwrap()
            .into_owned()
            .jobs
            .len(),
        2
    );

    jobs.cancel_job(CancelJobRequest {
        job_id: queued_id.clone(),
        ..Default::default()
    })
    .await
    .expect("cancel queued");
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &queued_id).await),
        JobStatus::CANCELLED
    );
    jobs.cancel_job(CancelJobRequest {
        job_id: active_id.clone(),
        ..Default::default()
    })
    .await
    .expect("cancel active");
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &active_id).await),
        JobStatus::CANCELLED
    );
    wait_dead(active_pid).await;

    let cleared = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect("clear cancelled jobs")
        .into_owned();
    assert_eq!(cleared.deleted, 2);
    assert!(!stack.data_dir().join("jobs").join(&active_id).exists());
    assert!(!stack.data_dir().join("jobs").join(&queued_id).exists());
    assert!(
        jobs.list_jobs(ListJobsRequest::default())
            .await
            .unwrap()
            .into_owned()
            .jobs
            .is_empty()
    );

    stack.shutdown().await;
}

fn assert_valid_png(png: &[u8], expected_width: u32, expected_height: u32) {
    use std::io::Read;

    assert!(png.starts_with(b"\x89PNG\r\n\x1a\n"), "PNG signature");
    let mut pos = 8usize;
    let mut width = 0u32;
    let mut height = 0u32;
    let mut idat = Vec::new();
    let mut saw_iend = false;
    while pos + 12 <= png.len() {
        let len = u32::from_be_bytes(png[pos..pos + 4].try_into().unwrap()) as usize;
        let kind = &png[pos + 4..pos + 8];
        let data_start = pos + 8;
        let data_end = data_start.checked_add(len).expect("chunk length overflow");
        assert!(data_end + 4 <= png.len(), "truncated PNG chunk {kind:?}");
        let data = &png[data_start..data_end];
        let stored_crc = u32::from_be_bytes(png[data_end..data_end + 4].try_into().unwrap());
        let computed_crc = crc32fast::hash(&png[pos + 4..data_end]);
        assert_eq!(stored_crc, computed_crc, "CRC mismatch in {kind:?}");
        match kind {
            b"IHDR" => {
                assert_eq!(len, 13);
                width = u32::from_be_bytes(data[0..4].try_into().unwrap());
                height = u32::from_be_bytes(data[4..8].try_into().unwrap());
                assert_eq!(data[8], 8, "bit depth");
                assert_eq!(data[9], 2, "RGB color type");
            }
            b"IDAT" => idat.extend_from_slice(data),
            b"IEND" => {
                saw_iend = true;
                pos = data_end + 4;
                break;
            }
            _ => {}
        }
        pos = data_end + 4;
    }
    assert!(saw_iend, "missing IEND");
    assert_eq!(pos, png.len(), "trailing bytes after IEND");
    assert_eq!((width, height), (expected_width, expected_height));

    let mut decoder = flate2::read::ZlibDecoder::new(idat.as_slice());
    let mut raw = Vec::new();
    decoder.read_to_end(&mut raw).expect("valid zlib IDAT data");
    let row_bytes = 1 + expected_width as usize * 3;
    assert_eq!(raw.len(), row_bytes * expected_height as usize);
    for row in raw.chunks_exact(row_bytes) {
        assert_eq!(row[0], 0, "expected PNG filter type 0");
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fake_runner_receives_input_paths_and_tiny_png_artifact() {
    let log_dir = tempfile::tempdir().unwrap();
    let inputs_log = log_dir.path().join("inputs.jsonl");
    let inputs_log_str = inputs_log.to_string_lossy().to_string();
    let config = config_with(vec![(
        "fake-edit",
        model_with(
            &["image", "edit"],
            fake_runner("tiny-png", &["--inputs-log", &inputs_log_str]),
            0.1,
            &[("steps", 1.0, 5.0, 3.0)],
        ),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let job_id = submit(
        &jobs,
        JobSpec {
            model_key: "fake-edit".to_string(),
            mode: Mode::EDIT.into(),
            prompt: "multi-image tiny png".to_string(),
            steps: Some(1),
            input_images: vec![
                b"\x89PNG\r\n\x1a\nfirst".to_vec(),
                vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3],
            ],
            ..Default::default()
        },
    )
    .await;
    let events = watch_until_finished(&jobs, &job_id).await;
    assert_eq!(finished_status(&events), JobStatus::DONE);

    let artifact = finished_event(&events)
        .artifact
        .as_option()
        .expect("artifact");
    assert_eq!(artifact.mime_type, "image/png");
    assert_eq!(artifact.width, 64);
    assert_eq!(artifact.height, 64);
    let png = std::fs::read(
        stack
            .data_dir()
            .join("jobs")
            .join(&job_id)
            .join("output.png"),
    )
    .expect("tiny png written");
    assert_valid_png(&png, 64, 64);
    assert_eq!(artifact.bytes, png.len() as u64);

    let raw = std::fs::read_to_string(&inputs_log).expect("inputs log written");
    let line: serde_json::Value = serde_json::from_str(raw.trim()).expect("inputs log json");
    assert_eq!(line["job_id"], job_id);
    let paths: Vec<&str> = line["input_image_paths"]
        .as_array()
        .expect("input_image_paths array")
        .iter()
        .map(|value| value.as_str().expect("path string"))
        .collect();
    assert_eq!(paths, vec!["input_image_1.png", "input_image_2.jpg"]);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn delete_failed_directory_keeps_record_and_clear_reports_partial() {
    let config = config_with(vec![(
        "fake-image",
        image_model(fake_runner("normal", &[]), 0.1),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let first_id = submit(&jobs, image_spec("fake-image", "first", Some(1))).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &first_id).await),
        JobStatus::DONE
    );
    let second_id = submit(&jobs, image_spec("fake-image", "second", Some(1))).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &second_id).await),
        JobStatus::DONE
    );

    let first_dir = stack.data_dir().join("jobs").join(&first_id);
    std::fs::remove_dir_all(&first_dir).unwrap();
    std::fs::write(&first_dir, b"blocker").unwrap();

    let err = jobs
        .delete_job(DeleteJobRequest {
            job_id: first_id.clone(),
            ..Default::default()
        })
        .await
        .expect_err("directory deletion failure must be reported");
    assert_eq!(err.code, ErrorCode::Internal);
    let retained = jobs
        .get_job(GetJobRequest {
            job_id: first_id.clone(),
            ..Default::default()
        })
        .await
        .expect("failed deletion must keep the job record")
        .into_owned();
    assert_eq!(retained.job_id, first_id);

    let err = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect_err("partial clear must be reported as an error");
    assert_eq!(err.code, ErrorCode::Internal);
    assert!(
        err.message
            .as_deref()
            .unwrap_or("")
            .contains("deleted 1 of 2 finished jobs"),
        "unexpected partial clear message: {err:?}"
    );
    let listed = jobs
        .list_jobs(ListJobsRequest::default())
        .await
        .unwrap()
        .into_owned()
        .jobs;
    assert_eq!(listed.len(), 1);
    assert_eq!(listed[0].job_id, first_id);
    assert!(!stack.data_dir().join("jobs").join(&second_id).exists());

    std::fs::remove_file(&first_dir).unwrap();
    let cleared = jobs
        .delete_finished_jobs(DeleteFinishedJobsRequest::default())
        .await
        .expect("retry clear after removing blocker")
        .into_owned();
    assert_eq!(cleared.deleted, 1);
    assert!(
        jobs.list_jobs(ListJobsRequest::default())
            .await
            .unwrap()
            .into_owned()
            .jobs
            .is_empty()
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ace_audio_options_validate_and_persist() {
    let config = config_with(vec![(
        "fake-audio",
        model_with(&["audio"], fake_runner("normal", &[]), 0.1, &[]),
    )]);
    let stack = TestStack::start_config(config).await;
    let jobs = stack.jobs_client();

    let mut spec = JobSpec {
        model_key: "fake-audio".to_string(),
        mode: Mode::AUDIO.into(),
        prompt: "indie song".to_string(),
        bpm: Some(120),
        keyscale: "D major".to_string(),
        timesignature: "3/4".to_string(),
        vocal_language: "es".to_string(),
        source: "mcp".to_string(),
        ..Default::default()
    };
    let job_id = submit(&jobs, spec.clone()).await;
    assert_eq!(
        finished_status(&watch_until_finished(&jobs, &job_id).await),
        JobStatus::DONE
    );
    let summary = jobs
        .get_job(GetJobRequest {
            job_id,
            ..Default::default()
        })
        .await
        .unwrap()
        .into_owned();
    let stored = summary.spec.as_option().expect("stored spec");
    assert_eq!(stored.bpm, Some(120));
    assert_eq!(stored.keyscale, "D major");
    assert_eq!(stored.timesignature, "3/4");
    assert_eq!(stored.vocal_language, "es");
    assert_eq!(stored.source, "mcp");

    for (label, mutate) in [
        (
            "bpm low",
            Box::new(|spec: &mut JobSpec| spec.bpm = Some(29)) as Box<dyn Fn(&mut JobSpec)>,
        ),
        (
            "bpm high",
            Box::new(|spec: &mut JobSpec| spec.bpm = Some(301)),
        ),
        (
            "bad key",
            Box::new(|spec: &mut JobSpec| spec.keyscale = "H major".to_string()),
        ),
        (
            "bad time",
            Box::new(|spec: &mut JobSpec| spec.timesignature = "5/4".to_string()),
        ),
        (
            "bad language",
            Box::new(|spec: &mut JobSpec| spec.vocal_language = "xx".to_string()),
        ),
        (
            "bad source",
            Box::new(|spec: &mut JobSpec| spec.source = "cli".to_string()),
        ),
    ] {
        let mut invalid = spec.clone();
        mutate(&mut invalid);
        let err = jobs
            .submit_job(SubmitJobRequest {
                spec: buffa::MessageField::some(invalid),
                ..Default::default()
            })
            .await
            .expect_err(label);
        assert_eq!(err.code, ErrorCode::InvalidArgument, "{label}");
    }
    spec.bpm = None;
    spec.keyscale.clear();
    spec.timesignature.clear();
    spec.vocal_language.clear();
    spec.source = "ui".to_string();
    jobs.submit_job(SubmitJobRequest {
        spec: buffa::MessageField::some(spec),
        ..Default::default()
    })
    .await
    .expect("auto ACE fields");

    stack.shutdown().await;
}
