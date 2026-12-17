use std::path::{Path, PathBuf};

use anyhow::{Context, Result, anyhow, bail};
use buffa::MessageField;
use connectrpc::client::{ClientConfig, HttpClient};
use localdiff::proto::localdiff::v1::job_event::Kind;
use localdiff::proto::localdiff::v1::{
    Artifact, JobEvent, JobSpec, JobStatus, JobsClient, Mode, ModelEvent, ModelsClient,
    PrepareModelRequest, SubmitJobRequest, WatchJobRequest,
};

const USAGE: &str = "\
Usage: localdiff-smoke [options]

Options:
  --url <url>          Server base URL (default http://127.0.0.1:7564)
  --token <token>      Bearer auth token (default LOCALDIFF_TOKEN)
  --model <key>        Model key (default qwen-image-2.1-turbo)
  --mode <image|edit|video|audio|upscale>  Generation mode (default image)
  --prompt <text>      Prompt
  --negative <text>    Negative prompt (optional)
  --image <path>       Reference image for edit/upscale (repeatable)
  --output <path>      Where to save the downloaded artifact (default smoke-output.png)
  --steps <n>          Inference steps (optional)
  --width <px>         Output width (optional)
  --height <px>        Output height (optional)
  --frames <n>         Video frame count (optional)
  --lyrics <text>      Lyrics for audio mode (optional)
  --duration <sec>     Audio duration in seconds (optional)
  --bpm <n>            Audio BPM 30-300 (optional)
  --keyscale <key>     Audio key, e.g. \"D major\" (optional)
  --timesignature <s>  Audio time signature: 2/4, 3/4, 4/4, or 6/8 (optional)
  --language <code>    Audio vocal language code (optional)
  --upscale-factor <n> Upscale factor 1, 2, or 4 (optional)
  --creativity <n>     Upscale creativity 0-8 (optional)
  --seed <n>           Random seed (optional)
  --cfg <f>            Guidance scale (optional)
  -h, --help           Show this help";

#[derive(Debug, Clone, PartialEq)]
struct Args {
    url: String,
    token: Option<String>,
    model: String,
    mode: String,
    prompt: String,
    negative: Option<String>,
    images: Vec<PathBuf>,
    output: PathBuf,
    steps: Option<u32>,
    width: Option<u32>,
    height: Option<u32>,
    frames: Option<u32>,
    lyrics: Option<String>,
    duration: Option<f64>,
    bpm: Option<u32>,
    keyscale: Option<String>,
    timesignature: Option<String>,
    language: Option<String>,
    upscale_factor: Option<u32>,
    creativity: Option<u32>,
    seed: Option<u32>,
    cfg: Option<f32>,
}

impl Default for Args {
    fn default() -> Self {
        Self {
            url: "http://127.0.0.1:7564".to_string(),
            token: None,
            model: "qwen-image-2.1-turbo".to_string(),
            mode: "image".to_string(),
            prompt: "a red apple on a wooden table, natural light".to_string(),
            negative: None,
            images: Vec::new(),
            output: PathBuf::from("smoke-output.png"),
            steps: None,
            width: None,
            height: None,
            frames: None,
            lyrics: None,
            duration: None,
            bpm: None,
            keyscale: None,
            timesignature: None,
            language: None,
            upscale_factor: None,
            creativity: None,
            seed: None,
            cfg: None,
        }
    }
}

fn take_value(
    iter: &mut impl Iterator<Item = String>,
    flag: &str,
) -> std::result::Result<String, String> {
    iter.next().ok_or_else(|| format!("{flag} needs a value"))
}

fn parse_u32(value: &str, flag: &str) -> std::result::Result<u32, String> {
    value
        .parse()
        .map_err(|_| format!("{flag} expects a non-negative integer, got {value:?}"))
}

fn parse_args(
    raw: impl IntoIterator<Item = String>,
    mut args: Args,
) -> std::result::Result<Args, String> {
    let mut iter = raw.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--url" => args.url = take_value(&mut iter, "--url")?,
            "--token" => args.token = Some(take_value(&mut iter, "--token")?),
            "--model" => args.model = take_value(&mut iter, "--model")?,
            "--mode" => args.mode = take_value(&mut iter, "--mode")?.to_ascii_lowercase(),
            "--prompt" => args.prompt = take_value(&mut iter, "--prompt")?,
            "--negative" => args.negative = Some(take_value(&mut iter, "--negative")?),
            "--image" => args
                .images
                .push(PathBuf::from(take_value(&mut iter, "--image")?)),
            "--output" => args.output = PathBuf::from(take_value(&mut iter, "--output")?),
            "--steps" => {
                args.steps = Some(parse_u32(&take_value(&mut iter, "--steps")?, "--steps")?)
            }
            "--width" => {
                args.width = Some(parse_u32(&take_value(&mut iter, "--width")?, "--width")?)
            }
            "--height" => {
                args.height = Some(parse_u32(&take_value(&mut iter, "--height")?, "--height")?)
            }
            "--frames" => {
                args.frames = Some(parse_u32(&take_value(&mut iter, "--frames")?, "--frames")?)
            }
            "--lyrics" => args.lyrics = Some(take_value(&mut iter, "--lyrics")?),
            "--duration" => {
                let value = take_value(&mut iter, "--duration")?;
                args.duration = Some(
                    value
                        .parse::<f64>()
                        .map_err(|_| format!("--duration expects a number, got {value:?}"))?,
                );
            }
            "--bpm" => args.bpm = Some(parse_u32(&take_value(&mut iter, "--bpm")?, "--bpm")?),
            "--keyscale" => args.keyscale = Some(take_value(&mut iter, "--keyscale")?),
            "--timesignature" => {
                args.timesignature = Some(take_value(&mut iter, "--timesignature")?)
            }
            "--language" | "--vocal-language" => {
                args.language = Some(take_value(&mut iter, "--language")?)
            }
            "--upscale-factor" => {
                args.upscale_factor = Some(parse_u32(
                    &take_value(&mut iter, "--upscale-factor")?,
                    "--upscale-factor",
                )?)
            }
            "--creativity" => {
                args.creativity = Some(parse_u32(
                    &take_value(&mut iter, "--creativity")?,
                    "--creativity",
                )?)
            }
            "--seed" => args.seed = Some(parse_u32(&take_value(&mut iter, "--seed")?, "--seed")?),
            "--cfg" => {
                let value = take_value(&mut iter, "--cfg")?;
                args.cfg = Some(
                    value
                        .parse::<f32>()
                        .map_err(|_| format!("--cfg expects a number, got {value:?}"))?,
                );
            }
            other => return Err(format!("unknown argument: {other}")),
        }
    }
    Ok(args)
}

