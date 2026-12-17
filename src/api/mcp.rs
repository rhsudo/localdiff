use std::collections::HashSet;
use std::path::Path;
use std::time::Duration;

use actix_web::http::Method;
use actix_web::http::header::{ACCEPT, ALLOW};
use actix_web::{HttpRequest, HttpResponse, web};
use base64::Engine as _;
use futures_util::StreamExt;
use ractor::{ActorRef, call_t};
use serde_json::{Map, Value, json};
use tokio::sync::broadcast;

use crate::actors::job_supervisor::{JobSupervisorMsg, WatchStart};
use crate::actors::model_supervisor::{ModelState, ModelSupervisorMsg, PrepareOutcome};
use crate::api::auth;
use crate::config::Config;
use crate::http::AppState;
use crate::proto::localdiff::v1::job_event::Kind;
use crate::proto::localdiff::v1::{JobSpec, JobStatus, JobSummary, Mode};

const DEFAULT_PROTOCOL_VERSION: &str = "2025-06-18";
const SUPPORTED_PROTOCOL_VERSIONS: [&str; 2] = ["2025-03-26", "2025-06-18"];
const DEFAULT_TIMEOUT_SECS: u64 = 1800;
const MAX_TIMEOUT_SECS: u64 = 24 * 60 * 60;

enum BodyError {
    TooLarge,
    Read(String),
}

enum MessageOutcome {
    Notification,
    Response(Value),
}

/// Payload budget for `/mcp`: base64 expansion is 4/3 of decoded bytes, plus JSON overhead.
pub fn payload_limit(config: &Config) -> usize {
    config
        .server
        .max_upload_mb
        .saturating_mul(1024 * 1024)
        .saturating_mul(2)
        .saturating_add(2 * 1024 * 1024)
}

pub async fn handle(
    req: HttpRequest,
    payload: web::Payload,
    state: web::Data<AppState>,
) -> HttpResponse {
    if req.method() != Method::POST {
        return HttpResponse::MethodNotAllowed()
            .insert_header((ALLOW, "POST"))
            .finish();
    }
    if !auth::is_api_authorized(&state.config, &req) {
        return auth::unauthorized_response();
    }

    let body = match read_body(payload, payload_limit(&state.config)).await {
        Ok(body) => body,
        Err(BodyError::TooLarge) => {
            return HttpResponse::PayloadTooLarge()
                .content_type("application/json")
                .body(
                    rpc_error(Value::Null, -32600, "Request payload exceeds the MCP limit")
                        .to_string(),
                );
        }
        Err(BodyError::Read(err)) => {
            return json_rpc_http_response(
                &req,
                rpc_error(
                    Value::Null,
                    -32700,
                    format!("Failed to read request: {err}"),
                ),
            );
        }
    };

    let value: Value = match serde_json::from_slice(&body) {
        Ok(value) => value,
        Err(_) => {
            return json_rpc_http_response(&req, rpc_error(Value::Null, -32700, "Parse error"));
        }
    };

    let response = match value {
        Value::Array(items) => handle_batch(items, &state).await,
        other => match handle_message(other, &state).await {
            MessageOutcome::Notification => None,
            MessageOutcome::Response(response) => Some(response),
        },
    };
    match response {
        None => HttpResponse::Accepted().finish(),
        Some(response) => json_rpc_http_response(&req, response),
    }
}

async fn handle_batch(items: Vec<Value>, state: &AppState) -> Option<Value> {
    if items.is_empty() {
        return Some(rpc_error(
            Value::Null,
            -32600,
            "Invalid Request: empty batch",
        ));
    }
    let mut responses = Vec::new();
    for item in items {
        if let MessageOutcome::Response(response) = handle_message(item, state).await {
            responses.push(response);
        }
    }
    if responses.is_empty() {
        None
    } else {
        Some(Value::Array(responses))
    }
}

async fn read_body(mut payload: web::Payload, limit: usize) -> Result<Vec<u8>, BodyError> {
    let mut body = Vec::new();
    while let Some(chunk) = payload.next().await {
        let chunk = chunk.map_err(|err| BodyError::Read(err.to_string()))?;
        if body.len().saturating_add(chunk.len()) > limit {
            return Err(BodyError::TooLarge);
        }
        body.extend_from_slice(&chunk);
    }
    Ok(body)
}

fn wants_sse(req: &HttpRequest) -> bool {
    let Some(accept) = req
        .headers()
        .get(ACCEPT)
        .and_then(|value| value.to_str().ok())
    else {
        return false;
    };
    let lower = accept.to_ascii_lowercase();
    let has_sse = lower
        .split(',')
        .any(|part| part.trim().starts_with("text/event-stream"));
    let has_json = lower
        .split(',')
        .any(|part| part.trim().starts_with("application/json"));
    has_sse && !has_json
}

fn json_rpc_http_response(req: &HttpRequest, payload: Value) -> HttpResponse {
    let body = serde_json::to_string(&payload).unwrap_or_else(|_| "{}".to_string());
    if wants_sse(req) {
        HttpResponse::Ok()
            .content_type("text/event-stream")
            .body(format!("event: message\ndata: {body}\n\n"))
    } else {
        HttpResponse::Ok()
            .content_type("application/json")
            .body(body)
    }
}

fn rpc_result(id: Value, result: Value) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": result})
}

fn rpc_error(id: Value, code: i32, message: impl Into<String>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": id,
        "error": {"code": code, "message": message.into()}
    })
}

