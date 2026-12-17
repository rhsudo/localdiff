mod common;

use std::net::SocketAddr;
use std::time::Duration;

use base64::Engine as _;
use common::{TestStack, config_with, fake_runner, model_with};
use localdiff::config::{Config, ModelConfig};
use serde_json::{Value, json};

const TOKEN: &str = "mcp-secret-token";

fn fake_model(mode: &str, scenario: &str, params: &[(&str, f64, f64, f64)]) -> ModelConfig {
    model_with(&[mode], fake_runner(scenario, &[]), 0.1, params)
}

fn mcp_config() -> Config {
    config_with(vec![
        (
            "fake-image",
            fake_model("image", "normal", &[("steps", 1.0, 5.0, 3.0)]),
        ),
        (
            "fake-edit",
            fake_model("edit", "normal", &[("steps", 1.0, 5.0, 3.0)]),
        ),
        (
            "fake-video",
            fake_model("video", "normal", &[("steps", 1.0, 5.0, 3.0)]),
        ),
        ("fake-audio", fake_model("audio", "normal", &[])),
        (
            "fake-upscale",
            fake_model("upscale", "normal", &[("upscale_factor", 1.0, 4.0, 2.0)]),
        ),
    ])
}

#[derive(Debug)]
struct HttpResp {
    status: u16,
    headers: Vec<(String, String)>,
    body: String,
}

impl HttpResp {
    fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(key, _)| key.eq_ignore_ascii_case(name))
            .map(|(_, value)| value.as_str())
    }
}

async fn http_request(
    addr: SocketAddr,
    method: &str,
    path: &str,
    headers: &[(&str, &str)],
    body: Option<&str>,
) -> HttpResp {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let mut stream = tokio::net::TcpStream::connect(addr)
        .await
        .expect("connect actix test server");
    let mut request =
        format!("{method} {path} HTTP/1.1\r\nHost: localhost\r\nConnection: close\r\n");
    for (name, value) in headers {
        request.push_str(&format!("{name}: {value}\r\n"));
    }
    if let Some(body) = body {
        request.push_str(&format!("content-length: {}\r\n", body.len()));
    }
    request.push_str("\r\n");
    if let Some(body) = body {
        request.push_str(body);
    }
    stream
        .write_all(request.as_bytes())
        .await
        .expect("write request");
    let mut buf = Vec::new();
    stream.read_to_end(&mut buf).await.expect("read response");
    let text = String::from_utf8_lossy(&buf).to_string();
    let (head, body) = text.split_once("\r\n\r\n").unwrap_or((&text, ""));
    let status = head
        .lines()
        .next()
        .and_then(|line| line.split_whitespace().nth(1))
        .and_then(|value| value.parse().ok())
        .unwrap_or(0);
    let headers = head
        .lines()
        .skip(1)
        .filter_map(|line| line.split_once(':'))
        .map(|(key, value)| (key.trim().to_ascii_lowercase(), value.trim().to_string()))
        .collect();
    HttpResp {
        status,
        headers,
        body: body.to_string(),
    }
}

async fn post_json(addr: SocketAddr, payload: &Value, headers: &[(&str, &str)]) -> HttpResp {
    let body = serde_json::to_string(payload).expect("serialize request");
    let mut all_headers = vec![("content-type", "application/json")];
    for (name, value) in headers {
        if !name.eq_ignore_ascii_case("content-type") {
            all_headers.push((name, value));
        }
    }
    http_request(addr, "POST", "/mcp", &all_headers, Some(&body)).await
}

async fn mcp_post(stack: &TestStack, payload: &Value) -> HttpResp {
    post_json(stack.addr, payload, &[]).await
}

async fn rpc_request(stack: &TestStack, id: i64, method: &str, params: Value) -> HttpResp {
    mcp_post(
        stack,
        &json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        }),
    )
    .await
}

fn parse_rpc_body(resp: &HttpResp) -> Value {
    serde_json::from_str(&resp.body)
        .unwrap_or_else(|err| panic!("invalid JSON-RPC body ({err}): {}", resp.body))
}