#[actix_web::main]
async fn main() -> Result<()> {
    let raw: Vec<String> = std::env::args().skip(1).collect();
    if raw.iter().any(|arg| arg == "--help" || arg == "-h") {
        println!("{USAGE}");
        return Ok(());
    }
    let mut defaults = Args::default();
    if let Ok(url) = std::env::var("LOCALDIFF_URL") {
        defaults.url = url;
    }
    if let Ok(token) = std::env::var("LOCALDIFF_TOKEN") {
        if !token.is_empty() {
            defaults.token = Some(token);
        }
    }
    if let Ok(model) = std::env::var("LOCALDIFF_MODEL") {
        defaults.model = model;
    }
    let args = parse_args(raw, defaults).map_err(|msg| anyhow!("{msg}\n{USAGE}"))?;
    run(args).await
}

async fn run(args: Args) -> Result<()> {
    let uri: connectrpc::http::Uri = args
        .url
        .parse()
        .with_context(|| format!("invalid --url {}", args.url))?;
    let client_config = match &args.token {
        Some(token) => ClientConfig::new(uri.clone())
            .with_default_header("authorization", format!("Bearer {token}")),
        None => ClientConfig::new(uri.clone()),
    };
    let models = ModelsClient::new(HttpClient::plaintext(), client_config.clone());
    let jobs = JobsClient::new(HttpClient::plaintext(), client_config);

    prepare_model(&models, &args.model).await?;
    let spec = build_spec(&args)?;
    let response = jobs
        .submit_job(SubmitJobRequest {
            spec: MessageField::some(spec),
            ..Default::default()
        })
        .await
        .context("SubmitJob failed")?;
    let job_id = response.into_owned().job_id;
    println!("submitted {job_id}");

    let artifact = watch_job(&jobs, &job_id).await?;
    let url = resolve_url(&args.url, &artifact.url);
    download_artifact(&url, &args.output, &artifact, args.token.as_deref()).await?;
    println!("smoke ok: {} ({})", args.output.display(), artifact.url);
    Ok(())
}

