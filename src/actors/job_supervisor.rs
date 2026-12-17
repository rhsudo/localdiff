use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};

use buffa::MessageField;
use ractor::{Actor, ActorProcessingErr, ActorRef, RpcReplyPort, call_t};
use tokio::sync::broadcast;
use tracing::Instrument;

use crate::actors::model_supervisor::ModelSupervisorMsg;
use crate::config::Config;
use crate::error::ApiError;
use crate::proto::localdiff::v1::job_event::Kind;
use crate::proto::localdiff::v1::{
    Artifact, JobEvent, JobFinished, JobSnapshot, JobSpec, JobStatus, JobSummary, Mode, Progress,
};
use crate::runner::RunnerOutcome;

pub struct JobSupervisor;

pub struct JobSupervisorArgs {
    pub config: Arc<Config>,
    pub model_supervisor: ActorRef<ModelSupervisorMsg>,
}

pub struct WatchStart {
    pub snapshot: JobSnapshot,
    pub finished: Option<JobFinished>,
    pub rx: Option<broadcast::Receiver<JobEvent>>,
}

pub enum JobSupervisorMsg {
    Submit(JobSpec, RpcReplyPort<Result<String, ApiError>>),
    Watch(String, RpcReplyPort<Result<WatchStart, ApiError>>),
    Cancel(String, RpcReplyPort<Result<(), ApiError>>),
    List(RpcReplyPort<Vec<JobSummary>>),
    Get(String, RpcReplyPort<Result<JobSummary, ApiError>>),
    Delete(String, RpcReplyPort<Result<(), ApiError>>),
    DeleteFinished(RpcReplyPort<Result<u32, ApiError>>),
    ResolveArtifact(String, String, RpcReplyPort<bool>),
    RunnerProgress {
        job_id: String,
        progress: Progress,
    },
    RunnerResult {
        job_id: String,
        result: RunnerOutcome,
    },
    RunnerCrashed {
        job_id: String,
        error: String,
    },
    LoadFailed {
        job_id: String,
        error: String,
    },
    GenerationStarted {
        job_id: String,
        result: Result<(), String>,
    },
    Shutdown(RpcReplyPort<()>),
}

struct JobRecord {
    spec: JobSpec,
    input_files: Vec<String>,
    status: JobStatus,
    progress: Option<Progress>,
    artifact: Option<Artifact>,
    artifact_file: Option<String>,
    error: Option<String>,
    finished: Option<JobFinished>,
    created_at_ms: i64,
    finished_at_ms: i64,
    tx: broadcast::Sender<JobEvent>,
    events_file: std::fs::File,
    output_dir: PathBuf,
}

pub struct JobSupervisorState {
    config: Arc<Config>,
    data_dir: PathBuf,
    model_supervisor: ActorRef<ModelSupervisorMsg>,
    jobs: HashMap<String, JobRecord>,
    queue: VecDeque<String>,
    active: Option<String>,
}

fn now_unix_ms() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_millis() as i64)
        .unwrap_or(0)
}

fn validate_source(raw: &str) -> Result<(), ApiError> {
    match raw.trim() {
        "" | "api" | "ui" | "mcp" => Ok(()),
        other => Err(ApiError::InvalidArgument(format!(
            "source must be ui, mcp, or api, got {other:?}"
        ))),
    }
}

fn normalized_source(raw: &str) -> String {
    match raw.trim() {
        "" => "api".to_string(),
        other => other.to_string(),
    }
}

fn loaded_source(raw: &str) -> String {
    match raw.trim() {
        "ui" | "mcp" | "api" => raw.trim().to_string(),
        _ => "api".to_string(),
    }
}

const ACE_BPM_MIN: u32 = 30;
const ACE_BPM_MAX: u32 = 300;
const ACE_KEY_ROOTS: [&str; 12] = [
    "C", "C#", "D", "Eb", "E", "F", "F#", "G", "Ab", "A", "Bb", "B",
];
const ACE_TIME_SIGNATURES: [&str; 4] = ["2/4", "3/4", "4/4", "6/8"];
const ACE_LANGUAGES: [&str; 19] = [
    "en", "es", "fr", "de", "it", "pt", "zh", "ja", "ko", "hi", "bn", "ar", "tr", "th", "vi", "sv",
    "nl", "pl", "he",
];

fn is_valid_keyscale(value: &str) -> bool {
    let Some((root, quality)) = value.split_once(' ') else {
        return false;
    };
    ACE_KEY_ROOTS.contains(&root) && matches!(quality, "major" | "minor")
}

