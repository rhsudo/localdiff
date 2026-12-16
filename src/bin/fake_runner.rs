use std::io::{self, BufRead, Write};
use std::time::Duration;

use serde_json::{Value, json};

fn emit(out: &mut io::Stdout, value: Value) {
    let line = serde_json::to_string(&value).expect("serialize fake runner event");
    writeln!(out, "{line}").expect("write fake runner stdout");
    out.flush().expect("flush fake runner stdout");
}

fn append_order(path: Option<&str>, line: &str) {
    if let Some(path) = path {
        use std::io::Write;
        if let Ok(mut file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }
}

fn run_job(
    out: &mut io::Stdout,
    job_id: &str,
    output_dir: &str,
    steps: u32,
    delay_ms: u64,
    order_file: Option<&str>,
) {
    append_order(order_file, &format!("start:{job_id}"));
    for step in 1..=steps {
        std::thread::sleep(Duration::from_millis(delay_ms));
        emit(
            out,
            json!({
                "type": "progress",
                "job_id": job_id,
                "stage": "denoise",
                "step": step,
                "total_steps": steps,
                "detail": format!("Step {step} of {steps}"),
                "fraction": step as f32 / steps as f32,
            }),
        );
    }

    let path = std::path::Path::new(output_dir).join("output.png");
    if let Err(err) = std::fs::write(&path, b"FAKE-ARTIFACT") {
        emit(
            out,
            json!({
                "type": "result",
                "job_id": job_id,
                "ok": false,
                "error": format!("failed to write artifact: {err}"),
            }),
        );
        return;
    }
    emit(
        out,
        json!({
            "type": "result",
            "job_id": job_id,
            "ok": true,
            "artifact": {
                "file": "output.png",
                "mime": "image/png",
                "width": 512,
                "height": 512,
                "duration_s": 0,
            },
        }),
    );
    append_order(order_file, &format!("end:{job_id}"));
}

fn main() {
    let mut scenario = "normal".to_string();
    let mut pid_file: Option<String> = None;
    let mut marker_file: Option<String> = None;
    let mut order_file: Option<String> = None;
    let mut load_delay_ms: Option<u64> = None;
    let mut slow_shutdown_ms: Option<u64> = None;
    let mut shutdown_marker: Option<String> = None;

    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--scenario" => {
                if let Some(value) = args.next() {
                    scenario = value;
                }
            }
            "--pid-file" => pid_file = args.next(),
            "--marker-file" => marker_file = args.next(),
            "--order-file" => order_file = args.next(),
            "--load-delay-ms" => {
                load_delay_ms = args.next().and_then(|value| value.parse().ok());
            }
            "--slow-shutdown-ms" => {
                slow_shutdown_ms = args.next().and_then(|value| value.parse().ok());
            }
            "--shutdown-marker" => shutdown_marker = args.next(),
            other => scenario = other.to_string(),
        }
    }

    if slow_shutdown_ms.is_some() {
        unsafe {
            libc::signal(libc::SIGTERM, libc::SIG_IGN);
        }
    }

    if let Some(path) = &pid_file {
        let _ = std::fs::write(path, format!("{}\n", std::process::id()));
    }

    let stdin = io::stdin();
    let mut stdout = io::stdout();

    for line in stdin.lock().lines() {
        let Ok(line) = line else {
            break;
        };
        let line = line.trim();
        if line.is_empty() {
            continue;
        }
        let Ok(command) = serde_json::from_str::<Value>(line) else {
            eprintln!("fake runner: invalid command: {line}");
            continue;
        };

        match command.get("cmd").and_then(Value::as_str).unwrap_or("") {
            "load" => {
                emit(
                    &mut stdout,
                    json!({"type": "load_progress", "part": "denoiser", "loaded": 50, "total": 100}),
                );
                emit(
                    &mut stdout,
                    json!({"type": "load_progress", "part": "text_encoder", "loaded": 100, "total": 100}),
                );
                if scenario == "loadfail" {
                    eprintln!("fake runner: simulated load failure");
                    std::process::exit(3);
                }
                if let Some(delay_ms) = load_delay_ms {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                emit(&mut stdout, json!({"type": "ready"}));
            }
            "generate" => {
                let job_id = command
                    .get("job_id")
                    .and_then(Value::as_str)
                    .unwrap_or("")
                    .to_string();
                let steps = command
                    .get("spec")
                    .and_then(|spec| spec.get("steps"))
                    .and_then(Value::as_u64)
                    .unwrap_or(3)
                    .clamp(1, 10) as u32;
                let output_dir = command
                    .get("output_dir")
                    .and_then(Value::as_str)
                    .unwrap_or(".")
                    .to_string();

                match scenario.as_str() {
                    "crash" => {
                        emit(
                            &mut stdout,
                            json!({
                                "type": "progress",
                                "job_id": job_id,
                                "stage": "denoise",
                                "step": 1,
                                "total_steps": steps,
                                "detail": "Step 1",
                                "fraction": 0.5,
                            }),
                        );
                        eprintln!("fake runner: crashing mid-job");
                        std::process::exit(2);
                    }
                    "crash-once" => {
                        let should_crash = match &marker_file {
                            Some(path) if std::path::Path::new(path).exists() => false,
                            Some(path) => {
                                let _ = std::fs::write(path, "crashed\n");
                                true
                            }
                            None => true,
                        };
                        if should_crash {
                            emit(
                                &mut stdout,
                                json!({
                                    "type": "progress",
                                    "job_id": job_id,
                                    "stage": "denoise",
                                    "step": 1,
                                    "total_steps": steps,
                                    "detail": "Step 1",
                                    "fraction": 0.5,
                                }),
                            );
                            eprintln!("fake runner: crashing mid-job");
                            std::process::exit(2);
                        }
                        run_job(
                            &mut stdout,
                            &job_id,
                            &output_dir,
                            steps,
                            10,
                            order_file.as_deref(),
                        );
                    }
                    "loadfail" => {
                        emit(
                            &mut stdout,
                            json!({
                                "type": "result",
                                "job_id": job_id,
                                "ok": false,
                                "error": "fake runner load failed",
                            }),
                        );
                    }
                    "error" => {
                        emit(
                            &mut stdout,
                            json!({
                                "type": "result",
                                "job_id": job_id,
                                "ok": false,
                                "error": "fake generation failed",
                            }),
                        );
                    }
                    "evil" => {
                        emit(
                            &mut stdout,
                            json!({
                                "type": "result",
                                "job_id": job_id,
                                "ok": true,
                                "artifact": {
                                    "file": "../evil.png",
                                    "mime": "image/png",
                                    "width": 64,
                                    "height": 64,
                                },
                            }),
                        );
                    }
                    "hang" => {
                        emit(
                            &mut stdout,
                            json!({
                                "type": "progress",
                                "job_id": job_id,
                                "stage": "denoise",
                                "step": 1,
                                "total_steps": 100,
                                "detail": "Hanging",
                                "fraction": 0.01,
                            }),
                        );
                        loop {
                            std::thread::sleep(Duration::from_secs(1));
                        }
                    }
                    "slow" => run_job(
                        &mut stdout,
                        &job_id,
                        &output_dir,
                        steps,
                        100,
                        order_file.as_deref(),
                    ),
                    _ => run_job(
                        &mut stdout,
                        &job_id,
                        &output_dir,
                        steps,
                        10,
                        order_file.as_deref(),
                    ),
                }
            }
            "shutdown" => {
                if let Some(path) = shutdown_marker.as_deref() {
                    let _ = std::fs::write(path, "shutdown\n");
                }
                if let Some(delay_ms) = slow_shutdown_ms {
                    std::thread::sleep(Duration::from_millis(delay_ms));
                }
                break;
            }
            other => eprintln!("fake runner: unknown command: {other}"),
        }
    }
}