async fn prepare_model(models: &ModelsClient<HttpClient>, model_key: &str) -> Result<()> {
    let mut stream = models
        .prepare_model(PrepareModelRequest {
            model_key: model_key.to_string(),
            ..Default::default()
        })
        .await
        .with_context(|| format!("PrepareModel failed for {model_key}"))?;
    let mut last_state = String::new();
    while let Some(message) = stream
        .message::<ModelEvent>()
        .await
        .context("PrepareModel stream error")?
    {
        let event = message.to_owned_message();
        if event.state != last_state {
            println!("model {}: {}", event.model_key, event.state);
            last_state = event.state.clone();
        }
        for part in &event.parts {
            println!(
                "  {}: {} ({:.0}%)",
                part.stage,
                part.detail,
                part.fraction * 100.0
            );
        }
        if event.state == "failed" {
            bail!("model load failed: {}", event.error);
        }
        if event.state == "ready" {
            return Ok(());
        }
    }
    bail!("PrepareModel stream closed before the model was ready")
}

fn build_spec(args: &Args) -> Result<JobSpec> {
    let mode = match args.mode.as_str() {
        "image" => Mode::IMAGE,
        "edit" => Mode::EDIT,
        "video" => Mode::VIDEO,
        "audio" => Mode::AUDIO,
        "upscale" => Mode::UPSCALE,
        other => bail!("--mode must be image, edit, video, audio, or upscale, got {other:?}"),
    };
    let mut spec = JobSpec {
        model_key: args.model.clone(),
        mode: mode.into(),
        prompt: args.prompt.clone(),
        negative_prompt: args.negative.clone().unwrap_or_default(),
        steps: args.steps,
        seed: args.seed,
        width: args.width,
        height: args.height,
        frames: args.frames,
        lyrics: args.lyrics.clone().unwrap_or_default(),
        duration_s: args.duration,
        bpm: args.bpm,
        keyscale: args.keyscale.clone().unwrap_or_default(),
        timesignature: args.timesignature.clone().unwrap_or_default(),
        vocal_language: args.language.clone().unwrap_or_default(),
        upscale_factor: args.upscale_factor.map(f64::from),
        creativity: args.creativity,
        cfg: args.cfg,
        ..Default::default()
    };
    let mut images = Vec::with_capacity(args.images.len());
    let mut total_image_bytes = 0usize;
    for image_path in &args.images {
        let bytes = std::fs::read(image_path)
            .with_context(|| format!("reading --image {}", image_path.display()))?;
        total_image_bytes = total_image_bytes.saturating_add(bytes.len());
        images.push(bytes);
    }
    if total_image_bytes > 16 * 1024 * 1024 {
        bail!("--image inputs are {total_image_bytes} bytes; the server limit is 16 MB");
    }
    if matches!(mode, Mode::UPSCALE) && images.len() != 1 {
        bail!("--mode upscale needs exactly one --image <path>");
    }
    if matches!(mode, Mode::EDIT) && images.is_empty() {
        bail!("--mode edit needs at least one --image <path>");
    }
    if !matches!(mode, Mode::EDIT | Mode::UPSCALE) && !images.is_empty() {
        bail!("--image is only supported with --mode edit or upscale");
    }
    if images.len() == 1 {
        spec.input_image = images.pop().expect("single image");
    } else if images.len() > 1 {
        spec.input_images = images;
    }
    Ok(spec)
}

