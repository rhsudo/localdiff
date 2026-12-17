mod common;

use std::io::{Read, Write};
use std::net::{SocketAddr, TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

use buffa::MessageField;
use common::FAKE_RUNNER;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::proto::localdiff::v1::job_event::Kind;
use localdiff::proto::localdiff::v1::{
    JobEvent, JobSpec, JobStatus, JobsClient, ListJobsRequest, Mode, ModelEvent, ModelsClient,
    PrepareModelRequest, SubmitJobRequest, WatchJobRequest,
};

fn escape_toml(value: &str) -> String {
    value.replace('\\', "\\\\").replace('"', "\\\"")
}

fn free_port() -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").expect("bind ephemeral port");
    listener.local_addr().expect("local addr").port()
}

fn write_config(dir: &Path, port: u16) -> PathBuf {
    write_config_with_args(dir, port, &[])
}

fn write_config_with_args(dir: &Path, port: u16, extra_runner_args: &[&str]) -> PathBuf {
    write_config_with_bind(dir, &format!("127.0.0.1:{port}"), extra_runner_args)
}

fn write_config_with_bind(dir: &Path, bind: &str, extra_runner_args: &[&str]) -> PathBuf {
    let data_dir = dir.join("data");
    let config_path = dir.join("localdiff.toml");
    let mut runner = format!(r#"["{}", "--scenario", "normal""#, escape_toml(FAKE_RUNNER));
    for arg in extra_runner_args {
        runner.push_str(&format!(", \"{}\"", escape_toml(arg)));
    }
    runner.push(']');
    let config = format!(
        "[server]\n\
         bind = \"{}\"\n\
         data_dir = \"{}\"\n\
         max_queue = 4\n\
         max_upload_mb = 16\n\
         memory_budget_gb = 1.0\n\n\
         [models.fake-image]\n\
         label = \"Fake Image\"\n\
         modes = [\"image\"]\n\
         family = \"fake\"\n\
         runner = {runner}\n\
         estimated_gb = 0.1\n\
         params.steps = {{ default = 3, min = 1, max = 5 }}\n",
        escape_toml(bind),
        escape_toml(&data_dir.to_string_lossy()),
    );
    std::fs::write(&config_path, config).expect("write config");
    config_path
}

fn run_cli(args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_localdiff"))
        .args(args)
        .output()
        .expect("run localdiff")
}

fn output_text(output: &Output) -> String {
    format!(
        "status={:?}\nstdout:\n{}\nstderr:\n{}",
        output.status,
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    )
}

fn wait_health(addr: SocketAddr) -> bool {
    for _ in 0..40 {
        if let Ok(mut stream) = TcpStream::connect_timeout(&addr, Duration::from_millis(100)) {
            let _ = stream.set_read_timeout(Some(Duration::from_millis(300)));
            let request = b"GET /healthz HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n\r\n";
            if stream.write_all(request).is_ok() {
                let mut buf = [0u8; 128];
                if let Ok(n) = stream.read(&mut buf) {
                    if String::from_utf8_lossy(&buf[..n]).starts_with("HTTP/1.1 200") {
                        return true;
                    }
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    false
}

struct StopGuard {
    config: PathBuf,
}

impl Drop for StopGuard {
    fn drop(&mut self) {
        let _ = Command::new(env!("CARGO_BIN_EXE_localdiff"))
            .arg("stop")
            .arg("--config")
            .arg(&self.config)
            .output();
    }
}

#[test]
fn daemon_lifecycle_pid_file_logs_and_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let port = free_port();
    let config_path = write_config(tmp.path(), port);
    let data_dir = tmp.path().join("data");
    let pid_path = data_dir.join("localdiff.pid");
    let log_path = data_dir.join("logs").join("localdiff.log");
    let config_arg = config_path.to_string_lossy().to_string();
    let _guard = StopGuard {
        config: config_path.clone(),
    };

    // Fresh workspace: stopped and stop is a no-op.
    let output = run_cli(&["status", "--config", &config_arg]);
    assert_eq!(output.status.code(), Some(1), "{}", output_text(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("stopped"));
    let output = run_cli(&["stop", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("not running"));

    // Start daemon.
    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    let stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        stdout.contains("localdiff daemon started (pid "),
        "{stdout}"
    );
    assert!(
        pid_path.exists(),
        "PID file missing at {}",
        pid_path.display()
    );
    assert!(
        log_path.exists(),
        "log file missing at {}",
        log_path.display()
    );
    let pid1: u32 = std::fs::read_to_string(&pid_path)
        .expect("read pid")
        .trim()
        .parse()
        .expect("parse pid");
    assert!(wait_health(format!("127.0.0.1:{port}").parse().unwrap()));

    // Status reports the running daemon.
    let output = run_cli(&["status", "--config", &config_arg]);
    assert_eq!(output.status.code(), Some(0), "{}", output_text(&output));
    let status_stdout = String::from_utf8_lossy(&output.stdout);
    assert!(
        status_stdout.contains(&format!("running (pid {pid1})")),
        "{status_stdout}"
    );

    // Logs include startup output.
    let output = run_cli(&["logs", "--lines", "50", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        String::from_utf8_lossy(&output.stdout).contains("localdiff starting"),
        "{}",
        output_text(&output)
    );

    // A second start is rejected by the PID lock.
    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("already running"), "{stderr}");

    // Restart replaces the daemon with a new PID.
    let output = run_cli(&["restart", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    let pid2: u32 = std::fs::read_to_string(&pid_path)
        .expect("read pid2")
        .trim()
        .parse()
        .expect("parse pid2");
    assert_ne!(pid1, pid2, "restart should start a new process");
    assert!(wait_health(format!("127.0.0.1:{port}").parse().unwrap()));

    // Stop removes the PID file and revives the process slot.
    let output = run_cli(&["stop", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(!pid_path.exists(), "PID file should be removed on stop");
    let output = run_cli(&["status", "--config", &config_arg]);
    assert_eq!(output.status.code(), Some(1), "{}", output_text(&output));
    let output = run_cli(&["stop", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("not running"));
}

#[test]
fn foreground_serve_still_works_without_pid_file() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let port = free_port();
    let config_path = write_config(tmp.path(), port);
    let data_dir = tmp.path().join("data");
    let config_arg = config_path.to_string_lossy().to_string();

    let mut child = Command::new(env!("CARGO_BIN_EXE_localdiff"))
        .arg("serve")
        .arg("--config")
        .arg(&config_arg)
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::piped())
        .spawn()
        .expect("spawn foreground server");
    let addr: SocketAddr = format!("127.0.0.1:{port}").parse().unwrap();
    assert!(
        wait_health(addr),
        "foreground server did not become healthy"
    );
    assert!(
        !data_dir.join("localdiff.pid").exists(),
        "foreground serve must not create a daemon PID file"
    );

    unsafe {
        libc::kill(child.id() as i32, libc::SIGTERM);
    }
    let mut status = None;
    for _ in 0..100 {
        if let Some(exited) = child.try_wait().expect("wait foreground server") {
            status = Some(exited);
            break;
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let status = status.expect("foreground server did not exit on SIGTERM");
    assert!(
        status.success(),
        "foreground server exited with {status}; stderr: {}",
        child
            .stderr
            .take()
            .map(|mut pipe| {
                let mut text = String::new();
                let _ = pipe.read_to_string(&mut text);
                text
            })
            .unwrap_or_default()
    );
}

#[test]
fn non_loopback_bind_without_auth_is_rejected_without_orphan() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let port = free_port();
    let config_path = write_config_with_bind(tmp.path(), &format!("0.0.0.0:{port}"), &[]);
    let config_arg = config_path.to_string_lossy().to_string();
    let pid_path = tmp.path().join("data").join("localdiff.pid");
    let log_path = tmp.path().join("data").join("logs").join("localdiff.log");

    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("loopback"), "{stderr}");
    assert!(stderr.contains("auth_token"), "{stderr}");
    assert!(
        !pid_path.exists(),
        "rejected start must not leave a PID file"
    );
    assert!(
        !log_path.exists(),
        "rejected start must not create a daemon log"
    );

    let output = run_cli(&["serve", "--config", &config_arg]);
    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("loopback"), "{stderr}");
    assert!(stderr.contains("auth_token"), "{stderr}");
}

#[test]
fn start_rejects_unprobeable_bind_without_orphan() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let config_path = write_config(tmp.path(), 0);
    let config_arg = config_path.to_string_lossy().to_string();
    let pid_path = tmp.path().join("data").join("localdiff.pid");

    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(!output.status.success(), "{}", output_text(&output));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.contains("fixed port"), "{stderr}");
    assert!(
        !pid_path.exists(),
        "invalid start must not leave a PID file"
    );
    let output = run_cli(&["status", "--config", &config_arg]);
    assert_eq!(output.status.code(), Some(1), "{}", output_text(&output));
    assert!(String::from_utf8_lossy(&output.stdout).contains("stopped"));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stop_is_bounded_with_open_streaming_rpc() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let port = free_port();
    let config_path = write_config_with_args(tmp.path(), port, &["--load-delay-ms", "20000"]);
    let config_arg = config_path.to_string_lossy().to_string();
    let _guard = StopGuard {
        config: config_path.clone(),
    };

    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));

    let uri: connectrpc::http::Uri = format!("http://127.0.0.1:{port}").parse().unwrap();
    let models = ModelsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));
    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: "fake-image".to_string(),
            ..Default::default()
        })
        .await
        .expect("PrepareModel stream");
    let event = tokio::time::timeout(Duration::from_secs(5), stream.message::<ModelEvent>())
        .await
        .expect("PrepareModel first event timed out")
        .expect("PrepareModel message")
        .expect("PrepareModel event")
        .to_owned_message();
    assert_eq!(event.state, "loading");

    let stop_config = config_arg.clone();
    let stop_started = std::time::Instant::now();
    let output =
        tokio::task::spawn_blocking(move || run_cli(&["stop", "--config", stop_config.as_str()]))
            .await
            .expect("stop task join");
    let elapsed = stop_started.elapsed();
    assert!(output.status.success(), "{}", output_text(&output));
    assert!(
        elapsed < Duration::from_secs(12),
        "stop with open streaming RPC took {elapsed:?} (expected server shutdown timeout ~5 s)"
    );
    drop(stream);

    let output = run_cli(&["status", "--config", &config_arg]);
    assert_eq!(output.status.code(), Some(1), "{}", output_text(&output));
}