async fn handle_message(value: Value, state: &AppState) -> MessageOutcome {
    let Some(message) = value.as_object() else {
        return MessageOutcome::Response(rpc_error(
            Value::Null,
            -32600,
            "Invalid Request: expected a JSON object",
        ));
    };

    let id = message.get("id").cloned();
    let method = message
        .get("method")
        .and_then(Value::as_str)
        .map(str::to_string);

    if id.is_none() {
        return MessageOutcome::Notification;
    }
    let id = id.unwrap_or(Value::Null);
    if message.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
        return MessageOutcome::Response(rpc_error(
            id,
            -32600,
            "Invalid Request: jsonrpc must be \"2.0\"",
        ));
    }
    let Some(method) = method else {
        return MessageOutcome::Response(rpc_error(id, -32600, "Invalid Request: missing method"));
    };
    if method.starts_with("notifications/") {
        return MessageOutcome::Notification;
    }

    let params = message.get("params").cloned().unwrap_or(Value::Null);
    match method.as_str() {
        "initialize" => {
            if !params.is_null() && !params.is_object() {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    "Invalid params: expected an object",
                ));
            }
            let requested = params
                .get("protocolVersion")
                .and_then(Value::as_str)
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let protocol_version = if SUPPORTED_PROTOCOL_VERSIONS.contains(&requested) {
                requested
            } else {
                DEFAULT_PROTOCOL_VERSION
            };
            MessageOutcome::Response(rpc_result(
                id,
                json!({
                    "protocolVersion": protocol_version,
                    "capabilities": {"tools": {}},
                    "serverInfo": {
                        "name": "localdiff",
                        "version": env!("CARGO_PKG_VERSION")
                    }
                }),
            ))
        }
        "ping" => {
            if !params.is_null() && !params.is_object() {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    "Invalid params: expected an object",
                ));
            }
            MessageOutcome::Response(rpc_result(id, json!({})))
        }
        "tools/list" => {
            if !params.is_null() && !params.is_object() {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    "Invalid params: expected an object",
                ));
            }
            MessageOutcome::Response(rpc_result(id, json!({"tools": tool_definitions()})))
        }
        "tools/call" => {
            let Some(params) = params.as_object() else {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    "Invalid params: expected an object",
                ));
            };
            let Some(name) = params.get("name").and_then(Value::as_str) else {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    "Invalid params: missing tool name",
                ));
            };
            let arguments = match params.get("arguments") {
                None | Some(Value::Null) => Value::Object(Map::new()),
                Some(Value::Object(_)) => params.get("arguments").cloned().unwrap_or_default(),
                Some(_) => {
                    return MessageOutcome::Response(rpc_error(
                        id,
                        -32602,
                        "Invalid params: arguments must be an object",
                    ));
                }
            };
            if !tool_names().contains(&name) {
                return MessageOutcome::Response(rpc_error(
                    id,
                    -32602,
                    format!("Unknown tool: {name}"),
                ));
            }
            let result = match call_tool(state, name, &arguments).await {
                Ok(value) => {
                    let text = serde_json::to_string(&value).unwrap_or_else(|_| "{}".to_string());
                    json!({"content": [{"type": "text", "text": text}]})
                }
                Err(message) => json!({
                    "content": [{"type": "text", "text": message}],
                    "isError": true
                }),
            };
            MessageOutcome::Response(rpc_result(id, result))
        }
        _ => MessageOutcome::Response(rpc_error(id, -32601, format!("Method not found: {method}"))),
    }
}

fn tool_names() -> Vec<&'static str> {
    vec![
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
    ]
}

fn schema(properties: Value, required: &[&str]) -> Value {
    let mut value = json!({"type": "object", "properties": properties});
    if !required.is_empty() {
        value["required"] = json!(required);
    }
    value
}