async fn watch_job(jobs: &JobsClient<HttpClient>, job_id: &str) -> Result<Artifact> {
    let mut stream = jobs
        .watch_job(WatchJobRequest {
            job_id: job_id.to_string(),
            ..Default::default()
        })
        .await
        .context("WatchJob failed")?;
    let mut last_status = None;
    let mut last_stage = String::new();
    loop {
        let message = stream
            .message::<JobEvent>()
            .await
            .context("WatchJob stream error")?
            .ok_or_else(|| anyhow!("WatchJob stream closed before the job finished"))?;
        let event = message.to_owned_message();
        match event.kind {
            Some(Kind::Snapshot(snapshot)) => {
                let status = snapshot
                    .status
                    .as_known()
                    .unwrap_or(JobStatus::JOB_STATUS_UNSPECIFIED);
                if last_status != Some(status) {
                    println!("job status: {}", status_name(status));
                    last_status = Some(status);
                }
            }
            Some(Kind::Progress(progress)) => {
                if progress.stage != last_stage || progress.step == progress.total_steps {
                    println!(
                        "  {} {:.0}% {}",
                        progress.stage,
                        progress.fraction * 100.0,
                        progress.detail
                    );
                    last_stage = progress.stage.clone();
                }
            }
            Some(Kind::Finished(finished)) => {
                let status = finished
                    .status
                    .as_known()
                    .unwrap_or(JobStatus::JOB_STATUS_UNSPECIFIED);
                match status {
                    JobStatus::DONE => {
                        return finished
                            .artifact
                            .as_option()
                            .cloned()
                            .ok_or_else(|| anyhow!("finished job has no artifact"));
                    }
                    JobStatus::CANCELLED => bail!("job cancelled: {}", finished.error),
                    other => bail!("job finished as {}: {}", status_name(other), finished.error),
                }
            }
            None => {}
        }
    }
}

fn status_name(status: JobStatus) -> &'static str {
    match status {
        JobStatus::QUEUED => "QUEUED",
        JobStatus::LOADING_MODEL => "LOADING_MODEL",
        JobStatus::RUNNING => "RUNNING",
        JobStatus::SAVING => "SAVING",
        JobStatus::DONE => "DONE",
        JobStatus::FAILED => "FAILED",
        JobStatus::CANCELLED => "CANCELLED",
        _ => "UNSPECIFIED",
    }
}

fn resolve_url(base: &str, path: &str) -> String {
    if path.starts_with("http://") || path.starts_with("https://") {
        return path.to_string();
    }
    let base = base.trim_end_matches('/');
    if path.starts_with('/') {
        format!("{base}{path}")
    } else {
        format!("{base}/{path}")
    }
}

async fn download_artifact(
    url: &str,
    output: &Path,
    artifact: &Artifact,
    token: Option<&str>,
) -> Result<()> {
    let client = awc::Client::new();
    let mut request = client.get(url);
    if let Some(token) = token {
        request = request.insert_header(("Authorization", format!("Bearer {token}")));
    }
    let mut response = request
        .send()
        .await
        .map_err(|err| anyhow!("GET {url} failed: {err}"))?;
    let status = response.status();
    if !status.is_success() {
        bail!("GET {url} returned {status}");
    }
    let content_type = response
        .headers()
        .get("content-type")
        .and_then(|value| value.to_str().ok())
        .unwrap_or("")
        .to_string();
    let body = response
        .body()
        .limit(64 * 1024 * 1024)
        .await
        .map_err(|err| anyhow!("reading {url} failed: {err}"))?;
    if body.is_empty() {
        bail!("artifact at {url} is empty");
    }
    if let Some(parent) = output.parent() {
        if !parent.as_os_str().is_empty() {
            std::fs::create_dir_all(parent)
                .with_context(|| format!("creating {}", parent.display()))?;
        }
    }
    std::fs::write(output, &body).with_context(|| format!("writing {}", output.display()))?;

    let is_png_bytes = body.starts_with(b"\x89PNG\r\n\x1a\n");
    if artifact.mime_type == "image/png" || is_png_bytes {
        let (width, height) =
            png_dimensions(&body).ok_or_else(|| anyhow!("downloaded image is not a valid PNG"))?;
        if artifact.width != 0 && artifact.width != width {
            bail!(
                "artifact width {} does not match PNG width {width}",
                artifact.width
            );
        }
        if artifact.height != 0 && artifact.height != height {
            bail!(
                "artifact height {} does not match PNG height {height}",
                artifact.height
            );
        }
        println!(
            "downloaded PNG {width}x{height}, {} bytes, content-type {}",
            body.len(),
            content_type
        );
    } else {
        println!(
            "downloaded {} bytes, mime {}, content-type {}",
            body.len(),
            artifact.mime_type,
            content_type
        );
    }
    Ok(())
}