fn validate_ace_options(spec: &JobSpec) -> Result<(), ApiError> {
    if let Some(bpm) = spec.bpm
        && !(ACE_BPM_MIN..=ACE_BPM_MAX).contains(&bpm)
    {
        return Err(ApiError::InvalidArgument(format!(
            "parameter bpm must be between {ACE_BPM_MIN} and {ACE_BPM_MAX}, got {bpm}"
        )));
    }
    if !spec.keyscale.is_empty() && !is_valid_keyscale(&spec.keyscale) {
        return Err(ApiError::InvalidArgument(format!(
            "invalid keyscale {:?}: expected a key like C major, F# minor, or Bb major",
            spec.keyscale
        )));
    }
    if !spec.timesignature.is_empty() && !ACE_TIME_SIGNATURES.contains(&spec.timesignature.as_str())
    {
        return Err(ApiError::InvalidArgument(format!(
            "invalid timesignature {:?}: expected one of {}",
            spec.timesignature,
            ACE_TIME_SIGNATURES.join(", ")
        )));
    }
    if !spec.vocal_language.is_empty() && !ACE_LANGUAGES.contains(&spec.vocal_language.as_str()) {
        return Err(ApiError::InvalidArgument(format!(
            "invalid vocal_language {:?}: expected a supported language code",
            spec.vocal_language
        )));
    }
    Ok(())
}

fn image_extension(bytes: &[u8]) -> &'static str {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        "png"
    } else if bytes.starts_with(&[0xff, 0xd8, 0xff]) {
        "jpg"
    } else if bytes.len() >= 12 && &bytes[0..4] == b"RIFF" && &bytes[8..12] == b"WEBP" {
        "webp"
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        "gif"
    } else {
        "bin"
    }
}

fn write_input_images(output_dir: &Path, images: &[Vec<u8>]) -> std::io::Result<Vec<String>> {
    let mut files = Vec::with_capacity(images.len());
    for (index, bytes) in images.iter().enumerate() {
        let file = format!("input_image_{}.{}", index + 1, image_extension(bytes));
        std::fs::write(output_dir.join(&file), bytes)?;
        files.push(file);
    }
    Ok(files)
}

fn mode_name(mode: Mode) -> Option<&'static str> {
    match mode {
        Mode::IMAGE => Some("image"),
        Mode::EDIT => Some("edit"),
        Mode::VIDEO => Some("video"),
        Mode::AUDIO => Some("audio"),
        Mode::UPSCALE => Some("upscale"),
        _ => None,
    }
}

fn provided_param(spec: &JobSpec, name: &str) -> Option<f64> {
    match name {
        "steps" => spec.steps.map(f64::from),
        "frames" => spec.frames.map(f64::from),
        "duration_s" => spec.duration_s,
        "upscale_factor" => spec.upscale_factor,
        "creativity" => spec.creativity.map(f64::from),
        "cfg" => spec.cfg.map(f64::from),
        "lora_scale" => spec.lora_scale.map(f64::from),
        "width" => spec.width.map(f64::from),
        "height" => spec.height.map(f64::from),
        "seed" => spec.seed.map(f64::from),
        _ => None,
    }
}

pub fn validate_job_spec(config: &Config, spec: &JobSpec) -> Result<(), ApiError> {
    let model = config
        .models
        .get(&spec.model_key)
        .ok_or_else(|| ApiError::NotFound(format!("unknown model: {}", spec.model_key)))?;

    let mode = spec
        .mode
        .as_known()
        .and_then(|mode| mode_name(mode))
        .ok_or_else(|| ApiError::InvalidArgument("mode is required".to_string()))?;
    if !model.modes.iter().any(|supported| supported == mode) {
        return Err(ApiError::InvalidArgument(format!(
            "model {} does not support mode {mode}",
            spec.model_key
        )));
    }

    validate_source(&spec.source)?;
    if !spec.input_image.is_empty() && !spec.input_images.is_empty() {
        return Err(ApiError::InvalidArgument(
            "provide either input_image or input_images, not both".to_string(),
        ));
    }
    let max_bytes = config.server.max_upload_mb.saturating_mul(1024 * 1024);
    let mut total_image_bytes = spec.input_image.len();
    for (index, image) in spec.input_images.iter().enumerate() {
        if image.is_empty() {
            return Err(ApiError::InvalidArgument(format!(
                "input_images[{index}] is empty"
            )));
        }
        total_image_bytes = total_image_bytes.saturating_add(image.len());
    }
    if total_image_bytes > max_bytes {
        return Err(ApiError::ResourceExhausted(format!(
            "input images are {total_image_bytes} bytes; the limit is {} MB",
            config.server.max_upload_mb
        )));
    }
    let image_count = if spec.input_image.is_empty() {
        spec.input_images.len()
    } else {
        1
    };
    match mode {
        "edit" if image_count == 0 => {
            return Err(ApiError::InvalidArgument(
                "edit mode requires at least one input image".to_string(),
            ));
        }
        "edit" => {
            if let Some(max) = model.max_input_images
                && image_count > max
            {
                return Err(ApiError::InvalidArgument(format!(
                    "model {} accepts at most {max} reference images for edit, got {image_count}",
                    spec.model_key
                )));
            }
        }
        "upscale" if image_count != 1 => {
            return Err(ApiError::InvalidArgument(format!(
                "upscale mode requires exactly one input image, got {image_count}"
            )));
        }
        _ => {}
    }
    validate_ace_options(spec)?;

    for (name, bounds) in &model.params {
        if let Some(value) = provided_param(spec, name) {
            if !value.is_finite() || value < bounds.min || value > bounds.max {
                return Err(ApiError::InvalidArgument(format!(
                    "parameter {name} must be between {} and {}, got {value}",
                    bounds.min, bounds.max
                )));
            }
            if name == "upscale_factor"
                && (value.fract() != 0.0 || !matches!(value as i64, 1 | 2 | 4))
            {
                return Err(ApiError::InvalidArgument(format!(
                    "parameter upscale_factor must be 1, 2, or 4, got {value}"
                )));
            }
        }
    }
    Ok(())
}