fn parse_tool_result(resp: &HttpResp) -> Result<Value, (bool, String)> {
    let rpc = parse_rpc_body(resp);
    let result = rpc
        .get("result")
        .unwrap_or_else(|| panic!("missing result in {rpc}"));
    let text = result["content"][0]["text"]
        .as_str()
        .unwrap_or_else(|| panic!("missing text content in {result}"));
    if result
        .get("isError")
        .and_then(Value::as_bool)
        .unwrap_or(false)
    {
        return Err((true, text.to_string()));
    }
    let value: Value = serde_json::from_str(text)
        .unwrap_or_else(|err| panic!("tool text is not JSON ({err}): {text}"));
    Ok(value)
}

async fn call_tool(stack: &TestStack, id: i64, name: &str, arguments: Value) -> HttpResp {
    rpc_request(
        stack,
        id,
        "tools/call",
        json!({"name": name, "arguments": arguments}),
    )
    .await
}

fn expect_tool_error(resp: &HttpResp) -> String {
    match parse_tool_result(resp) {
        Err((is_error, message)) => {
            assert!(is_error, "expected isError=true, got {message}");
            message
        }
        Ok(value) => panic!("expected tool error, got {value}"),
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_handshake_tools_list_sse_and_json_rpc_errors() {
    let stack = TestStack::start_config(mcp_config()).await;

    let init = post_json(
        stack.addr,
        &json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": {
                "protocolVersion": "2025-03-26",
                "capabilities": {},
                "clientInfo": {"name": "test", "version": "1"}
            }
        }),
        &[("accept", "application/json, text/event-stream")],
    )
    .await;
    assert_eq!(init.status, 200);
    assert_eq!(init.header("content-type"), Some("application/json"));
    assert!(init.header("access-control-allow-origin").is_none());
    let initialized = parse_rpc_body(&init);
    assert_eq!(initialized["id"], 1);
    assert_eq!(initialized["result"]["protocolVersion"], "2025-03-26");
    assert_eq!(initialized["result"]["serverInfo"]["name"], "localdiff");
    assert!(initialized["result"]["capabilities"]["tools"].is_object());

    let sse = post_json(
        stack.addr,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "initialize",
            "params": {"protocolVersion": "2025-06-18"}
        }),
        &[("accept", "text/event-stream")],
    )
    .await;
    assert_eq!(sse.status, 200);
    assert_eq!(sse.header("content-type"), Some("text/event-stream"));
    let sse_data = sse
        .body
        .strip_prefix("event: message\ndata: ")
        .expect("SSE event prefix");
    let sse_json: Value = serde_json::from_str(sse_data.trim()).expect("SSE JSON");
    assert_eq!(sse_json["result"]["protocolVersion"], "2025-06-18");

    let notification = post_json(
        stack.addr,
        &json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
        &[],
    )
    .await;
    assert_eq!(notification.status, 202);
    assert!(notification.body.is_empty());

    let batch = post_json(
        stack.addr,
        &json!([
            {"jsonrpc": "2.0", "id": 20, "method": "ping"},
            {"jsonrpc": "2.0", "method": "notifications/initialized"},
            {"jsonrpc": "2.0", "id": 21, "method": "ping"}
        ]),
        &[],
    )
    .await;
    assert_eq!(batch.status, 200);
    let batch_json = parse_rpc_body(&batch);
    let responses = batch_json.as_array().expect("batch response array");
    assert_eq!(responses.len(), 2);
    assert_eq!(responses[0]["id"], 20);
    assert_eq!(responses[0]["result"], json!({}));
    assert_eq!(responses[1]["id"], 21);
    assert_eq!(responses[1]["result"], json!({}));

    let notification_batch = post_json(
        stack.addr,
        &json!([{"jsonrpc": "2.0", "method": "notifications/initialized"}]),
        &[],
    )
    .await;
    assert_eq!(notification_batch.status, 202);
    assert!(notification_batch.body.is_empty());

    let empty_batch = post_json(stack.addr, &json!([]), &[]).await;
    assert_eq!(empty_batch.status, 200);
    assert_eq!(parse_rpc_body(&empty_batch)["error"]["code"], -32600);

    let ping = rpc_request(&stack, 3, "ping", json!({})).await;
    assert_eq!(ping.status, 200);
    assert_eq!(parse_rpc_body(&ping)["result"], json!({}));

    let tools = rpc_request(&stack, 4, "tools/list", json!({})).await;
    let tools_json = parse_rpc_body(&tools);
    let listed = tools_json["result"]["tools"]
        .as_array()
        .expect("tools array");
    let names: Vec<&str> = listed
        .iter()
        .map(|tool| tool["name"].as_str().expect("tool name"))
        .collect();
    for expected in [
        "list_models",
        "prepare_model",
        "unload_model",
        "generate_image",
        "edit_image",
        "generate_video",
        "generate_audio",
        "upscale_image",
        "get_job",
        "list_jobs",
        "cancel_job",
    ] {
        assert!(
            names.contains(&expected),
            "missing tool {expected}: {names:?}"
        );
    }
    for tool in listed {
        assert_eq!(tool["inputSchema"]["type"], "object");
    }

    let unknown_method = rpc_request(&stack, 5, "does/not/exist", json!({})).await;
    assert_eq!(parse_rpc_body(&unknown_method)["error"]["code"], -32601);

    let malformed = http_request(
        stack.addr,
        "POST",
        "/mcp",
        &[("content-type", "application/json")],
        Some("{not json"),
    )
    .await;
    assert_eq!(malformed.status, 200);
    assert_eq!(parse_rpc_body(&malformed)["error"]["code"], -32700);

    let bad_tool_params = rpc_request(&stack, 6, "tools/call", json!([])).await;
    assert_eq!(parse_rpc_body(&bad_tool_params)["error"]["code"], -32602);

    let unknown_tool = call_tool(&stack, 7, "not_a_tool", json!({})).await;
    assert_eq!(parse_rpc_body(&unknown_tool)["error"]["code"], -32602);

    let get = http_request(stack.addr, "GET", "/mcp", &[], None).await;
    assert_eq!(get.status, 405);
    assert!(
        get.header("allow")
            .is_some_and(|allow| allow.contains("POST"))
    );
    let delete = http_request(stack.addr, "DELETE", "/mcp", &[], None).await;
    assert_eq!(delete.status, 405);

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_auth_rejects_missing_and_bad_credentials_and_accepts_bearer_and_cookie() {
    let mut config = mcp_config();
    config.server.auth_token = Some(TOKEN.to_string());
    let stack = TestStack::start_config(config).await;
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});

    let unauth = post_json(stack.addr, &ping, &[]).await;
    assert_eq!(unauth.status, 401);
    assert!(unauth.body.contains("unauthenticated"));

    let bad = post_json(
        stack.addr,
        &ping,
        &[("authorization", "Bearer wrong-token")],
    )
    .await;
    assert_eq!(bad.status, 401);
    let bad_cookie = post_json(stack.addr, &ping, &[("cookie", "localdiff_token=wrong")]).await;
    assert_eq!(bad_cookie.status, 401);

    let bearer = post_json(
        stack.addr,
        &ping,
        &[("authorization", &format!("Bearer {TOKEN}"))],
    )
    .await;
    assert_eq!(bearer.status, 200);
    assert_eq!(parse_rpc_body(&bearer)["result"], json!({}));

    let cookie = post_json(
        stack.addr,
        &ping,
        &[("cookie", &format!("localdiff_token={TOKEN}"))],
    )
    .await;
    assert_eq!(cookie.status, 200);
    assert_eq!(parse_rpc_body(&cookie)["result"], json!({}));

    let auth_headers = [("authorization", format!("Bearer {TOKEN}"))];
    let auth_refs = [("authorization", auth_headers[0].1.as_str())];
    let generate = post_json(
        stack.addr,
        &json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/call",
            "params": {
                "name": "generate_image",
                "arguments": {"prompt": "auth job", "steps": 1}
            }
        }),
        &auth_refs,
    )
    .await;
    let metadata = parse_tool_result(&generate).expect("authenticated generate");
    let artifact_url = metadata["artifact_url"].as_str().expect("artifact url");
    assert!(
        artifact_url.starts_with(&format!(
            "/media/{}/output.png?token=",
            metadata["job_id"].as_str().unwrap()
        )),
        "expected signed media URL, got {artifact_url}"
    );
    let media = http_request(stack.addr, "GET", artifact_url, &[], None).await;
    assert_eq!(media.status, 200);
    assert!(media.body.contains("FAKE-ARTIFACT"));

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_generate_image_wait_metadata_models_and_job_tools() {
    let stack = TestStack::start_config(mcp_config()).await;

    let models = call_tool(&stack, 1, "list_models", json!({})).await;
    let models_json = parse_tool_result(&models).expect("list_models");
    let image_model = models_json["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["key"] == "fake-image")
        .expect("fake-image model");
    assert_eq!(image_model["modes"], json!(["image"]));
    assert_eq!(image_model["state"], "not_loaded");

    let generated = call_tool(
        &stack,
        2,
        "generate_image",
        json!({"prompt": "a red apple", "steps": 1}),
    )
    .await;
    let metadata = parse_tool_result(&generated).expect("generate_image result");
    let job_id = metadata["job_id"].as_str().expect("job_id").to_string();
    assert_eq!(metadata["model_key"], "fake-image");
    assert_eq!(metadata["mode"], "image");
    assert_eq!(metadata["status"], "done");
    assert_eq!(metadata["source"], "mcp");
    assert_eq!(metadata["width"], 512);
    assert_eq!(metadata["height"], 512);
    assert_eq!(metadata["bytes"], 13);
    assert_eq!(metadata["mime_type"], "image/png");
    assert_eq!(
        metadata["artifact_url"],
        format!("/media/{job_id}/output.png")
    );
    let artifact_path = metadata["artifact_path"].as_str().expect("artifact_path");
    assert!(std::path::Path::new(artifact_path).is_file());
    assert!(artifact_path.ends_with(&format!("jobs/{job_id}/output.png")));

    let got = call_tool(&stack, 3, "get_job", json!({"job_id": job_id})).await;
    let got_json = parse_tool_result(&got).expect("get_job");
    assert_eq!(got_json["job_id"], job_id);
    assert_eq!(got_json["status"], "done");
    assert_eq!(got_json["source"], "mcp");

    let listed = call_tool(&stack, 4, "list_jobs", json!({})).await;
    let listed_json = parse_tool_result(&listed).expect("list_jobs");
    assert_eq!(listed_json["count"], 1);
    assert_eq!(listed_json["jobs"][0]["job_id"], job_id);

    let prepare = call_tool(
        &stack,
        5,
        "prepare_model",
        json!({"model_key": "fake-image"}),
    )
    .await;
    let prepared = parse_tool_result(&prepare).expect("prepare_model");
    assert_eq!(prepared["model_key"], "fake-image");
    assert_eq!(prepared["state"], "ready");

    let unload = call_tool(
        &stack,
        6,
        "unload_model",
        json!({"model_key": "fake-image"}),
    )
    .await;
    let unloaded = parse_tool_result(&unload).expect("unload_model");
    assert_eq!(unloaded["state"], "not_loaded");
    let models_after = call_tool(&stack, 7, "list_models", json!({})).await;
    let models_after_json = parse_tool_result(&models_after).expect("list_models after unload");
    let image_model = models_after_json["models"]
        .as_array()
        .unwrap()
        .iter()
        .find(|model| model["key"] == "fake-image")
        .unwrap();
    assert_eq!(image_model["state"], "not_loaded");

    let unknown_model = call_tool(
        &stack,
        8,
        "generate_image",
        json!({"prompt": "x", "model_key": "missing"}),
    )
    .await;
    let message = expect_tool_error(&unknown_model);
    assert!(
        message.contains("unknown model"),
        "unexpected message: {message}"
    );

    let bad_steps = call_tool(
        &stack,
        9,
        "generate_image",
        json!({"prompt": "x", "model_key": "fake-image", "steps": 99}),
    )
    .await;
    let message = expect_tool_error(&bad_steps);
    assert!(message.contains("steps"), "unexpected message: {message}");

    let missing_prompt = call_tool(&stack, 10, "generate_image", json!({})).await;
    let message = expect_tool_error(&missing_prompt);
    assert!(message.contains("prompt"), "unexpected message: {message}");

    let unsupported_mode = call_tool(
        &stack,
        11,
        "generate_video",
        json!({"prompt": "x", "model_key": "fake-image"}),
    )
    .await;
    let message = expect_tool_error(&unsupported_mode);
    assert!(
        message.contains("mode video"),
        "unexpected message: {message}"
    );

    let missing_job = call_tool(&stack, 12, "get_job", json!({"job_id": "missing"})).await;
    let message = expect_tool_error(&missing_job);
    assert!(
        message.contains("unknown job"),
        "unexpected message: {message}"
    );

    let video = call_tool(
        &stack,
        13,
        "generate_video",
        json!({"prompt": "a cat video", "frames": 17, "steps": 1}),
    )
    .await;
    let video_meta = parse_tool_result(&video).expect("generate_video result");
    assert_eq!(video_meta["model_key"], "fake-video");
    assert_eq!(video_meta["mode"], "video");
    assert_eq!(video_meta["status"], "done");

    let audio = call_tool(
        &stack,
        14,
        "generate_audio",
        json!({
            "prompt": "indie ballad",
            "bpm": 120,
            "keyscale": "D major",
            "timesignature": "3/4",
            "vocal_language": "es"
        }),
    )
    .await;
    let audio_meta = parse_tool_result(&audio).expect("generate_audio result");
    assert_eq!(audio_meta["model_key"], "fake-audio");
    assert_eq!(audio_meta["mode"], "audio");
    assert_eq!(audio_meta["status"], "done");
    assert_eq!(audio_meta["spec"]["bpm"], 120);
    assert_eq!(audio_meta["spec"]["keyscale"], "D major");
    assert_eq!(audio_meta["spec"]["timesignature"], "3/4");
    assert_eq!(audio_meta["spec"]["vocalLanguage"], "es");

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_async_generation_get_job_and_cancel() {
    let config = config_with(vec![(
        "fake-image",
        fake_model("image", "hang", &[("steps", 1.0, 5.0, 3.0)]),
    )]);
    let stack = TestStack::start_config(config).await;

    let async_response = call_tool(
        &stack,
        1,
        "generate_image",
        json!({"prompt": "hang", "async": true}),
    )
    .await;
    let metadata = parse_tool_result(&async_response).expect("async generate");
    assert_eq!(metadata["source"], "mcp");
    let job_ids = metadata["job_ids"].as_array().expect("job_ids");
    assert_eq!(job_ids.len(), 1);
    let job_id = job_ids[0].as_str().unwrap().to_string();
    assert_eq!(metadata["job_id"], job_id);

    let mut status = None;
    for _ in 0..50 {
        let got = call_tool(&stack, 2, "get_job", json!({"job_id": job_id})).await;
        let summary = parse_tool_result(&got).expect("get_job");
        status = summary["status"].as_str().map(str::to_string);
        if matches!(
            status.as_deref(),
            Some("running" | "loading_model" | "queued")
        ) {
            break;
        }
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
    assert!(
        matches!(
            status.as_deref(),
            Some("running" | "loading_model" | "queued")
        ),
        "unexpected active status: {status:?}"
    );

    let cancelled = call_tool(&stack, 3, "cancel_job", json!({"job_id": job_id})).await;
    let cancelled_json = parse_tool_result(&cancelled).expect("cancel_job");
    assert_eq!(cancelled_json["status"], "cancelled");

    let got = call_tool(&stack, 4, "get_job", json!({"job_id": job_id})).await;
    let summary = parse_tool_result(&got).expect("get_job after cancel");
    assert_eq!(summary["status"], "cancelled");

    let unknown = call_tool(&stack, 5, "cancel_job", json!({"job_id": "missing"})).await;
    let message = expect_tool_error(&unknown);
    assert!(
        message.contains("unknown job"),
        "unexpected message: {message}"
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_edit_multi_image_upscale_url_rejection_and_upload_budget() {
    let mut config = config_with(vec![
        (
            "fake-edit",
            fake_model("edit", "normal", &[("steps", 1.0, 5.0, 3.0)]),
        ),
        (
            "fake-upscale",
            fake_model("upscale", "normal", &[("upscale_factor", 1.0, 4.0, 2.0)]),
        ),
    ]);
    config.server.max_upload_mb = 1;
    let stack = TestStack::start_config(config).await;

    let first_png = b"\x89PNG\r\n\x1a\nfirst".to_vec();
    let second_jpeg = vec![0xff, 0xd8, 0xff, 0xe0, 1, 2, 3];
    let data_url = format!(
        "data:image/png;base64,{}",
        base64::engine::general_purpose::STANDARD.encode(&first_png)
    );
    let second_b64 = base64::engine::general_purpose::STANDARD.encode(&second_jpeg);
    let edited = call_tool(
        &stack,
        1,
        "edit_image",
        json!({"prompt": "combine them", "images": [data_url, second_b64]}),
    )
    .await;
    let metadata = parse_tool_result(&edited).expect("edit_image result");
    let job_id = metadata["job_id"].as_str().unwrap().to_string();
    assert_eq!(metadata["model_key"], "fake-edit");
    assert_eq!(metadata["mode"], "edit");
    assert_eq!(metadata["status"], "done");
    assert_eq!(metadata["source"], "mcp");
    let job_dir = stack.data_dir().join("jobs").join(&job_id);
    assert_eq!(
        std::fs::read(job_dir.join("input_image_1.png")).unwrap(),
        first_png
    );
    assert_eq!(
        std::fs::read(job_dir.join("input_image_2.jpg")).unwrap(),
        second_jpeg
    );
    let inputs = metadata["input_artifacts"]
        .as_array()
        .expect("input_artifacts");
    assert_eq!(inputs.len(), 2);
    assert_eq!(
        inputs[0]["url"],
        format!("/media/{job_id}/input_image_1.png")
    );
    assert_eq!(
        inputs[1]["url"],
        format!("/media/{job_id}/input_image_2.jpg")
    );
    let (status, headers, body) = {
        let resp = http_request(
            stack.addr,
            "GET",
            &format!("/media/{job_id}/input_image_2.jpg"),
            &[],
            None,
        )
        .await;
        (resp.status, resp.headers, resp.body)
    };
    assert_eq!(status, 200, "{body}");
    assert!(
        headers
            .iter()
            .any(|(key, value)| key == "content-type" && value == "image/jpeg")
    );

    let upscale_png = b"\x89PNG\r\n\x1a\nupscale".to_vec();
    let upscale = call_tool(
        &stack,
        2,
        "upscale_image",
        json!({
            "image": base64::engine::general_purpose::STANDARD.encode(&upscale_png),
            "upscale_factor": 2
        }),
    )
    .await;
    let upscale_meta = parse_tool_result(&upscale).expect("upscale_image result");
    let upscale_id = upscale_meta["job_id"].as_str().unwrap().to_string();
    assert_eq!(upscale_meta["model_key"], "fake-upscale");
    assert_eq!(upscale_meta["mode"], "upscale");
    assert_eq!(upscale_meta["status"], "done");
    assert_eq!(
        std::fs::read(
            stack
                .data_dir()
                .join("jobs")
                .join(&upscale_id)
                .join("input_image_1.png")
        )
        .unwrap(),
        upscale_png
    );

    let remote_url = call_tool(
        &stack,
        3,
        "edit_image",
        json!({"prompt": "x", "images": ["https://example.com/a.png"]}),
    )
    .await;
    let message = expect_tool_error(&remote_url);
    assert!(
        message.contains("remote image URLs"),
        "unexpected message: {message}"
    );

    let missing_image = call_tool(&stack, 4, "edit_image", json!({"prompt": "x"})).await;
    let message = expect_tool_error(&missing_image);
    assert!(
        message.contains("at least one image"),
        "unexpected message: {message}"
    );

    let bad_base64 = call_tool(
        &stack,
        5,
        "edit_image",
        json!({"prompt": "x", "images": ["not base64!!"]}),
    )
    .await;
    let message = expect_tool_error(&bad_base64);
    assert!(
        message.contains("invalid base64"),
        "unexpected message: {message}"
    );

    let oversized = vec![0u8; 1024 * 1024 + 1];
    let oversized_b64 = base64::engine::general_purpose::STANDARD.encode(&oversized);
    let too_big = call_tool(
        &stack,
        6,
        "edit_image",
        json!({"prompt": "x", "images": [oversized_b64]}),
    )
    .await;
    let message = expect_tool_error(&too_big);
    assert!(
        message.contains("upload budget"),
        "unexpected message: {message}"
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_defaults_model_override_and_reference_limits() {
    let mut default_model = fake_model("image", "normal", &[("steps", 1.0, 5.0, 3.0)]);
    default_model.modes = vec!["image".to_string(), "edit".to_string()];
    default_model.default_for = vec!["image".to_string(), "edit".to_string()];
    default_model.max_input_images = Some(2);
    let mut one_ref_edit = fake_model("edit", "normal", &[("steps", 1.0, 5.0, 3.0)]);
    one_ref_edit.max_input_images = Some(1);
    let config = config_with(vec![
        (
            "alpha-image",
            fake_model("image", "normal", &[("steps", 1.0, 5.0, 3.0)]),
        ),
        ("beta-one-ref", one_ref_edit),
        ("zeta-default", default_model),
    ]);
    let stack = TestStack::start_config(config).await;

    let models = call_tool(&stack, 1, "list_models", json!({})).await;
    let models_json = parse_tool_result(&models).expect("list_models");
    let models = models_json["models"].as_array().unwrap();
    let zeta = models
        .iter()
        .find(|model| model["key"] == "zeta-default")
        .expect("zeta-default model");
    assert_eq!(zeta["default_modes"], json!(["image", "edit"]));
    assert_eq!(zeta["max_input_images"], json!(2));
    let beta = models
        .iter()
        .find(|model| model["key"] == "beta-one-ref")
        .expect("beta-one-ref model");
    assert_eq!(beta["default_modes"], json!([]));
    assert_eq!(beta["max_input_images"], json!(1));
    let alpha = models
        .iter()
        .find(|model| model["key"] == "alpha-image")
        .expect("alpha-image model");
    assert_eq!(alpha["default_modes"], json!([]));
    assert!(alpha["max_input_images"].is_null());

    let generated = call_tool(
        &stack,
        2,
        "generate_image",
        json!({"prompt": "uses configured default"}),
    )
    .await;
    let generated_meta = parse_tool_result(&generated).expect("default generate_image");
    assert_eq!(generated_meta["model_key"], "zeta-default");
    assert_eq!(generated_meta["status"], "done");

    let overridden = call_tool(
        &stack,
        3,
        "generate_image",
        json!({"prompt": "uses explicit model", "model_key": "alpha-image"}),
    )
    .await;
    let overridden_meta = parse_tool_result(&overridden).expect("override generate_image");
    assert_eq!(overridden_meta["model_key"], "alpha-image");
    assert_eq!(overridden_meta["status"], "done");

    let reference = base64::engine::general_purpose::STANDARD.encode(b"\x89PNG\r\n\x1a\nref");
    let edited = call_tool(
        &stack,
        4,
        "edit_image",
        json!({"prompt": "two refs", "images": [reference, reference]}),
    )
    .await;
    let edited_meta = parse_tool_result(&edited).expect("default edit_image");
    assert_eq!(edited_meta["model_key"], "zeta-default");
    assert_eq!(edited_meta["status"], "done");
    assert_eq!(edited_meta["input_artifacts"].as_array().unwrap().len(), 2);

    let beta_edited = call_tool(
        &stack,
        5,
        "edit_image",
        json!({
            "prompt": "one ref override",
            "model_key": "beta-one-ref",
            "images": [reference]
        }),
    )
    .await;
    let beta_meta = parse_tool_result(&beta_edited).expect("beta edit_image");
    assert_eq!(beta_meta["model_key"], "beta-one-ref");
    assert_eq!(beta_meta["status"], "done");

    let default_too_many = call_tool(
        &stack,
        6,
        "edit_image",
        json!({"prompt": "three refs", "images": [reference, reference, reference]}),
    )
    .await;
    let message = expect_tool_error(&default_too_many);
    assert!(
        message.contains("model zeta-default accepts at most 2 reference images for edit, got 3"),
        "unexpected message: {message}"
    );

    let override_too_many = call_tool(
        &stack,
        7,
        "edit_image",
        json!({
            "prompt": "two refs on one-ref model",
            "model_key": "beta-one-ref",
            "images": [reference, reference]
        }),
    )
    .await;
    let message = expect_tool_error(&override_too_many);
    assert!(
        message.contains("model beta-one-ref accepts at most 1 reference images for edit, got 2"),
        "unexpected message: {message}"
    );

    let unsupported = call_tool(
        &stack,
        8,
        "edit_image",
        json!({
            "prompt": "unsupported edit",
            "model_key": "alpha-image",
            "images": [reference]
        }),
    )
    .await;
    let message = expect_tool_error(&unsupported);
    assert!(
        message.contains("model alpha-image does not support mode edit"),
        "unexpected message: {message}"
    );

    let listed = call_tool(&stack, 9, "list_jobs", json!({})).await;
    let listed_json = parse_tool_result(&listed).expect("list_jobs");
    assert_eq!(
        listed_json["count"], 4,
        "rejected edit calls must not submit jobs: {listed_json}"
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_variations_return_distinct_jobs_results_and_seeds() {
    let stack = TestStack::start_config(mcp_config()).await;

    let generated = call_tool(
        &stack,
        1,
        "generate_image",
        json!({"prompt": "variations", "variations": 3, "seed": 10}),
    )
    .await;
    let metadata = parse_tool_result(&generated).expect("variations result");
    let results = metadata["results"].as_array().expect("results array");
    assert_eq!(results.len(), 3);
    let job_ids = metadata["job_ids"].as_array().expect("job_ids");
    assert_eq!(job_ids.len(), 3);
    let mut ids = std::collections::HashSet::new();
    let mut seeds = Vec::new();
    for (index, result) in results.iter().enumerate() {
        let job_id = result["job_id"].as_str().unwrap();
        assert!(ids.insert(job_id.to_string()), "duplicate job id {job_id}");
        assert_eq!(result["status"], "done");
        assert_eq!(result["source"], "mcp");
        let seed = result["seed"].as_u64().expect("seed") as u32;
        assert_eq!(seed, 10 + index as u32);
        seeds.push(seed);
        assert_eq!(job_ids[index], job_id);
    }
    seeds.sort_unstable();
    assert_eq!(seeds, vec![10, 11, 12]);

    let async_variations = call_tool(
        &stack,
        2,
        "generate_image",
        json!({"prompt": "async variations", "variations": 2, "async": true}),
    )
    .await;
    let async_meta = parse_tool_result(&async_variations).expect("async variations");
    let async_ids = async_meta["job_ids"].as_array().expect("async job_ids");
    assert_eq!(async_ids.len(), 2);
    let mut async_seeds = Vec::new();
    for (index, job_id) in async_ids.iter().enumerate() {
        let got = call_tool(
            &stack,
            3 + index as i64,
            "get_job",
            json!({"job_id": job_id}),
        )
        .await;
        let summary = parse_tool_result(&got).expect("get async variation");
        let seed = summary["seed"].as_u64().expect("seed") as u32;
        assert!(!async_seeds.contains(&seed), "duplicate seed {seed}");
        async_seeds.push(seed);
    }

    let too_many = call_tool(
        &stack,
        10,
        "generate_image",
        json!({"prompt": "too many", "variations": 5}),
    )
    .await;
    let message = expect_tool_error(&too_many);
    assert!(
        message.contains("variations"),
        "unexpected message: {message}"
    );

    stack.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mcp_variation_submit_failure_cancels_and_reports_partial_job_ids() {
    let mut config = config_with(vec![(
        "fake-image",
        fake_model("image", "hang", &[("steps", 1.0, 5.0, 3.0)]),
    )]);
    config.server.max_queue = 1;
    let stack = TestStack::start_config(config).await;

    let failed = call_tool(
        &stack,
        1,
        "generate_image",
        json!({"prompt": "partial", "variations": 3, "async": true}),
    )
    .await;
    let message = expect_tool_error(&failed);
    assert!(
        message.contains("queue is full"),
        "unexpected message: {message}"
    );

    let listed = call_tool(&stack, 2, "list_jobs", json!({})).await;
    let listed_json = parse_tool_result(&listed).expect("list_jobs after partial failure");
    let jobs = listed_json["jobs"].as_array().expect("jobs");
    assert_eq!(jobs.len(), 2);
    for job in jobs {
        let job_id = job["job_id"].as_str().expect("job id");
        assert!(
            message.contains(job_id),
            "error message missing submitted job id {job_id}: {message}"
        );
        assert_eq!(
            job["status"], "cancelled",
            "job {job_id} should be cancelled: {job:?}"
        );
    }

    stack.shutdown().await;
}