fn png_dimensions(data: &[u8]) -> Option<(u32, u32)> {
    if data.len() < 24 || &data[..8] != b"\x89PNG\r\n\x1a\n" || &data[12..16] != b"IHDR" {
        return None;
    }
    let width = u32::from_be_bytes(data[16..20].try_into().ok()?);
    let height = u32::from_be_bytes(data[20..24].try_into().ok()?);
    Some((width, height))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(items: &[&str]) -> Vec<String> {
        items.iter().map(|s| (*s).to_string()).collect()
    }

    #[test]
    fn parses_video_arguments() {
        let args = parse_args(
            strings(&[
                "--model",
                "wan-2.1-1.3b",
                "--mode",
                "VIDEO",
                "--frames",
                "17",
                "--output",
                "out.mp4",
            ]),
            Args::default(),
        )
        .unwrap();
        let spec = build_spec(&args).unwrap();
        assert_eq!(spec.mode, Mode::VIDEO);
        assert_eq!(spec.frames, Some(17));
        assert_eq!(spec.model_key, "wan-2.1-1.3b");
    }

    #[test]
    fn parses_upscale_arguments() {
        let path = std::env::temp_dir().join(format!(
            "localdiff-smoke-upscale-{}.png",
            std::process::id()
        ));
        std::fs::write(&path, b"input").unwrap();
        let args = parse_args(
            strings(&[
                "--model",
                "kandinsky-imagesr-2.0",
                "--mode",
                "upscale",
                "--image",
                path.to_str().unwrap(),
                "--upscale-factor",
                "4",
                "--creativity",
                "6",
                "--output",
                "out.png",
            ]),
            Args::default(),
        )
        .unwrap();
        let spec = build_spec(&args).unwrap();
        let _ = std::fs::remove_file(&path);
        assert_eq!(spec.mode, Mode::UPSCALE);
        assert_eq!(spec.upscale_factor, Some(4.0));
        assert_eq!(spec.creativity, Some(6));
        assert_eq!(spec.model_key, "kandinsky-imagesr-2.0");
        assert_eq!(spec.input_image, b"input");
    }

    #[test]
    fn parses_audio_arguments() {
        let args = parse_args(
            strings(&[
                "--model",
                "ace-step-1.5-xl-turbo",
                "--mode",
                "audio",
                "--token",
                "smoke-token",
                "--lyrics",
                "[Verse]\nhello",
                "--duration",
                "10",
                "--output",
                "out.mp3",
            ]),
            Args::default(),
        )
        .unwrap();
        let spec = build_spec(&args).unwrap();
        assert_eq!(spec.mode, Mode::AUDIO);
        assert_eq!(spec.lyrics, "[Verse]\nhello");
        assert_eq!(spec.duration_s, Some(10.0));
        assert_eq!(spec.model_key, "ace-step-1.5-xl-turbo");
        assert_eq!(args.token.as_deref(), Some("smoke-token"));
    }

    #[test]
    fn parses_edit_arguments() {
        let args = parse_args(
            strings(&[
                "--url",
                "http://127.0.0.1:9000",
                "--model",
                "qwen-image-2.1-turbo",
                "--mode",
                "EDIT",
                "--prompt",
                "make it blue",
                "--negative",
                "blurry",
                "--image",
                "in.png",
                "--output",
                "out.png",
                "--steps",
                "2",
                "--width",
                "512",
                "--height",
                "768",
                "--frames",
                "17",
                "--seed",
                "42",
                "--cfg",
                "4.5",
            ]),
            Args::default(),
        )
        .expect("parse args");
        assert_eq!(args.url, "http://127.0.0.1:9000");
        assert_eq!(args.mode, "edit");
        assert_eq!(args.negative.as_deref(), Some("blurry"));
        assert_eq!(args.images, vec![PathBuf::from("in.png")]);
        assert_eq!(args.output, PathBuf::from("out.png"));
        assert_eq!(args.steps, Some(2));
        assert_eq!(args.width, Some(512));
        assert_eq!(args.height, Some(768));
        assert_eq!(args.frames, Some(17));
        assert_eq!(args.seed, Some(42));
        assert_eq!(args.cfg, Some(4.5));
    }

    #[test]
    fn parses_repeated_edit_images_and_ace_arguments() {
        let first =
            std::env::temp_dir().join(format!("localdiff-smoke-edit-a-{}.png", std::process::id()));
        let second =
            std::env::temp_dir().join(format!("localdiff-smoke-edit-b-{}.jpg", std::process::id()));
        std::fs::write(&first, b"first").unwrap();
        std::fs::write(&second, b"second").unwrap();
        let edit = parse_args(
            strings(&[
                "--mode",
                "edit",
                "--image",
                first.to_str().unwrap(),
                "--image",
                second.to_str().unwrap(),
            ]),
            Args::default(),
        )
        .unwrap();
        let spec = build_spec(&edit).unwrap();
        let _ = std::fs::remove_file(&first);
        let _ = std::fs::remove_file(&second);
        assert!(spec.input_image.is_empty());
        assert_eq!(
            spec.input_images,
            vec![b"first".to_vec(), b"second".to_vec()]
        );

        let audio = parse_args(
            strings(&[
                "--mode",
                "audio",
                "--bpm",
                "120",
                "--keyscale",
                "D major",
                "--timesignature",
                "3/4",
                "--language",
                "es",
            ]),
            Args::default(),
        )
        .unwrap();
        let spec = build_spec(&audio).unwrap();
        assert_eq!(spec.bpm, Some(120));
        assert_eq!(spec.keyscale, "D major");
        assert_eq!(spec.timesignature, "3/4");
        assert_eq!(spec.vocal_language, "es");
    }

    #[test]
    fn rejects_bad_arguments() {
        assert!(parse_args(strings(&["--nope"]), Args::default()).is_err());
        assert!(parse_args(strings(&["--steps", "abc"]), Args::default()).is_err());
        assert!(parse_args(strings(&["--url"]), Args::default()).is_err());
    }

    #[test]
    fn resolves_relative_and_absolute_artifact_urls() {
        assert_eq!(
            resolve_url("http://127.0.0.1:7564/", "/media/job/output.png"),
            "http://127.0.0.1:7564/media/job/output.png"
        );
        assert_eq!(
            resolve_url("https://example.test/", "https://cdn.test/a.png"),
            "https://cdn.test/a.png"
        );
    }

    #[test]
    fn parses_png_dimensions() {
        let mut png = vec![0u8; 24];
        png[..8].copy_from_slice(b"\x89PNG\r\n\x1a\n");
        png[8..12].copy_from_slice(&13u32.to_be_bytes());
        png[12..16].copy_from_slice(b"IHDR");
        png[16..20].copy_from_slice(&512u32.to_be_bytes());
        png[20..24].copy_from_slice(&768u32.to_be_bytes());
        assert_eq!(png_dimensions(&png), Some((512, 768)));
        assert_eq!(png_dimensions(b"not a png"), None);
    }
}