/// Rebuild terminal jobs from `data/jobs/<id>/events.jsonl` so /media and WatchJob
/// keep working after a server restart. Artifacts are retained on disk; jobs are
/// otherwise in-memory, so only finished jobs are eligible for rehydration.
fn load_historical_jobs(data_dir: &Path, auth_token: Option<&str>) -> HashMap<String, JobRecord> {
    let mut loaded = HashMap::new();
    let Ok(entries) = std::fs::read_dir(data_dir.join("jobs")) else {
        return loaded;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        if !file_type.is_dir() {
            continue;
        }
        let job_id = entry.file_name().to_string_lossy().to_string();
        if uuid::Uuid::parse_str(&job_id).is_err() {
            continue;
        }
        let events_path = entry.path().join("events.jsonl");
        let Ok(raw) = std::fs::read_to_string(&events_path) else {
            continue;
        };
        let mut snapshot: Option<JobSnapshot> = None;
        let mut finished: Option<JobFinished> = None;
        for line in raw.lines() {
            if line.trim().is_empty() {
                continue;
            }
            let Ok(event) = serde_json::from_str::<JobEvent>(line) else {
                continue;
            };
            match event.kind {
                Some(Kind::Snapshot(value)) => snapshot = Some(*value),
                Some(Kind::Finished(value)) => finished = Some(*value),
                _ => {}
            }
        }
        let (Some(snapshot), Some(mut finished)) = (snapshot, finished) else {
            continue;
        };
        let status = finished
            .status
            .as_known()
            .unwrap_or(JobStatus::JOB_STATUS_UNSPECIFIED);
        if !matches!(
            status,
            JobStatus::DONE | JobStatus::FAILED | JobStatus::CANCELLED
        ) {
            continue;
        }
        let mut artifact = finished.artifact.as_option().cloned();
        let artifact_file = artifact.as_ref().and_then(|artifact| {
            let path = artifact.url.split('?').next().unwrap_or(&artifact.url);
            let file = path.rsplit('/').next()?;
            if crate::runner::validate_basename(file) {
                Some(file.to_string())
            } else {
                None
            }
        });
        if status == JobStatus::DONE {
            let Some(file) = artifact_file.as_ref() else {
                continue;
            };
            if !entry.path().join(file).is_file() {
                continue;
            }
        }
        if let (Some(file), Some(artifact_ref)) = (artifact_file.as_ref(), artifact.as_mut()) {
            artifact_ref.url = crate::api::auth::media_url(&job_id, file, auth_token);
            finished.artifact = buffa::MessageField::some(artifact_ref.clone());
        }
        let Ok(events_file) = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&events_path)
        else {
            continue;
        };
        let event_mtime_ms = std::fs::metadata(&events_path)
            .ok()
            .and_then(|meta| meta.modified().ok())
            .and_then(|time| time.duration_since(UNIX_EPOCH).ok())
            .map(|duration| duration.as_millis() as i64)
            .unwrap_or(0);
        let mut spec = snapshot.spec.as_option().cloned().unwrap_or_default();
        spec.input_image.clear();
        spec.input_images.clear();
        let source = loaded_source(&spec.source);
        spec.source = source;
        let progress = snapshot.progress.as_option().cloned();
        let input_files = snapshot
            .input_files
            .iter()
            .filter(|file| {
                crate::runner::validate_basename(file) && entry.path().join(file).is_file()
            })
            .cloned()
            .collect();
        let created_at_ms = if snapshot.created_at_ms > 0 {
            snapshot.created_at_ms
        } else {
            event_mtime_ms
        };
        let finished_at_ms = if snapshot.finished_at_ms > 0 {
            snapshot.finished_at_ms
        } else {
            event_mtime_ms
        };
        let error = if finished.error.is_empty() {
            None
        } else {
            Some(finished.error.clone())
        };
        let tx = broadcast::channel(16).0;
        loaded.insert(
            job_id,
            JobRecord {
                spec,
                input_files,
                status,
                progress,
                artifact,
                artifact_file,
                error,
                finished: Some(finished),
                created_at_ms,
                finished_at_ms,
                tx,
                events_file,
                output_dir: entry.path(),
            },
        );
    }
    loaded
}

fn build_snapshot(record: &JobRecord) -> JobSnapshot {
    JobSnapshot {
        spec: MessageField::some(record.spec.clone()),
        status: record.status.into(),
        progress: record
            .progress
            .clone()
            .map(MessageField::some)
            .unwrap_or_default(),
        created_at_ms: record.created_at_ms,
        finished_at_ms: record.finished_at_ms,
        input_files: record.input_files.clone(),
        ..Default::default()
    }
}

