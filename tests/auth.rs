mod common;

use std::net::SocketAddr;

use buffa::MessageField;
use common::{TestStack, config_with, fake_runner, model_with};
use connectrpc::ErrorCode;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::api::auth as auth_api;
use localdiff::config::Config;
use localdiff::proto::localdiff::v1::job_event::Kind;
use localdiff::proto::localdiff::v1::{
    Artifact, JobEvent, JobSpec, JobStatus, JobsClient, Mode, ModelEvent, ModelsClient,
    PrepareModelRequest, SubmitJobRequest, WatchJobRequest,
};

const TOKEN: &str = "s3cret-token";

fn fake_image_config(auth_token: Option<&str>) -> Config {
    let mut config = config_with(vec![(
        "fake-image",
        model_with(
            &["image"],
            fake_runner("normal", &[]),
            0.1,
            &[("steps", 1.0, 5.0, 3.0)],
        ),
    )]);
    config.server.auth_token = auth_token.map(str::to_string);
    config
}

fn client_config(stack: &TestStack, headers: &[(&str, &str)]) -> ClientConfig {
    let mut config = ClientConfig::new(stack.uri());
    for (name, value) in headers {
        config = config.with_default_header(*name, value.to_string());
    }
    config
}

fn models_client(stack: &TestStack, headers: &[(&str, &str)]) -> ModelsClient<HttpClient> {
    ModelsClient::new(HttpClient::plaintext(), client_config(stack, headers))
}

fn jobs_client(stack: &TestStack, headers: &[(&str, &str)]) -> JobsClient<HttpClient> {
    JobsClient::new(HttpClient::plaintext(), client_config(stack, headers))
}

fn fake_spec() -> JobSpec {
    JobSpec {
        model_key: "fake-image".to_string(),
        mode: Mode::IMAGE.into(),
        prompt: "auth test".to_string(),
        steps: Some(1),
        ..Default::default()
    }
}

async fn run_fake_job(jobs: &JobsClient<HttpClient>) -> (String, Artifact) {
    let submitted = jobs
        .submit_job(SubmitJobRequest {
            spec: MessageField::some(fake_spec()),
            ..Default::default()
        })
        .await
        .expect("submit authenticated job");
    let job_id = submitted.into_owned().job_id;
    let mut watch = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.clone(),
            ..Default::default()
        })
        .await
        .expect("watch authenticated job");
    while let Some(message) = watch.message::<JobEvent>().await.expect("watch message") {
        let event = message.to_owned_message();
        if let Some(Kind::Finished(finished)) = event.kind {
            assert_eq!(finished.status.as_known(), Some(JobStatus::DONE));
            let artifact = finished.artifact.as_option().cloned().expect("artifact");
            return (job_id, artifact);
        }
    }
    panic!("job finished without terminal event");
}

