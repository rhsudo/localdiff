use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use buffa::MessageField;
use ractor::{Actor, ActorProcessingErr, ActorRef, RpcReplyPort, call_t};
use tokio::sync::broadcast;
use tracing::Instrument;

use crate::actors::model_supervisor::ModelSupervisorMsg;
use crate::config::Config;
use crate::error::ApiError;
use crate::proto::localdiff::v1::job_event::Kind;
use crate::proto::localdiff::v1::{
    Artifact, JobEvent, JobFinished, JobSnapshot, JobSpec, JobStatus, Mode, Progress,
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
    input_image: Vec<u8>,
    status: JobStatus,
    progress: Option<Progress>,
    artifact: Option<Artifact>,
    artifact_file: Option<String>,
    error: Option<String>,
    finished: Option<JobFinished>,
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

    let max_bytes = config.server.max_upload_mb.saturating_mul(1024 * 1024);
    if spec.input_image.len() > max_bytes {
        return Err(ApiError::ResourceExhausted(format!(
            "input_image is {} bytes; the limit is {} MB",
            spec.input_image.len(),
            config.server.max_upload_mb
        )));
    }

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
        let spec = snapshot.spec.as_option().cloned().unwrap_or_default();
        let progress = snapshot.progress.as_option().cloned();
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
                input_image: Vec::new(),
                status,
                progress,
                artifact,
                artifact_file,
                error,
                finished: Some(finished),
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
        ..Default::default()
    }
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

    let (spec, output_dir) = {
        let Some(record) = state.jobs.get_mut(&job_id) else {
            return;
        };
        record.status = JobStatus::LOADING_MODEL;
        let event = snapshot_event(&job_id, record);
        write_event(record, event);
        let mut spec = record.spec.clone();
        spec.input_image = std::mem::take(&mut record.input_image);
        (spec, record.output_dir.clone())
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
                        output_dir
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
        record.input_image.clear();
        record.error = Some(error.clone());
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
    record.input_image.clear();
    record.error = Some("cancelled".to_string());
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
                    "job submitted"
                );
                let output_dir = state.data_dir.join("jobs").join(&job_id);
                if let Err(err) = std::fs::create_dir_all(&output_dir) {
                    let _ = reply.send(Err(ApiError::Internal(format!(
                        "failed to create job directory: {err}"
                    ))));
                    return Ok(());
                }
                let events_file = match std::fs::File::create(output_dir.join("events.jsonl")) {
                    Ok(file) => file,
                    Err(err) => {
                        let _ = reply.send(Err(ApiError::Internal(format!(
                            "failed to create job events file: {err}"
                        ))));
                        return Ok(());
                    }
                };
                let input_image = std::mem::take(&mut spec.input_image);
                let (tx, _) = broadcast::channel(1024);
                let record = JobRecord {
                    spec,
                    input_image,
                    status: JobStatus::QUEUED,
                    progress: None,
                    artifact: None,
                    artifact_file: None,
                    error: None,
                    finished: None,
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

            JobSupervisorMsg::ResolveArtifact(job_id, file, reply) => {
                let allowed = state
                    .jobs
                    .get(&job_id)
                    .filter(|record| record.status == JobStatus::DONE)
                    .and_then(|record| record.artifact_file.as_deref())
                    .map(|recorded| recorded == file)
                    .unwrap_or(false);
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
}