fn summary_for(job_id: &str, record: &JobRecord, auth_token: Option<&str>) -> JobSummary {
    let artifact = record.artifact_file.as_ref().map(|file| {
        let base = record.artifact.as_ref();
        Artifact {
            url: crate::api::auth::media_url(job_id, file, auth_token),
            mime_type: base
                .map(|artifact| artifact.mime_type.clone())
                .unwrap_or_else(|| {
                    mime_guess::from_path(file.as_str())
                        .first_or_octet_stream()
                        .to_string()
                }),
            width: base.map(|artifact| artifact.width).unwrap_or(0),
            height: base.map(|artifact| artifact.height).unwrap_or(0),
            duration_s: base.map(|artifact| artifact.duration_s).unwrap_or(0.0),
            bytes: base.map(|artifact| artifact.bytes).unwrap_or_else(|| {
                std::fs::metadata(record.output_dir.join(file))
                    .map(|meta| meta.len())
                    .unwrap_or(0)
            }),
            ..Default::default()
        }
    });
    let input_artifacts = record
        .input_files
        .iter()
        .map(|file| Artifact {
            url: crate::api::auth::media_url(job_id, file, auth_token),
            mime_type: mime_guess::from_path(file.as_str())
                .first_or_octet_stream()
                .to_string(),
            bytes: std::fs::metadata(record.output_dir.join(file))
                .map(|meta| meta.len())
                .unwrap_or(0),
            ..Default::default()
        })
        .collect();
    JobSummary {
        job_id: job_id.to_string(),
        spec: MessageField::some(record.spec.clone()),
        status: record.status.into(),
        progress: record
            .progress
            .clone()
            .map(MessageField::some)
            .unwrap_or_default(),
        artifact: artifact.map(MessageField::some).unwrap_or_default(),
        input_artifacts,
        error: record.error.clone().unwrap_or_default(),
        source: record.spec.source.clone(),
        created_at_ms: record.created_at_ms,
        finished_at_ms: record.finished_at_ms,
        ..Default::default()
    }
}

fn delete_finished_job(state: &mut JobSupervisorState, job_id: &str) -> Result<(), ApiError> {
    let Some(record) = state.jobs.get(job_id) else {
        return Err(ApiError::NotFound(format!("unknown job: {job_id}")));
    };
    if record.finished.is_none() {
        return Err(ApiError::FailedPrecondition(
            "cancel the job before deleting it".to_string(),
        ));
    }
    let output_dir = record.output_dir.clone();
    match std::fs::remove_dir_all(&output_dir) {
        Ok(()) => {}
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => {
            return Err(ApiError::Internal(format!(
                "failed to delete job directory {}: {err}",
                output_dir.display()
            )));
        }
    }
    state.jobs.remove(job_id);
    Ok(())
}

/// Re-mint a completed job's signed media URL at Watch time so long-lived
/// records and rehydrated jobs never serve an expired token.
fn refresh_finished_artifact_url(
    job_id: &str,
    finished: &mut Option<JobFinished>,
    artifact_file: Option<&str>,
    auth_token: Option<&str>,
) {
    let (Some(finished), Some(file)) = (finished.as_mut(), artifact_file) else {
        return;
    };
    let Some(artifact) = finished.artifact.as_option_mut() else {
        return;
    };
    artifact.url = crate::api::auth::media_url(job_id, file, auth_token);
}

fn snapshot_event(job_id: &str, record: &JobRecord) -> JobEvent {
    JobEvent {
        job_id: job_id.to_string(),
        kind: Some(Kind::Snapshot(Box::new(build_snapshot(record)))),
        ..Default::default()
    }
}

fn write_event(record: &mut JobRecord, event: JobEvent) {
    if let Ok(line) = serde_json::to_string(&event) {
        use std::io::Write;
        let _ = writeln!(record.events_file, "{line}");
        let _ = record.events_file.flush();
    }
    let _ = record.tx.send(event);
}

fn emit_snapshot(state: &mut JobSupervisorState, job_id: &str) {
    let Some(record) = state.jobs.get_mut(job_id) else {
        return;
    };
    let event = snapshot_event(job_id, record);
    write_event(record, event);
}

fn start_next(myself: &ActorRef<JobSupervisorMsg>, state: &mut JobSupervisorState) {
    if state.active.is_some() {
        return;
    }
    let Some(job_id) = state.queue.pop_front() else {
        return;
    };

    let (spec, output_dir, input_files) = {
        let Some(record) = state.jobs.get_mut(&job_id) else {
            return;
        };
        record.status = JobStatus::LOADING_MODEL;
        let event = snapshot_event(&job_id, record);
        write_event(record, event);
        (
            record.spec.clone(),
            record.output_dir.clone(),
            record.input_files.clone(),
        )
    };
    state.active = Some(job_id.clone());

    let model_supervisor = state.model_supervisor.clone();
    let myself_task = myself.clone();
    let span_model_key = spec.model_key.clone();
    let span = tracing::info_span!(
        "job",
        job_id = %job_id,
        model_key = %span_model_key
    );
    tokio::spawn(
        async move {
            tracing::info!("job task started");
            let model_key = spec.model_key.clone();
            let loaded = call_t!(
                model_supervisor,
                ModelSupervisorMsg::EnsureLoaded,
                3_600_000,
                model_key.clone(),
                job_id.clone()
            );
            match loaded {
                Ok(Ok(())) => {
                    let started = call_t!(
                        model_supervisor,
                        ModelSupervisorMsg::StartGeneration,
                        10_000,
                        model_key,
                        job_id.clone(),
                        spec,
                        output_dir,
                        input_files
                    );
                    let result = match started {
                        Ok(inner) => inner,
                        Err(err) => Err(format!("model supervisor call failed: {err}")),
                    };
                    let _ =
                        myself_task.cast(JobSupervisorMsg::GenerationStarted { job_id, result });
                }
                Ok(Err(error)) => {
                    let _ = myself_task.cast(JobSupervisorMsg::LoadFailed { job_id, error });
                }
                Err(err) => {
                    let _ = myself_task.cast(JobSupervisorMsg::LoadFailed {
                        job_id,
                        error: format!("model supervisor call failed: {err}"),
                    });
                }
            }
        }
        .instrument(span),
    );
}