async fn raw_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect actix test server");
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    request.push_str("\r\n");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_disabled_keeps_connect_and_media_open() {
    let stack = TestStack::start_config(fake_image_config(None)).await;
    let models = models_client(&stack, &[]);
    let listed = models
        .list_models(Default::default())
        .await
        .expect("auth off Connect call works");
    assert_eq!(listed.into_owned().models.len(), 1);

    let jobs = jobs_client(&stack, &[]);
    let (job_id, artifact) = run_fake_job(&jobs).await;
    assert_eq!(artifact.url, format!("/media/{job_id}/output.png"));

    let (status, body) = raw_request(stack.addr, "GET", &artifact.url, &[]).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("FAKE-ARTIFACT"));
    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_requires_bearer_or_cookie_for_connect() {
    let stack = TestStack::start_config(fake_image_config(Some(TOKEN))).await;
    let uri = stack.uri();

    let unauthenticated =
        ModelsClient::new(HttpClient::plaintext(), ClientConfig::new(uri.clone()));
    let err = unauthenticated
        .list_models(Default::default())
        .await
        .expect_err("missing credentials must fail");
    assert_eq!(err.code, ErrorCode::Unauthenticated);

    let bad_clients = [
        models_client(&stack, &[("authorization", "Bearer wrong-token")]),
        models_client(&stack, &[("authorization", "Basic abc")]),
        models_client(&stack, &[("cookie", "localdiff_token=wrong")]),
    ];
    for client in &bad_clients {
        let err = client
            .list_models(Default::default())
            .await
            .expect_err("bad credentials must fail");
        assert_eq!(err.code, ErrorCode::Unauthenticated);
    }

    let valid_bearer = models_client(&stack, &[("authorization", &format!("Bearer {TOKEN}"))]);
    assert_eq!(
        valid_bearer
            .list_models(Default::default())
            .await
            .expect("valid bearer works")
            .into_owned()
            .models
            .len(),
        1
    );
    let valid_cookie = models_client(&stack, &[("cookie", &format!("localdiff_token={TOKEN}"))]);
    assert_eq!(
        valid_cookie
            .list_models(Default::default())
            .await
            .expect("valid cookie works")
            .into_owned()
            .models
            .len(),
        1
    );

    // Streaming RPCs report UNAUTHENTICATED too.
    let error = match unauthenticated
        .prepare_model(PrepareModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
    {
        Err(err) => err,
        Ok(mut stream) => stream
            .message::<ModelEvent>()
            .await
            .expect_err("stream must fail unauthenticated"),
    };
    assert_eq!(error.code, ErrorCode::Unauthenticated);

    // Unary job submission is protected as well.
    let unauth_jobs = JobsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));
    let err = unauth_jobs
        .submit_job(SubmitJobRequest {
            spec: MessageField::some(fake_spec()),
            ..Default::default()
        })
        .await
        .expect_err("unauthenticated SubmitJob must fail");
    assert_eq!(err.code, ErrorCode::Unauthenticated);

    // Static UI and health remain open so the browser can load and prompt for a token.
    let (health, _) = raw_request(stack.addr, "GET", "/healthz", &[]).await;
    assert_eq!(health, 200);
    let (index, body) = raw_request(stack.addr, "GET", "/", &[]).await;
    assert_eq!(index, 200);
    assert!(body.to_lowercase().contains("<html"));
    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auth_media_accepts_bearer_cookie_and_signed_url_and_rejects_bad_or_expired() {
    let stack = TestStack::start_config(fake_image_config(Some(TOKEN))).await;
    let jobs = jobs_client(&stack, &[("authorization", &format!("Bearer {TOKEN}"))]);
    let (job_id, artifact) = run_fake_job(&jobs).await;
    let canonical = format!("/media/{job_id}/output.png");
    assert!(
        artifact.url.starts_with(&format!("{canonical}?token=")),
        "expected signed artifact URL, got {}",
        artifact.url
    );

    // Signed URL works without any header and can be fetched as returned by the artifact.
    let (status, body) = raw_request(stack.addr, "GET", &artifact.url, &[]).await;
    assert_eq!(status, 200, "{body}");
    assert!(body.contains("FAKE-ARTIFACT"));

    // Canonical URL requires a credential.
    let (status, _) = raw_request(stack.addr, "GET", &canonical, &[]).await;
    assert_eq!(status, 401);
    let (status, body) = raw_request(
        stack.addr,
        "GET",
        &canonical,
        &[("authorization", &format!("Bearer {TOKEN}"))],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, body) = raw_request(
        stack.addr,
        "GET",
        &canonical,
        &[("cookie", &format!("localdiff_token={TOKEN}"))],
    )
    .await;
    assert_eq!(status, 200, "{body}");
    let (status, _) = raw_request(
        stack.addr,
        "GET",
        &canonical,
        &[("authorization", "Bearer wrong-token")],
    )
    .await;
    assert_eq!(status, 401);

    // Tampered, expired, and wrong-path signatures are rejected.
    let mut tampered = artifact.url.clone();
    let replacement = if tampered.ends_with('0') { '1' } else { '0' };
    tampered.pop();
    tampered.push(replacement);
    let (status, _) = raw_request(stack.addr, "GET", &tampered, &[]).await;
    assert_eq!(status, 401);

    let expired = auth_api::media_url_with_expiry(&job_id, "output.png", Some(TOKEN), 1);
    let (status, _) = raw_request(stack.addr, "GET", &expired, &[]).await;
    assert_eq!(status, 401);

    let future = auth_api::media_url_with_expiry(
        &job_id,
        "output.png",
        Some(TOKEN),
        auth_api::now_unix_secs() + 60,
    );
    let (status, body) = raw_request(stack.addr, "GET", &future, &[]).await;
    assert_eq!(status, 200, "{body}");

    let wrong_file_token =
        auth_api::sign_media_token(TOKEN, &job_id, "other.png", auth_api::now_unix_secs() + 60);
    let wrong_path = format!("{canonical}?token={wrong_file_token}");
    let (status, _) = raw_request(stack.addr, "GET", &wrong_path, &[]).await;
    assert_eq!(status, 401);

    stack.shutdown().await;
}
