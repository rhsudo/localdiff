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

const FAKE_ARTIFACT: &[u8] = b"FAKE-ARTIFACT";
// Valid 64x64 RGB PNG used by UI/browser verification scenarios.
const TINY_PNG: &[u8] = &[
    137, 80, 78, 71, 13, 10, 26, 10, 0, 0, 0, 13, 73, 72, 68, 82, 0, 0, 0, 64, 0, 0, 0, 64, 8, 2,
    0, 0, 0, 37, 11, 230, 137, 0, 0, 0, 132, 73, 68, 65, 84, 120, 218, 237, 217, 49, 13, 192, 48,
    12, 4, 192, 160, 43, 136, 34, 9, 146, 206, 101, 80, 6, 97, 144, 165, 52, 74, 162, 4, 156, 201,
    234, 96, 245, 164, 159, 95, 190, 245, 221, 182, 62, 194, 236, 199, 12, 115, 95, 61, 204, 51,
    207, 48, 95, 247, 55, 0, 0, 0, 0, 128, 20, 160, 202, 161, 171, 126, 0, 0, 0, 0, 128, 28, 160,
    202, 161, 171, 126, 0, 0, 0, 0, 128, 28, 160, 202, 161, 171, 126, 0, 0, 0, 0, 128, 28, 192, 50,
    7, 0, 0, 0, 224, 63, 96, 153, 3, 0, 0, 0, 240, 31, 176, 204, 1, 0, 0, 0, 248, 15, 88, 230, 0,
    0, 0, 0, 126, 7, 120, 1, 187, 114, 41, 195, 251, 86, 151, 178, 0, 0, 0, 0, 73, 69, 78, 68, 174,
    66, 96, 130,
];

fn read_input_paths(command: &Value) -> Vec<String> {
    let mut paths = Vec::new();
    if let Some(values) = command.get("input_image_paths").and_then(Value::as_array) {
        for value in values {
            if let Some(path) = value.as_str() {
                if !path.is_empty() {
                    paths.push(path.to_string());
                }
            }
        }
    }
    if paths.is_empty() {
        if let Some(path) = command.get("input_image_path").and_then(Value::as_str) {
            if !path.is_empty() {
                paths.push(path.to_string());
            }
        }
    }
    paths
}

fn run_job(
    out: &mut io::Stdout,
    job_id: &str,
    output_dir: &str,
    steps: u32,
    delay_ms: u64,
    order_file: Option<&str>,
    artifact: &[u8],
    width: u32,
    height: u32,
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
    if let Err(err) = std::fs::write(&path, artifact) {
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
                "width": width,
                "height": height,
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
    let mut inputs_log: Option<String> = None;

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
            "--inputs-log" => inputs_log = args.next(),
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
                let input_image_paths = read_input_paths(&command);
                if let Some(path) = &inputs_log {
                    if let Ok(line) = serde_json::to_string(&json!({
                        "job_id": &job_id,
                        "input_image_paths": &input_image_paths,
                    })) {
                        append_order(Some(path), &line);
                    }
                }
                let invalid_input = input_image_paths.iter().find(|path| {
                    let candidate = std::path::Path::new(path);
                    candidate.components().count() != 1
                        || !std::path::Path::new(&output_dir).join(candidate).is_file()
                });
                if let Some(path) = invalid_input {
                    emit(
                        &mut stdout,
                        json!({
                            "type": "result",
                            "job_id": job_id,
                            "ok": false,
                            "error": format!("fake runner: missing or invalid input image: {path}"),
                        }),
                    );
                    continue;
                }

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
                            FAKE_ARTIFACT,
                            512,
                            512,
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
                        FAKE_ARTIFACT,
                        512,
                        512,
                    ),
                    "tiny-png" => run_job(
                        &mut stdout,
                        &job_id,
                        &output_dir,
                        steps,
                        10,
                        order_file.as_deref(),
                        TINY_PNG,
                        64,
                        64,
                    ),
                    _ => run_job(
                        &mut stdout,
                        &job_id,
                        &output_dir,
                        steps,
                        10,
                        order_file.as_deref(),
                        FAKE_ARTIFACT,
                        512,
                        512,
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