fn fail_job(
    myself: &ActorRef<JobSupervisorMsg>,
    state: &mut JobSupervisorState,
    job_id: &str,
    error: String,
) {
    {
        let Some(record) = state.jobs.get_mut(job_id) else {
            return;
        };
        if record.finished.is_some() {
            return;
        }
        record.status = JobStatus::FAILED;
        record.error = Some(error.clone());
        record.finished_at_ms = now_unix_ms();
        let finished = JobFinished {
            status: JobStatus::FAILED.into(),
            error,
            ..Default::default()
        };
        record.finished = Some(finished.clone());
        let snapshot = snapshot_event(job_id, record);
        write_event(record, snapshot);
        let finished_event = JobEvent {
            job_id: job_id.to_string(),
            kind: Some(Kind::Finished(Box::new(finished))),
            ..Default::default()
        };
        write_event(record, finished_event);
    }
    if state.active.as_deref() == Some(job_id) {
        state.active = None;
        start_next(myself, state);
    }
}

fn complete_job(
    myself: &ActorRef<JobSupervisorMsg>,
    state: &mut JobSupervisorState,
    job_id: &str,
    outcome: RunnerOutcome,
) {
    match outcome {
        RunnerOutcome::Artifact {
            file,
            mime_type,
            width,
            height,
            duration_s,
            bytes,
        } => {
            let url = crate::api::auth::media_url(
                job_id,
                &file,
                state.config.server.auth_token.as_deref(),
            );
            let artifact = Artifact {
                url,
                mime_type,
                width,
                height,
                duration_s,
                bytes,
                ..Default::default()
            };
            {
                let Some(record) = state.jobs.get_mut(job_id) else {
                    return;
                };
                if record.finished.is_some() {
                    return;
                }
                record.status = JobStatus::SAVING;
                let saving_snapshot = snapshot_event(job_id, record);
                write_event(record, saving_snapshot);

                record.status = JobStatus::DONE;
                record.artifact_file = Some(file);
                record.artifact = Some(artifact.clone());
                record.finished_at_ms = now_unix_ms();
                let finished = JobFinished {
                    status: JobStatus::DONE.into(),
                    artifact: MessageField::some(artifact),
                    ..Default::default()
                };
                record.finished = Some(finished.clone());
                let done_snapshot = snapshot_event(job_id, record);
                write_event(record, done_snapshot);
                let finished_event = JobEvent {
                    job_id: job_id.to_string(),
                    kind: Some(Kind::Finished(Box::new(finished))),
                    ..Default::default()
                };
                write_event(record, finished_event);
            }
            if state.active.as_deref() == Some(job_id) {
                state.active = None;
                start_next(myself, state);
            }
        }
        RunnerOutcome::Error(error) => fail_job(myself, state, job_id, error),
    }
}

fn cancel_record(state: &mut JobSupervisorState, job_id: &str) {
    let Some(record) = state.jobs.get_mut(job_id) else {
        return;
    };
    if record.finished.is_some() {
        return;
    }
    record.status = JobStatus::CANCELLED;
    record.error = Some("cancelled".to_string());
    record.finished_at_ms = now_unix_ms();
    let finished = JobFinished {
        status: JobStatus::CANCELLED.into(),
        error: "cancelled".to_string(),
        ..Default::default()
    };
    record.finished = Some(finished.clone());
    let snapshot = snapshot_event(job_id, record);
    write_event(record, snapshot);
    let finished_event = JobEvent {
        job_id: job_id.to_string(),
        kind: Some(Kind::Finished(Box::new(finished))),
        ..Default::default()
    };
    write_event(record, finished_event);
}