async fn raw_get(port: u16, path: &str) -> (u16, String) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", port))
        .await
        .expect("connect daemon");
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completed_artifact_survives_daemon_restart() {
    let tmp = tempfile::tempdir().expect("tempdir");
    let port = free_port();
    let config_path = write_config(tmp.path(), port);
    let config_arg = config_path.to_string_lossy().to_string();
    let _guard = StopGuard {
        config: config_path.clone(),
    };

    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    let uri: connectrpc::http::Uri = format!("http://127.0.0.1:{port}").parse().unwrap();
    let jobs = JobsClient::new(HttpClient::plaintext(), ClientConfig::new(uri));

    let submitted = jobs
        .submit_job(SubmitJobRequest {
            spec: MessageField::some(JobSpec {
                model_key: "fake-image".to_string(),
                mode: Mode::IMAGE.into(),
                prompt: "persistent artifact".to_string(),
                steps: Some(1),
                ..Default::default()
            }),
            ..Default::default()
        })
        .await
        .expect("submit job");
    let job_id = submitted.into_owned().job_id;
    let mut watch = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.clone(),
            ..Default::default()
        })
        .await
        .expect("watch job");
    let mut artifact_url = None;
    while let Some(message) = watch.message::<JobEvent>().await.expect("watch message") {
        let event = message.to_owned_message();
        if let Some(Kind::Finished(finished)) = event.kind {
            assert_eq!(finished.status.as_known(), Some(JobStatus::DONE));
            let artifact = finished.artifact.as_option().expect("artifact");
            artifact_url = Some(artifact.url.clone());
            break;
        }
    }
    let artifact_url = artifact_url.expect("artifact url");
    let (status, body) = raw_get(port, &artifact_url).await;
    assert_eq!(status, 200, "pre-restart media request failed: {body}");
    assert!(body.contains("FAKE-ARTIFACT"));

    let output = run_cli(&["stop", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
    let output = run_cli(&["start", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));

    let (status, body) = raw_get(port, &artifact_url).await;
    assert_eq!(
        status, 200,
        "completed artifact should resolve from events.jsonl after restart: {body}"
    );
    assert!(body.contains("FAKE-ARTIFACT"));

    let restarted_jobs = JobsClient::new(
        HttpClient::plaintext(),
        ClientConfig::new(
            format!("http://127.0.0.1:{port}")
                .parse::<connectrpc::http::Uri>()
                .unwrap(),
        ),
    );
    let listed = restarted_jobs
        .list_jobs(ListJobsRequest::default())
        .await
        .expect("list jobs after restart")
        .into_owned()
        .jobs;
    let summary = listed
        .iter()
        .find(|job| job.job_id == job_id)
        .expect("restarted daemon must list historical job");
    assert_eq!(summary.status.as_known(), Some(JobStatus::DONE));
    assert_eq!(summary.source, "api");
    assert!(summary.created_at_ms > 0);
    assert!(summary.finished_at_ms >= summary.created_at_ms);
    assert_eq!(
        summary.artifact.as_option().expect("artifact").url,
        artifact_url
    );

    let output = run_cli(&["stop", "--config", &config_arg]);
    assert!(output.status.success(), "{}", output_text(&output));
}