fn tool_definitions() -> Value {
    json!([
        {
            "name": "list_models",
            "description": "List configured localdiff models with their supported modes, parameter bounds, and load state.",
            "inputSchema": schema(json!({}), &[])
        },
        {
            "name": "prepare_model",
            "description": "Load a model into memory and wait until it is ready.",
            "inputSchema": schema(json!({
                "model_key": {"type": "string", "description": "Configured model key."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["model_key"])
        },
        {
            "name": "unload_model",
            "description": "Unload a model and free its memory.",
            "inputSchema": schema(json!({
                "model_key": {"type": "string", "description": "Configured model key."}
            }), &["model_key"])
        },
        {
            "name": "generate_image",
            "description": "Generate image(s) from a text prompt. Waits for completion by default and returns JSON metadata.",
            "inputSchema": schema(json!({
                "prompt": {"type": "string", "description": "Prompt for the image."},
                "model_key": {"type": "string", "description": "Optional model key; defaults to the configured default for image mode."},
                "negative_prompt": {"type": "string", "description": "Optional negative prompt."},
                "width": {"type": "integer", "description": "Output width in pixels."},
                "height": {"type": "integer", "description": "Output height in pixels."},
                "steps": {"type": "integer", "description": "Number of inference steps."},
                "seed": {"type": "integer", "description": "Random seed."},
                "cfg": {"type": "number", "description": "Guidance scale."},
                "lora": {"type": "string", "description": "Optional LoRA override."},
                "lora_scale": {"type": "number", "description": "LoRA strength."},
                "variations": {"type": "integer", "minimum": 1, "maximum": 4, "description": "Number of separate jobs (1-4)."},
                "async": {"type": "boolean", "description": "Return job ids immediately instead of waiting."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["prompt"])
        },
        {
            "name": "edit_image",
            "description": "Edit one or more reference images using base64/data-URL inputs. Waits for completion by default.",
            "inputSchema": schema(json!({
                "prompt": {"type": "string", "description": "Edit instruction."},
                "images": {
                    "type": "array",
                    "items": {"type": "string"},
                    "description": "One or more PNG/JPEG/WebP images as base64 or data URLs."
                },
                "model_key": {"type": "string", "description": "Optional model key; defaults to the configured default for edit mode."},
                "negative_prompt": {"type": "string", "description": "Optional negative prompt."},
                "width": {"type": "integer", "description": "Output width in pixels."},
                "height": {"type": "integer", "description": "Output height in pixels."},
                "steps": {"type": "integer", "description": "Number of inference steps."},
                "seed": {"type": "integer", "description": "Random seed."},
                "cfg": {"type": "number", "description": "Guidance scale."},
                "lora": {"type": "string", "description": "Optional LoRA override."},
                "lora_scale": {"type": "number", "description": "LoRA strength."},
                "variations": {"type": "integer", "minimum": 1, "maximum": 4, "description": "Number of separate jobs (1-4)."},
                "async": {"type": "boolean", "description": "Return job ids immediately instead of waiting."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["prompt", "images"])
        },
        {
            "name": "generate_video",
            "description": "Generate a video from a text prompt. Waits for completion by default.",
            "inputSchema": schema(json!({
                "prompt": {"type": "string", "description": "Prompt for the video."},
                "model_key": {"type": "string", "description": "Optional model key; defaults to the configured default for video mode."},
                "negative_prompt": {"type": "string", "description": "Optional negative prompt."},
                "width": {"type": "integer", "description": "Output width in pixels."},
                "height": {"type": "integer", "description": "Output height in pixels."},
                "frames": {"type": "integer", "description": "Number of frames."},
                "steps": {"type": "integer", "description": "Number of inference steps."},
                "seed": {"type": "integer", "description": "Random seed."},
                "cfg": {"type": "number", "description": "Guidance scale."},
                "lora": {"type": "string", "description": "Optional LoRA override."},
                "lora_scale": {"type": "number", "description": "LoRA strength."},
                "async": {"type": "boolean", "description": "Return the job id immediately instead of waiting."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["prompt"])
        },
        {
            "name": "generate_audio",
            "description": "Generate a song or instrumental with ACE-Step. Waits for completion by default.",
            "inputSchema": schema(json!({
                "prompt": {"type": "string", "description": "Musical style prompt."},
                "lyrics": {"type": "string", "description": "Optional lyrics; leave empty for an instrumental."},
                "model_key": {"type": "string", "description": "Optional model key; defaults to the configured default for audio mode."},
                "duration_s": {"type": "number", "description": "Duration in seconds."},
                "bpm": {"type": "integer", "description": "Tempo in BPM (30-300)."},
                "keyscale": {"type": "string", "description": "Key/scale, e.g. D major or A minor."},
                "timesignature": {"type": "string", "description": "Time signature: 2/4, 3/4, 4/4, or 6/8."},
                "vocal_language": {"type": "string", "description": "Vocal language code, e.g. en or es."},
                "steps": {"type": "integer", "description": "Number of inference steps."},
                "seed": {"type": "integer", "description": "Random seed."},
                "async": {"type": "boolean", "description": "Return the job id immediately instead of waiting."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["prompt"])
        },
        {
            "name": "upscale_image",
            "description": "Upscale one image using Kandinsky ImageSR. Waits for completion by default.",
            "inputSchema": schema(json!({
                "image": {"type": "string", "description": "Input image as base64 or a data URL."},
                "model_key": {"type": "string", "description": "Optional model key; defaults to the configured default for upscale mode."},
                "upscale_factor": {"type": "number", "description": "Upscale factor: 1, 2, or 4."},
                "creativity": {"type": "integer", "description": "Creativity 0-8."},
                "prompt": {"type": "string", "description": "Optional prompt."},
                "async": {"type": "boolean", "description": "Return the job id immediately instead of waiting."},
                "timeout_seconds": {"type": "integer", "description": "Optional wait timeout in seconds."}
            }), &["image"])
        },
        {
            "name": "get_job",
            "description": "Get the status and artifact metadata for a job.",
            "inputSchema": schema(json!({
                "job_id": {"type": "string", "description": "Job id returned by a generation tool."}
            }), &["job_id"])
        },
        {
            "name": "list_jobs",
            "description": "List server jobs newest first.",
            "inputSchema": schema(json!({
                "limit": {"type": "integer", "description": "Optional maximum number of jobs to return."}
            }), &[])
        },
        {
            "name": "cancel_job",
            "description": "Cancel a queued or active job.",
            "inputSchema": schema(json!({
                "job_id": {"type": "string", "description": "Job id to cancel."}
            }), &["job_id"])
        }
    ])
}

fn actor_handles(
    state: &AppState,
) -> Result<(ActorRef<ModelSupervisorMsg>, ActorRef<JobSupervisorMsg>), String> {
    let Some(actors) = state.actors.as_ref() else {
        return Err("server actors are unavailable".to_string());
    };
    Ok((
        actors.model_supervisor.clone(),
        actors.job_supervisor.clone(),
    ))
}

fn object_args(args: &Value) -> Result<&Map<String, Value>, String> {
    args.as_object()
        .ok_or_else(|| "arguments must be a JSON object".to_string())
}

fn arg_string(args: &Map<String, Value>, names: &[&str]) -> Result<Option<String>, String> {
    for name in names {
        let Some(value) = args.get(*name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Some(text) = value.as_str() else {
            return Err(format!("{name} must be a string"));
        };
        return Ok(Some(text.to_string()));
    }
    Ok(None)
}

fn required_string(
    args: &Map<String, Value>,
    names: &[&str],
    label: &str,
) -> Result<String, String> {
    arg_string(args, names)?.ok_or_else(|| format!("{label} is required"))
}

fn value_as_u32(value: &Value, name: &str) -> Result<u32, String> {
    let Some(number) = value.as_number() else {
        return Err(format!("{name} must be a non-negative integer"));
    };
    if let Some(value) = number.as_u64() {
        return u32::try_from(value)
            .map_err(|_| format!("{name} must be between 0 and {}", u32::MAX));
    }
    if let Some(value) = number.as_f64() {
        if value.is_finite() && value >= 0.0 && value.fract() == 0.0 && value <= u32::MAX as f64 {
            return Ok(value as u32);
        }
    }
    Err(format!("{name} must be a non-negative integer"))
}

fn arg_u32(args: &Map<String, Value>, names: &[&str]) -> Result<Option<u32>, String> {
    for name in names {
        let Some(value) = args.get(*name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        return value_as_u32(value, name).map(Some);
    }
    Ok(None)
}

fn arg_f64(args: &Map<String, Value>, names: &[&str]) -> Result<Option<f64>, String> {
    for name in names {
        let Some(value) = args.get(*name) else {
            continue;
        };
        if value.is_null() {
            continue;
        }
        let Some(number) = value.as_f64() else {
            return Err(format!("{name} must be a number"));
        };
        if !number.is_finite() {
            return Err(format!("{name} must be a finite number"));
        }
        return Ok(Some(number));
    }
    Ok(None)
}

fn arg_f32(args: &Map<String, Value>, names: &[&str]) -> Result<Option<f32>, String> {
    for name in names {
        if let Some(value) = arg_f64(args, &[name])? {
            let value = value as f32;
            if !value.is_finite() {
                return Err(format!("{name} is out of range"));
            }
            return Ok(Some(value));
        }
    }
    Ok(None)
}

fn arg_bool(args: &Map<String, Value>, name: &str) -> Result<Option<bool>, String> {
    let Some(value) = args.get(name) else {
        return Ok(None);
    };
    if value.is_null() {
        return Ok(None);
    }
    value
        .as_bool()
        .map(Some)
        .ok_or_else(|| format!("{name} must be true or false"))
}

fn parse_timeout(args: &Map<String, Value>) -> Result<u64, String> {
    let Some(value) = args.get("timeout_seconds") else {
        return Ok(DEFAULT_TIMEOUT_SECS);
    };
    if value.is_null() {
        return Ok(DEFAULT_TIMEOUT_SECS);
    }
    let seconds = u64::from(value_as_u32(value, "timeout_seconds")?);
    if seconds == 0 {
        return Err("timeout_seconds must be greater than 0".to_string());
    }
    if seconds > MAX_TIMEOUT_SECS {
        return Err(format!(
            "timeout_seconds must be at most {MAX_TIMEOUT_SECS}"
        ));
    }
    Ok(seconds)
}

fn parse_variations(args: &Map<String, Value>, allowed: bool) -> Result<u32, String> {
    let Some(value) = args.get("variations") else {
        return Ok(1);
    };
    if value.is_null() {
        return Ok(1);
    }
    let variations = value_as_u32(value, "variations")?;
    if !(1..=4).contains(&variations) {
        return Err("variations must be between 1 and 4".to_string());
    }
    if !allowed && variations != 1 {
        return Err("variations is only supported for image and edit tools".to_string());
    }
    Ok(variations)
}

fn decode_image(
    raw: &str,
    budget_bytes: usize,
    max_upload_mb: usize,
    total_decoded: &mut usize,
) -> Result<Vec<u8>, String> {
    let raw = raw.trim();
    if raw.is_empty() {
        return Err("image input must not be empty".to_string());
    }
    let lower = raw.to_ascii_lowercase();
    if lower.starts_with("http://") || lower.starts_with("https://") {
        return Err(
            "remote image URLs are not supported; pass base64 or a base64 data URL".to_string(),
        );
    }
    let encoded = if lower.starts_with("data:") {
        let Some((meta, payload)) = raw.split_once(',') else {
            return Err("invalid data URL: missing comma".to_string());
        };
        if !meta.to_ascii_lowercase().contains(";base64") {
            return Err("data URL must be base64 encoded".to_string());
        }
        payload
    } else {
        raw
    };
    let decoded = base64::engine::general_purpose::STANDARD
        .decode(encoded)
        .map_err(|err| format!("invalid base64 image data: {err}"))?;
    if decoded.is_empty() {
        return Err("decoded image data is empty".to_string());
    }
    *total_decoded = total_decoded.saturating_add(decoded.len());
    if *total_decoded > budget_bytes {
        return Err(format!(
            "input images exceed the {max_upload_mb} MB upload budget"
        ));
    }
    Ok(decoded)
}

fn resolve_model_key(
    config: &Config,
    args: &Map<String, Value>,
    mode: Mode,
) -> Result<String, String> {
    let mode_name = mode_label(mode);
    if let Some(key) = arg_string(args, &["model_key", "modelKey"])? {
        let Some(model) = config.models.get(&key) else {
            return Err(format!("unknown model: {key}"));
        };
        if !model.modes.iter().any(|supported| supported == mode_name) {
            return Err(format!("model {key} does not support mode {mode_name}"));
        }
        return Ok(key);
    }
    config
        .default_model_key(mode_name)
        .map(str::to_string)
        .ok_or_else(|| format!("no configured model supports mode {mode_name}"))
}

fn base_spec(mode: Mode, model_key: String, args: &Map<String, Value>) -> Result<JobSpec, String> {
    let prompt = arg_string(args, &["prompt"])?.unwrap_or_default();
    if mode != Mode::UPSCALE && prompt.trim().is_empty() {
        return Err("prompt is required".to_string());
    }
    Ok(JobSpec {
        model_key,
        mode: mode.into(),
        prompt,
        negative_prompt: arg_string(args, &["negative_prompt", "negativePrompt"])?
            .unwrap_or_default(),
        width: arg_u32(args, &["width"])?,
        height: arg_u32(args, &["height"])?,
        steps: arg_u32(args, &["steps"])?,
        seed: arg_u32(args, &["seed"])?,
        cfg: arg_f32(args, &["cfg"])?,
        lora: arg_string(args, &["lora"])?.unwrap_or_default(),
        lora_scale: arg_f32(args, &["lora_scale", "loraScale"])?,
        lyrics: arg_string(args, &["lyrics"])?.unwrap_or_default(),
        duration_s: arg_f64(args, &["duration_s", "durationS"])?,
        frames: arg_u32(args, &["frames"])?,
        upscale_factor: arg_f64(args, &["upscale_factor", "upscaleFactor"])?,
        creativity: arg_u32(args, &["creativity"])?,
        bpm: arg_u32(args, &["bpm"])?,
        keyscale: arg_string(args, &["keyscale"])?.unwrap_or_default(),
        timesignature: arg_string(args, &["timesignature"])?.unwrap_or_default(),
        vocal_language: arg_string(args, &["vocal_language", "vocalLanguage", "language"])?
            .unwrap_or_default(),
        source: "mcp".to_string(),
        ..Default::default()
    })
}

fn variation_seeds(base: Option<u32>, count: u32) -> Vec<Option<u32>> {
    if count <= 1 {
        return vec![base];
    }
    let mut used = HashSet::new();
    let mut seeds = Vec::with_capacity(count as usize);
    for index in 0..count {
        let seed = match base {
            Some(seed) => seed.wrapping_add(index),
            None => loop {
                let candidate_uuid = uuid::Uuid::new_v4();
                let bytes = candidate_uuid.as_bytes();
                let candidate = u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]);
                if used.insert(candidate) {
                    break candidate;
                }
            },
        };
        seeds.push(Some(seed));
    }
    seeds
}

async fn cancel_jobs_best_effort(supervisor: &ActorRef<JobSupervisorMsg>, job_ids: &[String]) {
    for job_id in job_ids {
        let _ = call_t!(supervisor, JobSupervisorMsg::Cancel, 7_000, job_id.clone());
    }
}

fn partial_error(error: String, job_ids: &[String], results: &[Value]) -> String {
    if job_ids.is_empty() {
        return error;
    }
    let mut message = format!(
        "{error}; submitted job_ids: {}; remaining jobs were cancelled",
        serde_json::to_string(job_ids).unwrap_or_else(|_| "[]".to_string())
    );
    if !results.is_empty() {
        message.push_str("; partial results: ");
        message.push_str(&serde_json::to_string(results).unwrap_or_else(|_| "[]".to_string()));
    }
    message
}

async fn submit_job(
    supervisor: &ActorRef<JobSupervisorMsg>,
    spec: JobSpec,
) -> Result<String, String> {
    let result = call_t!(supervisor, JobSupervisorMsg::Submit, 30_000, spec)
        .map_err(|err| format!("job supervisor unavailable: {err}"))?;
    result.map_err(|err| err.to_string())
}

async fn fetch_job(
    supervisor: &ActorRef<JobSupervisorMsg>,
    job_id: &str,
) -> Result<JobSummary, String> {
    let result = call_t!(supervisor, JobSupervisorMsg::Get, 5_000, job_id.to_string())
        .map_err(|err| format!("job supervisor unavailable: {err}"))?;
    result.map_err(|err| err.to_string())
}

async fn wait_for_job(
    supervisor: &ActorRef<JobSupervisorMsg>,
    job_id: &str,
    timeout_secs: u64,
) -> Result<JobSummary, String> {
    let start: WatchStart = call_t!(
        supervisor,
        JobSupervisorMsg::Watch,
        5_000,
        job_id.to_string()
    )
    .map_err(|err| format!("job supervisor unavailable: {err}"))?
    .map_err(|err| err.to_string())?;

    if start.finished.is_none() {
        let Some(mut rx) = start.rx else {
            return Err(format!("job {job_id} watch stream is unavailable"));
        };
        let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
        loop {
            match tokio::time::timeout_at(deadline, rx.recv()).await {
                Err(_) => {
                    return Err(format!(
                        "timed out after {timeout_secs}s waiting for job {job_id}"
                    ));
                }
                Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                Ok(Err(broadcast::error::RecvError::Closed)) => break,
                Ok(Ok(event)) => {
                    if matches!(event.kind, Some(Kind::Finished(_))) {
                        break;
                    }
                }
            }
        }
    }

    let summary = fetch_job(supervisor, job_id).await?;
    match summary.status.as_known() {
        Some(JobStatus::DONE) => Ok(summary),
        Some(JobStatus::FAILED) => {
            let error = if summary.error.is_empty() {
                "generation failed".to_string()
            } else {
                summary.error.clone()
            };
            Err(format!("job {job_id} failed: {error}"))
        }
        Some(JobStatus::CANCELLED) => {
            let error = if summary.error.is_empty() {
                "cancelled".to_string()
            } else {
                summary.error.clone()
            };
            Err(format!("job {job_id} cancelled: {error}"))
        }
        Some(status) => Err(format!(
            "job {job_id} ended in unexpected status {}",
            status_label(status)
        )),
        None => Err(format!("job {job_id} ended with unknown status")),
    }
}

async fn call_tool(state: &AppState, name: &str, args: &Value) -> Result<Value, String> {
    let args = object_args(args)?;
    match name {
        "list_models" => tool_list_models(state).await,
        "prepare_model" => tool_prepare_model(state, args).await,
        "unload_model" => tool_unload_model(state, args).await,
        "generate_image" => tool_generate(state, args, Mode::IMAGE, false, true).await,
        "edit_image" => tool_generate(state, args, Mode::EDIT, true, true).await,
        "generate_video" => tool_generate(state, args, Mode::VIDEO, false, false).await,
        "generate_audio" => tool_generate(state, args, Mode::AUDIO, false, false).await,
        "upscale_image" => tool_upscale(state, args).await,
        "get_job" => tool_get_job(state, args).await,
        "list_jobs" => tool_list_jobs(state, args).await,
        "cancel_job" => tool_cancel_job(state, args).await,
        _ => Err(format!("unknown tool: {name}")),
    }
}

async fn tool_list_models(state: &AppState) -> Result<Value, String> {
    let (model_supervisor, _) = actor_handles(state)?;
    let states = call_t!(model_supervisor, ModelSupervisorMsg::GetStates, 5_000)
        .map_err(|err| format!("model supervisor unavailable: {err}"))?;
    let models: Vec<Value> = state
        .config
        .models
        .iter()
        .map(|(key, model)| {
            let model_state = states.get(key).copied().unwrap_or(ModelState::NotLoaded);
            let params: Vec<Value> = model
                .params
                .iter()
                .map(|(name, spec)| {
                    json!({
                        "name": name,
                        "min": spec.min,
                        "max": spec.max,
                        "default": spec.default,
                        "step": spec.step,
                    })
                })
                .collect();
            json!({
                "key": key,
                "label": model.label,
                "note": model.note,
                "modes": model.modes,
                "default_modes": model.default_for,
                "max_input_images": model.max_input_images,
                "variants": model.variants,
                "params": params,
                "estimated_bytes": (model.estimated_gb * 1_000_000_000.0) as i64,
                "estimated_gb": model.estimated_gb,
                "resident": model_state.resident(),
                "state": model_state.as_str(),
            })
        })
        .collect();
    Ok(json!({
        "models": models,
        "memory_budget_gb": state.config.server.memory_budget_gb,
    }))
}

async fn tool_prepare_model(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let model_key = required_string(args, &["model_key", "modelKey"], "model_key")?;
    let timeout_secs = parse_timeout(args)?;
    let (model_supervisor, _) = actor_handles(state)?;
    let outcome = call_t!(
        model_supervisor,
        ModelSupervisorMsg::PrepareModel,
        10_000,
        model_key.clone()
    )
    .map_err(|err| format!("model supervisor unavailable: {err}"))?
    .map_err(|err| err.to_string())?;
    match outcome {
        PrepareOutcome::AlreadyReady => Ok(json!({"model_key": model_key, "state": "ready"})),
        PrepareOutcome::Loading(mut rx) => {
            let deadline = tokio::time::Instant::now() + Duration::from_secs(timeout_secs);
            loop {
                match tokio::time::timeout_at(deadline, rx.recv()).await {
                    Err(_) => {
                        return Err(format!(
                            "timed out after {timeout_secs}s waiting for model {model_key} to load"
                        ));
                    }
                    Ok(Err(broadcast::error::RecvError::Lagged(_))) => continue,
                    Ok(Err(broadcast::error::RecvError::Closed)) => {
                        return Err(format!(
                            "model load stream closed before {model_key} was ready"
                        ));
                    }
                    Ok(Ok(event)) => {
                        if event.model_key != model_key {
                            continue;
                        }
                        if event.state == "failed" {
                            return Err(format!(
                                "model {model_key} failed to load: {}",
                                event.error
                            ));
                        }
                        if event.state == "ready" {
                            return Ok(json!({
                                "model_key": model_key,
                                "state": "ready",
                            }));
                        }
                    }
                }
            }
        }
    }
}

async fn tool_unload_model(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let model_key = required_string(args, &["model_key", "modelKey"], "model_key")?;
    let (model_supervisor, _) = actor_handles(state)?;
    let outcome = call_t!(
        model_supervisor,
        ModelSupervisorMsg::UnloadModel,
        12_000,
        model_key.clone()
    )
    .map_err(|err| format!("model supervisor unavailable: {err}"))?;
    outcome.map_err(|err| err.to_string())?;
    Ok(json!({"model_key": model_key, "state": "not_loaded"}))
}

#[allow(clippy::too_many_arguments)]
async fn tool_generate(
    state: &AppState,
    args: &Map<String, Value>,
    mode: Mode,
    requires_images: bool,
    allow_variations: bool,
) -> Result<Value, String> {
    let model_key = resolve_model_key(&state.config, args, mode)?;
    let mut spec = base_spec(mode, model_key.clone(), args)?;
    let max_upload_mb = state.config.server.max_upload_mb;
    let budget_bytes = max_upload_mb.saturating_mul(1024 * 1024);

    if requires_images {
        let values = extract_image_values(args)?;
        if values.is_empty() {
            return Err(format!(
                "{} requires at least one image (base64 or data URL)",
                tool_name_for_mode(mode)
            ));
        }
        let model = state
            .config
            .models
            .get(&model_key)
            .ok_or_else(|| format!("unknown model: {model_key}"))?;
        if let Some(max) = model.max_input_images
            && values.len() > max
        {
            return Err(format!(
                "model {model_key} accepts at most {max} reference images for edit, got {}",
                values.len()
            ));
        }
        let mut total_decoded = 0usize;
        let mut decoded = Vec::with_capacity(values.len());
        for (index, value) in values.iter().enumerate() {
            let Some(text) = value.as_str() else {
                return Err(format!(
                    "images[{index}] must be a base64 or data-URL string"
                ));
            };
            let bytes = decode_image(text, budget_bytes, max_upload_mb, &mut total_decoded)?;
            decoded.push(bytes);
        }
        spec.input_images = decoded;
    }

    let variations = parse_variations(args, allow_variations)?;
    let seeds = variation_seeds(spec.seed, variations);
    let is_async = arg_bool(args, "async")?.unwrap_or(false);
    let timeout_secs = parse_timeout(args)?;
    let (_, job_supervisor) = actor_handles(state)?;

    let mut job_ids = Vec::with_capacity(variations as usize);
    for seed in seeds {
        let mut job_spec = spec.clone();
        job_spec.seed = seed;
        match submit_job(&job_supervisor, job_spec).await {
            Ok(job_id) => job_ids.push(job_id),
            Err(err) => {
                cancel_jobs_best_effort(&job_supervisor, &job_ids).await;
                return Err(partial_error(err, &job_ids, &[]));
            }
        }
    }

    if is_async {
        return Ok(async_result(&job_ids, &model_key, mode_label(mode)));
    }

    let mut results = Vec::with_capacity(job_ids.len());
    for job_id in &job_ids {
        match wait_for_job(&job_supervisor, job_id, timeout_secs).await {
            Ok(summary) => results.push(job_metadata(&state.config.server.data_dir, &summary)),
            Err(err) => {
                cancel_jobs_best_effort(&job_supervisor, &job_ids).await;
                return Err(partial_error(err, &job_ids, &results));
            }
        }
    }
    if results.len() == 1 {
        Ok(single_wait_result(
            results.into_iter().next().expect("one result"),
        ))
    } else {
        Ok(json!({
            "source": "mcp",
            "model_key": model_key,
            "mode": mode_label(mode),
            "job_ids": job_ids,
            "results": results,
        }))
    }
}

async fn tool_upscale(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let model_key = resolve_model_key(&state.config, args, Mode::UPSCALE)?;
    let mut spec = base_spec(Mode::UPSCALE, model_key.clone(), args)?;
    let image = match arg_string(args, &["image"])? {
        Some(image) => image,
        None => match args.get("images") {
            Some(Value::Array(items)) if items.len() == 1 => items[0]
                .as_str()
                .ok_or_else(|| "images[0] must be a base64 or data-URL string".to_string())?
                .to_string(),
            _ => return Err("image is required (base64 or data URL)".to_string()),
        },
    };
    let max_upload_mb = state.config.server.max_upload_mb;
    let budget_bytes = max_upload_mb.saturating_mul(1024 * 1024);
    let mut total_decoded = 0usize;
    spec.input_image = decode_image(&image, budget_bytes, max_upload_mb, &mut total_decoded)?;
    let _ = parse_variations(args, false)?;
    let is_async = arg_bool(args, "async")?.unwrap_or(false);
    let timeout_secs = parse_timeout(args)?;
    let (_, job_supervisor) = actor_handles(state)?;
    let job_id = submit_job(&job_supervisor, spec).await?;
    if is_async {
        return Ok(async_result(
            std::slice::from_ref(&job_id),
            &model_key,
            mode_label(Mode::UPSCALE),
        ));
    }
    let summary = wait_for_job(&job_supervisor, &job_id, timeout_secs).await?;
    Ok(single_wait_result(job_metadata(
        &state.config.server.data_dir,
        &summary,
    )))
}

fn extract_image_values(args: &Map<String, Value>) -> Result<Vec<Value>, String> {
    if let Some(value) = args.get("images") {
        if value.is_null() {
            return Ok(Vec::new());
        }
        return value
            .as_array()
            .cloned()
            .ok_or_else(|| "images must be an array of base64 or data-URL strings".to_string());
    }
    if let Some(image) = arg_string(args, &["image"])? {
        return Ok(vec![Value::String(image)]);
    }
    Ok(Vec::new())
}

async fn tool_get_job(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let job_id = required_string(args, &["job_id", "jobId"], "job_id")?;
    let (_, job_supervisor) = actor_handles(state)?;
    let summary = fetch_job(&job_supervisor, &job_id).await?;
    Ok(job_metadata(&state.config.server.data_dir, &summary))
}

async fn tool_list_jobs(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let limit = arg_u32(args, &["limit"])?;
    if let Some(0) = limit {
        return Err("limit must be greater than 0".to_string());
    }
    let (_, job_supervisor) = actor_handles(state)?;
    let mut summaries = call_t!(job_supervisor, JobSupervisorMsg::List, 5_000)
        .map_err(|err| format!("job supervisor unavailable: {err}"))?;
    if let Some(limit) = limit {
        summaries.truncate(limit as usize);
    }
    let jobs: Vec<Value> = summaries
        .iter()
        .map(|summary| job_metadata(&state.config.server.data_dir, summary))
        .collect();
    Ok(json!({"jobs": jobs, "count": jobs.len()}))
}

async fn tool_cancel_job(state: &AppState, args: &Map<String, Value>) -> Result<Value, String> {
    let job_id = required_string(args, &["job_id", "jobId"], "job_id")?;
    let (_, job_supervisor) = actor_handles(state)?;
    let result = call_t!(
        job_supervisor,
        JobSupervisorMsg::Cancel,
        7_000,
        job_id.clone()
    )
    .map_err(|err| format!("job supervisor unavailable: {err}"))?;
    result.map_err(|err| err.to_string())?;
    let summary = fetch_job(&job_supervisor, &job_id).await?;
    Ok(job_metadata(&state.config.server.data_dir, &summary))
}

fn single_wait_result(mut metadata: Value) -> Value {
    if let Value::Object(ref mut map) = metadata {
        let copy = Value::Object(map.clone());
        map.insert("results".to_string(), Value::Array(vec![copy]));
    }
    metadata
}

fn async_result(job_ids: &[String], model_key: &str, mode: &str) -> Value {
    let mut response = Map::new();
    response.insert("job_ids".to_string(), json!(job_ids));
    if job_ids.len() == 1 {
        response.insert("job_id".to_string(), json!(job_ids[0]));
    }
    response.insert("source".to_string(), json!("mcp"));
    response.insert("model_key".to_string(), json!(model_key));
    response.insert("mode".to_string(), json!(mode));
    Value::Object(response)
}

fn mode_label(mode: Mode) -> &'static str {
    match mode {
        Mode::IMAGE => "image",
        Mode::EDIT => "edit",
        Mode::VIDEO => "video",
        Mode::AUDIO => "audio",
        Mode::UPSCALE => "upscale",
        _ => "unknown",
    }
}

fn tool_name_for_mode(mode: Mode) -> &'static str {
    match mode {
        Mode::IMAGE => "generate_image",
        Mode::EDIT => "edit_image",
        Mode::VIDEO => "generate_video",
        Mode::AUDIO => "generate_audio",
        Mode::UPSCALE => "upscale_image",
        _ => "tool",
    }
}

fn status_label(status: JobStatus) -> &'static str {
    match status {
        JobStatus::QUEUED => "queued",
        JobStatus::LOADING_MODEL => "loading_model",
        JobStatus::RUNNING => "running",
        JobStatus::SAVING => "saving",
        JobStatus::DONE => "done",
        JobStatus::FAILED => "failed",
        JobStatus::CANCELLED => "cancelled",
        _ => "unknown",
    }
}

fn artifact_server_path(data_dir: &Path, job_id: &str, url: &str) -> String {
    let path = url.split('?').next().unwrap_or(url);
    let file = path.rsplit('/').next().unwrap_or("");
    if !crate::runner::validate_basename(file) {
        return String::new();
    }
    let full = data_dir.join("jobs").join(job_id).join(file);
    std::path::absolute(&full)
        .unwrap_or(full)
        .to_string_lossy()
        .into_owned()
}

fn job_metadata(data_dir: &Path, summary: &JobSummary) -> Value {
    let spec = summary.spec.as_option();
    let status = summary
        .status
        .as_known()
        .map(status_label)
        .unwrap_or("unknown");
    let mode = spec
        .and_then(|spec| spec.mode.as_known())
        .map(mode_label)
        .unwrap_or("unknown");
    let model_key = spec.map(|spec| spec.model_key.clone()).unwrap_or_default();
    let mut metadata = Map::new();
    metadata.insert("job_id".to_string(), json!(summary.job_id));
    metadata.insert("model_key".to_string(), json!(model_key));
    metadata.insert("mode".to_string(), json!(mode));
    metadata.insert("status".to_string(), json!(status));
    metadata.insert("source".to_string(), json!(summary.source));
    metadata.insert("created_at_ms".to_string(), json!(summary.created_at_ms));
    metadata.insert("finished_at_ms".to_string(), json!(summary.finished_at_ms));
    if let Some(seed) = spec.and_then(|spec| spec.seed) {
        metadata.insert("seed".to_string(), json!(seed));
    }
    if !summary.error.is_empty() {
        metadata.insert("error".to_string(), json!(summary.error));
    }
    if let Some(progress) = summary.progress.as_option() {
        metadata.insert(
            "progress".to_string(),
            json!({
                "stage": progress.stage,
                "step": progress.step,
                "total_steps": progress.total_steps,
                "detail": progress.detail,
                "fraction": progress.fraction,
            }),
        );
    }
    if let Some(spec) = spec {
        if let Ok(value) = serde_json::to_value(spec) {
            metadata.insert("spec".to_string(), value);
        }
    }
    if let Some(artifact) = summary.artifact.as_option() {
        let path = artifact_server_path(data_dir, &summary.job_id, &artifact.url);
        metadata.insert("artifact_path".to_string(), json!(path));
        metadata.insert("artifact_url".to_string(), json!(artifact.url));
        metadata.insert("mime_type".to_string(), json!(artifact.mime_type));
        metadata.insert("width".to_string(), json!(artifact.width));
        metadata.insert("height".to_string(), json!(artifact.height));
        metadata.insert("duration_s".to_string(), json!(artifact.duration_s));
        metadata.insert("bytes".to_string(), json!(artifact.bytes));
        metadata.insert(
            "artifact".to_string(),
            json!({
                "path": path,
                "url": artifact.url,
                "mime_type": artifact.mime_type,
                "width": artifact.width,
                "height": artifact.height,
                "duration_s": artifact.duration_s,
                "bytes": artifact.bytes,
            }),
        );
    }
    if !summary.input_artifacts.is_empty() {
        let inputs: Vec<Value> = summary
            .input_artifacts
            .iter()
            .enumerate()
            .map(|(index, artifact)| {
                let path = artifact_server_path(data_dir, &summary.job_id, &artifact.url);
                json!({
                    "index": index,
                    "path": path,
                    "url": artifact.url,
                    "mime_type": artifact.mime_type,
                    "bytes": artifact.bytes,
                })
            })
            .collect();
        metadata.insert("input_artifacts".to_string(), json!(inputs));
    }
    Value::Object(metadata)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn payload_limit_allows_base64_expansion() {
        let mut config = Config::default();
        config.server.max_upload_mb = 16;
        let limit = payload_limit(&config);
        let decoded: usize = 16 * 1024 * 1024;
        let base64_len = decoded.div_ceil(3) * 4;
        assert!(limit > base64_len);
        config.server.max_upload_mb = 1;
        let limit = payload_limit(&config);
        let base64_len: usize = (1024 * 1024usize).div_ceil(3) * 4;
        assert!(limit > base64_len);
    }

    #[test]
    fn decode_image_accepts_base64_and_data_urls_and_rejects_urls_and_oversize() {
        let png = b"\x89PNG\r\n\x1a\n";
        let encoded = base64::engine::general_purpose::STANDARD.encode(png);
        let mut total = 0;
        assert_eq!(decode_image(&encoded, 1024, 16, &mut total).unwrap(), png);
        total = 0;
        let data_url = format!("data:image/png;base64,{encoded}");
        assert_eq!(decode_image(&data_url, 1024, 16, &mut total).unwrap(), png);
        let mut total = 0;
        let err = decode_image("https://example.com/image.png", 1024, 16, &mut total)
            .expect_err("remote URL must be rejected");
        assert!(err.contains("remote image URLs"));
        let err = decode_image(&encoded, png.len() - 1, 16, &mut total)
            .expect_err("oversize must be rejected");
        assert!(err.contains("upload budget"));
        assert!(decode_image("not base64!!", 1024, 16, &mut total).is_err());
    }
}