impl Actor for JobSupervisor {
    type Msg = JobSupervisorMsg;
    type State = JobSupervisorState;
    type Arguments = JobSupervisorArgs;

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let data_dir = args.config.server.data_dir.clone();
        let jobs = load_historical_jobs(&data_dir, args.config.server.auth_token.as_deref());
        Ok(JobSupervisorState {
            data_dir,
            config: args.config,
            model_supervisor: args.model_supervisor,
            jobs,
            queue: VecDeque::new(),
            active: None,
        })
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            JobSupervisorMsg::Submit(mut spec, reply) => {
                if let Err(err) = validate_source(&spec.source) {
                    let _ = reply.send(Err(err));
                    return Ok(());
                }
                spec.source = normalized_source(&spec.source);
                if let Err(err) = validate_job_spec(&state.config, &spec) {
                    let _ = reply.send(Err(err));
                    return Ok(());
                }
                if state.queue.len() >= state.config.server.max_queue {
                    let _ = reply.send(Err(ApiError::ResourceExhausted(format!(
                        "job queue is full (max {})",
                        state.config.server.max_queue
                    ))));
                    return Ok(());
                }

                let job_id = uuid::Uuid::new_v4().to_string();
                tracing::info!(
                    job_id = %job_id,
                    model_key = %spec.model_key,
                    source = %spec.source,
                    "job submitted"
                );
                let output_dir = state.data_dir.join("jobs").join(&job_id);
                if let Err(err) = std::fs::create_dir_all(&output_dir) {
                    let _ = reply.send(Err(ApiError::Internal(format!(
                        "failed to create job directory: {err}"
                    ))));
                    return Ok(());
                }
                let images: Vec<Vec<u8>> = if !spec.input_image.is_empty() {
                    vec![std::mem::take(&mut spec.input_image)]
                } else {
                    std::mem::take(&mut spec.input_images)
                };
                let input_files = match write_input_images(&output_dir, &images) {
                    Ok(files) => files,
                    Err(err) => {
                        let _ = std::fs::remove_dir_all(&output_dir);
                        let _ = reply.send(Err(ApiError::Internal(format!(
                            "failed to store input images: {err}"
                        ))));
                        return Ok(());
                    }
                };
                let events_file = match std::fs::File::create(output_dir.join("events.jsonl")) {
                    Ok(file) => file,
                    Err(err) => {
                        let _ = std::fs::remove_dir_all(&output_dir);
                        let _ = reply.send(Err(ApiError::Internal(format!(
                            "failed to create job events file: {err}"
                        ))));
                        return Ok(());
                    }
                };
                let (tx, _) = broadcast::channel(1024);
                let record = JobRecord {
                    spec,
                    input_files,
                    status: JobStatus::QUEUED,
                    progress: None,
                    artifact: None,
                    artifact_file: None,
                    error: None,
                    finished: None,
                    created_at_ms: now_unix_ms(),
                    finished_at_ms: 0,
                    tx,
                    events_file,
                    output_dir,
                };
                state.jobs.insert(job_id.clone(), record);
                emit_snapshot(state, &job_id);
                state.queue.push_back(job_id.clone());
                start_next(&myself, state);
                let _ = reply.send(Ok(job_id));
            }

            JobSupervisorMsg::Watch(job_id, reply) => {
                let auth_token = state.config.server.auth_token.clone();
                let Some(record) = state.jobs.get_mut(&job_id) else {
                    let _ = reply.send(Err(ApiError::NotFound(format!("unknown job: {job_id}"))));
                    return Ok(());
                };
                let rx = record.tx.subscribe();
                let snapshot = build_snapshot(record);
                let mut finished = record.finished.clone();
                refresh_finished_artifact_url(
                    &job_id,
                    &mut finished,
                    record.artifact_file.as_deref(),
                    auth_token.as_deref(),
                );
                let terminal = finished.is_some();
                let _ = reply.send(Ok(WatchStart {
                    snapshot,
                    finished,
                    rx: if terminal { None } else { Some(rx) },
                }));
            }

            JobSupervisorMsg::Cancel(job_id, reply) => {
                let Some(record) = state.jobs.get(&job_id) else {
                    let _ = reply.send(Err(ApiError::NotFound(format!("unknown job: {job_id}"))));
                    return Ok(());
                };
                if record.finished.is_some() {
                    let _ = reply.send(Ok(()));
                    return Ok(());
                }
                let model_key = record.spec.model_key.clone();

                if state.active.as_deref() == Some(job_id.as_str()) {
                    let model_supervisor = state.model_supervisor.clone();
                    let _ = call_t!(
                        model_supervisor,
                        ModelSupervisorMsg::KillModel,
                        5_000,
                        model_key,
                        job_id.clone()
                    );
                    cancel_record(state, &job_id);
                    state.active = None;
                    start_next(&myself, state);
                    let _ = reply.send(Ok(()));
                } else if let Some(position) = state.queue.iter().position(|id| id == &job_id) {
                    state.queue.remove(position);
                    cancel_record(state, &job_id);
                    let _ = reply.send(Ok(()));
                } else {
                    let _ = reply.send(Err(ApiError::NotFound(format!(
                        "job is not queued or active: {job_id}"
                    ))));
                }
            }

            JobSupervisorMsg::List(reply) => {
                let auth_token = state.config.server.auth_token.clone();
                let mut jobs: Vec<JobSummary> = state
                    .jobs
                    .iter()
                    .map(|(job_id, record)| summary_for(job_id, record, auth_token.as_deref()))
                    .collect();
                jobs.sort_by(|left, right| {
                    right
                        .created_at_ms
                        .cmp(&left.created_at_ms)
                        .then_with(|| right.job_id.cmp(&left.job_id))
                });
                let _ = reply.send(jobs);
            }

            JobSupervisorMsg::Get(job_id, reply) => {
                let auth_token = state.config.server.auth_token.clone();
                let result = state
                    .jobs
                    .get(&job_id)
                    .map(|record| summary_for(&job_id, record, auth_token.as_deref()))
                    .ok_or_else(|| ApiError::NotFound(format!("unknown job: {job_id}")));
                let _ = reply.send(result);
            }

            JobSupervisorMsg::Delete(job_id, reply) => {
                let result = delete_finished_job(state, &job_id);
                let _ = reply.send(result);
            }

            JobSupervisorMsg::DeleteFinished(reply) => {
                let ids: Vec<String> = state
                    .jobs
                    .iter()
                    .filter(|(_, record)| record.finished.is_some())
                    .map(|(job_id, _)| job_id.clone())
                    .collect();
                let total = ids.len();
                let mut deleted = 0u32;
                let mut errors = Vec::new();
                for job_id in ids {
                    match delete_finished_job(state, &job_id) {
                        Ok(()) => deleted = deleted.saturating_add(1),
                        Err(err) => errors.push(format!("{job_id}: {err}")),
                    }
                }
                if errors.is_empty() {
                    let _ = reply.send(Ok(deleted));
                } else {
                    let _ = reply.send(Err(ApiError::Internal(format!(
                        "deleted {deleted} of {total} finished jobs; failed: {}",
                        errors.join("; ")
                    ))));
                }
            }

            JobSupervisorMsg::ResolveArtifact(job_id, file, reply) => {
                let allowed = state.jobs.get(&job_id).is_some_and(|record| {
                    (record.status == JobStatus::DONE
                        && record.artifact_file.as_deref() == Some(file.as_str()))
                        || record.input_files.iter().any(|input| input == &file)
                });
                let _ = reply.send(allowed);
            }

            JobSupervisorMsg::RunnerProgress { job_id, progress } => {
                if state.active.as_deref() != Some(job_id.as_str()) {
                    return Ok(());
                }
                let Some(record) = state.jobs.get_mut(&job_id) else {
                    return Ok(());
                };
                if record.finished.is_some() {
                    return Ok(());
                }
                let mut events = Vec::new();
                if record.status == JobStatus::QUEUED || record.status == JobStatus::LOADING_MODEL {
                    record.status = JobStatus::RUNNING;
                    record.progress = Some(progress.clone());
                    events.push(snapshot_event(&job_id, record));
                } else {
                    record.progress = Some(progress.clone());
                }
                events.push(JobEvent {
                    job_id: job_id.clone(),
                    kind: Some(Kind::Progress(Box::new(progress))),
                    ..Default::default()
                });
                for event in events {
                    write_event(record, event);
                }
            }

            JobSupervisorMsg::RunnerResult { job_id, result } => {
                if state.active.as_deref() != Some(job_id.as_str()) {
                    return Ok(());
                }
                complete_job(&myself, state, &job_id, result);
            }

            JobSupervisorMsg::RunnerCrashed { job_id, error } => {
                if state.active.as_deref() != Some(job_id.as_str()) {
                    return Ok(());
                }
                fail_job(&myself, state, &job_id, error);
            }

            JobSupervisorMsg::LoadFailed { job_id, error } => {
                if state.active.as_deref() != Some(job_id.as_str()) {
                    return Ok(());
                }
                fail_job(&myself, state, &job_id, error);
            }

            JobSupervisorMsg::GenerationStarted { job_id, result } => {
                if state.active.as_deref() != Some(job_id.as_str()) {
                    return Ok(());
                }
                match result {
                    Ok(()) => {
                        let Some(record) = state.jobs.get_mut(&job_id) else {
                            return Ok(());
                        };
                        if record.finished.is_some() {
                            return Ok(());
                        }
                        if record.status != JobStatus::RUNNING {
                            record.status = JobStatus::RUNNING;
                            let event = snapshot_event(&job_id, record);
                            write_event(record, event);
                        }
                    }
                    Err(error) => fail_job(&myself, state, &job_id, error),
                }
            }

            JobSupervisorMsg::Shutdown(reply) => {
                state.queue.clear();
                state.active = None;
                let _ = reply.send(());
                myself.stop(None);
            }
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::proto::localdiff::v1::Mode;

    fn kandinsky_spec(upscale_factor: Option<f64>) -> JobSpec {
        JobSpec {
            model_key: "kandinsky-imagesr-2.0".to_string(),
            mode: Mode::UPSCALE.into(),
            upscale_factor,
            input_image: vec![0u8; 1],
            ..Default::default()
        }
    }

    #[test]
    fn refresh_finished_artifact_url_remints_expired_watch_url() {
        let expired =
            crate::api::auth::media_url_with_expiry("job-1", "output.png", Some("secret"), 1);
        let mut finished = Some(JobFinished {
            status: JobStatus::DONE.into(),
            artifact: MessageField::some(Artifact {
                url: expired,
                ..Default::default()
            }),
            ..Default::default()
        });
        refresh_finished_artifact_url("job-1", &mut finished, Some("output.png"), Some("secret"));
        let url = finished
            .as_ref()
            .and_then(|finished| finished.artifact.as_option())
            .map(|artifact| artifact.url.clone())
            .expect("artifact url");
        let token = url.split_once("?token=").expect("signed url").1;
        assert!(crate::api::auth::verify_media_token(
            "secret",
            "job-1",
            "output.png",
            token,
            crate::api::auth::now_unix_secs(),
        ));

        let mut unsigned = Some(JobFinished {
            status: JobStatus::DONE.into(),
            artifact: MessageField::some(Artifact {
                url: "/media/job-1/output.png?token=stale".to_string(),
                ..Default::default()
            }),
            ..Default::default()
        });
        refresh_finished_artifact_url("job-1", &mut unsigned, Some("output.png"), None);
        assert_eq!(
            unsigned
                .as_ref()
                .and_then(|finished| finished.artifact.as_option())
                .map(|artifact| artifact.url.as_str()),
            Some("/media/job-1/output.png")
        );
    }

    #[test]
    fn kandinsky_upscale_factor_requires_exact_supported_values() {
        let config = Config::from_toml(include_str!("../../config/localdiff.toml")).unwrap();
        for valid in [None, Some(1.0), Some(2.0), Some(4.0)] {
            validate_job_spec(&config, &kandinsky_spec(valid))
                .unwrap_or_else(|err| panic!("expected {valid:?} to be valid, got {err:?}"));
        }
        for invalid in [
            Some(0.0),
            Some(1.5),
            Some(2.5),
            Some(3.0),
            Some(4.1),
            Some(5.0),
        ] {
            let err = validate_job_spec(&config, &kandinsky_spec(invalid))
                .expect_err("invalid upscale_factor must be rejected");
            assert!(
                matches!(err, ApiError::InvalidArgument(_)),
                "expected InvalidArgument for {invalid:?}, got {err:?}"
            );
        }
    }

    fn ace_spec() -> JobSpec {
        JobSpec {
            model_key: "ace-step-1.5-xl-turbo".to_string(),
            mode: Mode::AUDIO.into(),
            prompt: "indie folk ballad".to_string(),
            ..Default::default()
        }
    }

    #[test]
    fn ace_audio_options_validate() {
        let config = Config::from_toml(include_str!("../../config/localdiff.toml")).unwrap();
        let mut valid = ace_spec();
        valid.bpm = Some(120);
        valid.keyscale = "D major".to_string();
        valid.timesignature = "3/4".to_string();
        valid.vocal_language = "es".to_string();
        validate_job_spec(&config, &valid).expect("valid ACE options");

        let mut bad_bpm = ace_spec();
        bad_bpm.bpm = Some(29);
        assert!(matches!(
            validate_job_spec(&config, &bad_bpm),
            Err(ApiError::InvalidArgument(_))
        ));
        bad_bpm.bpm = Some(301);
        assert!(matches!(
            validate_job_spec(&config, &bad_bpm),
            Err(ApiError::InvalidArgument(_))
        ));

        let mut bad_fields = ace_spec();
        bad_fields.keyscale = "H major".to_string();
        assert!(matches!(
            validate_job_spec(&config, &bad_fields),
            Err(ApiError::InvalidArgument(_))
        ));
        bad_fields.keyscale.clear();
        bad_fields.timesignature = "5/4".to_string();
        assert!(matches!(
            validate_job_spec(&config, &bad_fields),
            Err(ApiError::InvalidArgument(_))
        ));
        bad_fields.timesignature.clear();
        bad_fields.vocal_language = "xx".to_string();
        assert!(matches!(
            validate_job_spec(&config, &bad_fields),
            Err(ApiError::InvalidArgument(_))
        ));
    }

    #[test]
    fn edit_supports_multiple_images_and_validates_limits() {
        let mut config = Config::from_toml(include_str!("../../config/localdiff.toml")).unwrap();
        let mut spec = JobSpec {
            model_key: "qwen-image-2.1-turbo".to_string(),
            mode: Mode::EDIT.into(),
            prompt: "edit".to_string(),
            input_images: vec![vec![1u8; 4], vec![2u8; 4]],
            ..Default::default()
        };
        validate_job_spec(&config, &spec).expect("multi-image edit is valid");

        spec.input_image = vec![3u8; 4];
        assert!(matches!(
            validate_job_spec(&config, &spec),
            Err(ApiError::InvalidArgument(_))
        ));
        spec.input_image.clear();
        spec.source = "unknown".to_string();
        assert!(matches!(
            validate_job_spec(&config, &spec),
            Err(ApiError::InvalidArgument(_))
        ));
        spec.source = "ui".to_string();
        spec.input_images = Vec::new();
        assert!(matches!(
            validate_job_spec(&config, &spec),
            Err(ApiError::InvalidArgument(_))
        ));

        config.server.max_upload_mb = 1;
        spec.input_images = vec![vec![0u8; 600_000], vec![0u8; 600_000]];
        assert!(matches!(
            validate_job_spec(&config, &spec),
            Err(ApiError::ResourceExhausted(_))
        ));
    }

    #[test]
    fn image_magic_extensions_are_detected() {
        assert_eq!(image_extension(b"\x89PNG\r\n\x1a\nrest"), "png");
        assert_eq!(image_extension(&[0xff, 0xd8, 0xff, 0xe0]), "jpg");
        assert_eq!(image_extension(b"RIFF0000WEBPVP8 "), "webp");
        assert_eq!(image_extension(b"GIF89a"), "gif");
        assert_eq!(image_extension(b"plain bytes"), "bin");
    }
}
