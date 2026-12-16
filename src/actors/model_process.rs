use std::collections::VecDeque;
use std::path::PathBuf;
use std::process::Stdio;
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ractor::{Actor, ActorProcessingErr, ActorRef, RpcReplyPort};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
use tokio::process::{ChildStdin, Command};

use crate::actors::job_supervisor::JobSupervisorMsg;
use crate::actors::model_supervisor::ModelSupervisorMsg;
use crate::config::ModelConfig;
use crate::proto::diffusers::v1::{JobSpec, Progress};
use crate::runner::{
    RunnerCommand, RunnerEvent, RunnerOutcome, protocol::RunnerArtifact, validate_basename,
};

pub struct ModelProcess;

pub struct ModelProcessArgs {
    pub model_key: String,
    pub model: ModelConfig,
    pub data_dir: PathBuf,
    pub generation: u64,
    pub supervisor: ActorRef<ModelSupervisorMsg>,
    pub job_supervisor: ActorRef<JobSupervisorMsg>,
}

pub enum ModelProcessMsg {
    Load,
    Generate {
        job_id: String,
        spec: JobSpec,
        output_dir: PathBuf,
    },
    Kill,
    HardKill {
        pid: u32,
    },
    Shutdown(RpcReplyPort<()>),
    ShutdownAsync,
    RunnerEvent(RunnerEvent),
    RunnerExited {
        description: String,
        success: bool,
    },
}

struct RunnerHandle {
    pid: u32,
    pid_cell: Arc<AtomicI32>,
    stdin: ChildStdin,
    stderr_tail: Arc<Mutex<VecDeque<String>>>,
}

impl Drop for RunnerHandle {
    fn drop(&mut self) {
        let pid = self.pid_cell.load(Ordering::SeqCst);
        if pid > 0 {
            signal_group(pid as u32, libc::SIGKILL);
        }
    }
}

struct CurrentJob {
    job_id: String,
    output_dir: PathBuf,
}

enum Phase {
    Idle,
    Loading,
    Ready,
    Running,
}

pub struct ModelProcessState {
    model_key: String,
    model: ModelConfig,
    data_dir: PathBuf,
    generation: u64,
    supervisor: ActorRef<ModelSupervisorMsg>,
    job_supervisor: ActorRef<JobSupervisorMsg>,
    runner: Option<RunnerHandle>,
    phase: Phase,
    current_job: Option<CurrentJob>,
    expect_exit: bool,
    shutdown_reply: Option<RpcReplyPort<()>>,
}

fn signal_group(pid: u32, signal: i32) {
    if pid == 0 {
        return;
    }
    // The runner is spawned with process_group(0), so its pgid equals its pid.
    // A negative pid targets the whole group (uv/python descendants included).
    unsafe {
        libc::kill(-(pid as i32), signal);
    }
}

fn sanitize_filename(value: &str) -> String {
    value
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c
            } else {
                '_'
            }
        })
        .collect()
}

impl ModelProcess {
    async fn spawn_runner(
        &self,
        myself: &ActorRef<ModelProcessMsg>,
        state: &mut ModelProcessState,
    ) -> Result<(), String> {
        if state.model.runner.is_empty() {
            return Err("model has no runner command configured".to_string());
        }

        let mut command = Command::new(&state.model.runner[0]);
        command.args(&state.model.runner[1..]);
        command
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        command.process_group(0);
        command.env("LOCALDIFF_MODEL_KEY", &state.model_key);
        command.env(
            "LOCALDIFF_MODEL_CONFIG",
            serde_json::to_string(&state.model).unwrap_or_default(),
        );
        command.env(
            "LOCALDIFF_DATA_DIR",
            state.data_dir.to_string_lossy().to_string(),
        );

        let mut child = command
            .spawn()
            .map_err(|err| format!("failed to spawn runner {:?}: {err}", state.model.runner))?;
        let stdin = child.stdin.take().ok_or("runner stdin unavailable")?;
        let stdout = child.stdout.take().ok_or("runner stdout unavailable")?;
        let stderr = child.stderr.take().ok_or("runner stderr unavailable")?;
        let pid = child.id().ok_or("runner pid unavailable")?;
        let pid_cell = Arc::new(AtomicI32::new(pid as i32));
        let stderr_tail = Arc::new(Mutex::new(VecDeque::with_capacity(20)));

        let logs_dir = state.data_dir.join("logs");
        let _ = std::fs::create_dir_all(&logs_dir);
        let family = if state.model.family.is_empty() {
            state.model_key.clone()
        } else {
            state.model.family.clone()
        };
        let log_path = logs_dir.join(format!("{}.log", sanitize_filename(&family)));
        let log_file = std::fs::OpenOptions::new()
            .create(true)
            .append(true)
            .open(&log_path)
            .ok();

        let out_actor = myself.clone();
        let stdout_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stdout).lines();
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        let line = line.trim();
                        if line.is_empty() {
                            continue;
                        }
                        match serde_json::from_str::<RunnerEvent>(line) {
                            Ok(event) => {
                                let _ = out_actor.cast(ModelProcessMsg::RunnerEvent(event));
                            }
                            Err(err) => {
                                tracing::warn!(error = %err, "invalid runner stdout line");
                            }
                        }
                    }
                    Ok(None) => break,
                    Err(err) => {
                        tracing::warn!(error = %err, "runner stdout read failed");
                        break;
                    }
                }
            }
        });

        let tail = stderr_tail.clone();
        let stderr_task = tokio::spawn(async move {
            let mut lines = BufReader::new(stderr).lines();
            let mut log_file = log_file;
            loop {
                match lines.next_line().await {
                    Ok(Some(line)) => {
                        if let Some(file) = log_file.as_mut() {
                            use std::io::Write;
                            let _ = writeln!(file, "{line}");
                        }
                        if let Ok(mut tail) = tail.lock() {
                            if tail.len() >= 20 {
                                tail.pop_front();
                            }
                            tail.push_back(line.clone());
                        }
                        tracing::debug!(target: "runner", "{line}");
                    }
                    Ok(None) => break,
                    Err(_) => break,
                }
            }
        });

        let wait_actor = myself.clone();
        let wait_pid_cell = pid_cell.clone();
        tokio::spawn(async move {
            let status = child.wait().await;
            let _ = stdout_task.await;
            let _ = stderr_task.await;
            wait_pid_cell.store(0, Ordering::SeqCst);
            let (description, success) = match status {
                Ok(status) => (status.to_string(), status.success()),
                Err(err) => (format!("wait failed: {err}"), false),
            };
            let _ = wait_actor.cast(ModelProcessMsg::RunnerExited {
                description,
                success,
            });
        });

        state.runner = Some(RunnerHandle {
            pid,
            pid_cell,
            stdin,
            stderr_tail,
        });
        Ok(())
    }
}

async fn write_command(
    state: &mut ModelProcessState,
    command: &RunnerCommand,
) -> Result<(), String> {
    let line = command
        .to_line()
        .map_err(|err| format!("serialize runner command: {err}"))?;
    let runner = state
        .runner
        .as_mut()
        .ok_or_else(|| "runner process is not running".to_string())?;
    runner
        .stdin
        .write_all(line.as_bytes())
        .await
        .map_err(|err| format!("write runner stdin: {err}"))?;
    runner
        .stdin
        .flush()
        .await
        .map_err(|err| format!("flush runner stdin: {err}"))
}

fn stderr_tail(runner: &Option<RunnerHandle>) -> String {
    let Some(runner) = runner else {
        return String::new();
    };
    match runner.stderr_tail.lock() {
        Ok(tail) => tail.iter().cloned().collect::<Vec<_>>().join("\n"),
        Err(_) => String::new(),
    }
}

impl Actor for ModelProcess {
    type Msg = ModelProcessMsg;
    type State = ModelProcessState;
    type Arguments = ModelProcessArgs;

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        Ok(ModelProcessState {
            model_key: args.model_key,
            model: args.model,
            data_dir: args.data_dir,
            generation: args.generation,
            supervisor: args.supervisor,
            job_supervisor: args.job_supervisor,
            runner: None,
            phase: Phase::Idle,
            current_job: None,
            expect_exit: false,
            shutdown_reply: None,
        })
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            ModelProcessMsg::Load => {
                if state.runner.is_none() {
                    if let Err(error) = self.spawn_runner(&myself, state).await {
                        let _ = state
                            .supervisor
                            .cast(ModelSupervisorMsg::ModelRunnerLoadFailed {
                                model_key: state.model_key.clone(),
                                generation: state.generation,
                                error,
                            });
                        myself.stop(None);
                        return Ok(());
                    }
                }
                state.phase = Phase::Loading;
                state.expect_exit = false;
                let command = RunnerCommand::Load {
                    id: format!("load-{}", uuid::Uuid::new_v4()),
                };
                if let Err(error) = write_command(state, &command).await {
                    let _ = state
                        .supervisor
                        .cast(ModelSupervisorMsg::ModelRunnerLoadFailed {
                            model_key: state.model_key.clone(),
                            generation: state.generation,
                            error,
                        });
                    myself.stop(None);
                }
            }

            ModelProcessMsg::Generate {
                job_id,
                mut spec,
                output_dir,
            } => {
                state.phase = Phase::Running;
                state.expect_exit = false;
                state.current_job = Some(CurrentJob {
                    job_id: job_id.clone(),
                    output_dir: output_dir.clone(),
                });

                let mut input_image_path = None;
                if !spec.input_image.is_empty() {
                    let path = output_dir.join("input_image.bin");
                    match tokio::fs::write(&path, &spec.input_image).await {
                        Ok(()) => {
                            spec.input_image.clear();
                            input_image_path = Some("input_image.bin".to_string());
                        }
                        Err(err) => {
                            let _ = state.job_supervisor.cast(JobSupervisorMsg::RunnerResult {
                                job_id: job_id.clone(),
                                result: RunnerOutcome::Error(format!(
                                    "failed to store input image: {err}"
                                )),
                            });
                            let _ = state
                                .supervisor
                                .cast(ModelSupervisorMsg::GenerationFinished {
                                    model_key: state.model_key.clone(),
                                    generation: state.generation,
                                    job_id,
                                    ok: false,
                                });
                            state.phase = Phase::Ready;
                            state.current_job = None;
                            return Ok(());
                        }
                    }
                }

                let spec_value = match serde_json::to_value(&spec) {
                    Ok(value) => value,
                    Err(err) => {
                        let _ = state.job_supervisor.cast(JobSupervisorMsg::RunnerResult {
                            job_id: job_id.clone(),
                            result: RunnerOutcome::Error(format!(
                                "failed to serialize job spec: {err}"
                            )),
                        });
                        let _ = state
                            .supervisor
                            .cast(ModelSupervisorMsg::GenerationFinished {
                                model_key: state.model_key.clone(),
                                generation: state.generation,
                                job_id,
                                ok: false,
                            });
                        state.phase = Phase::Ready;
                        state.current_job = None;
                        return Ok(());
                    }
                };
                let command = RunnerCommand::Generate {
                    id: format!("gen-{}", uuid::Uuid::new_v4()),
                    job_id: job_id.clone(),
                    spec: spec_value,
                    output_dir: output_dir.to_string_lossy().to_string(),
                    input_image_path,
                };
                if let Err(error) = write_command(state, &command).await {
                    let _ = state.job_supervisor.cast(JobSupervisorMsg::RunnerResult {
                        job_id: job_id.clone(),
                        result: RunnerOutcome::Error(format!(
                            "failed to send generate command: {error}"
                        )),
                    });
                    let _ = state
                        .supervisor
                        .cast(ModelSupervisorMsg::GenerationFinished {
                            model_key: state.model_key.clone(),
                            generation: state.generation,
                            job_id,
                            ok: false,
                        });
                    state.phase = Phase::Ready;
                    state.current_job = None;
                }
            }

            ModelProcessMsg::RunnerEvent(event) => match event {
                RunnerEvent::LoadProgress {
                    part,
                    loaded,
                    total,
                } => {
                    if matches!(state.phase, Phase::Loading) {
                        let _ =
                            state
                                .supervisor
                                .cast(ModelSupervisorMsg::ModelRunnerLoadProgress {
                                    model_key: state.model_key.clone(),
                                    generation: state.generation,
                                    part,
                                    loaded,
                                    total,
                                });
                    }
                }
                RunnerEvent::Ready => {
                    if matches!(state.phase, Phase::Loading) {
                        state.phase = Phase::Ready;
                        let _ = state.supervisor.cast(ModelSupervisorMsg::ModelRunnerReady {
                            model_key: state.model_key.clone(),
                            generation: state.generation,
                        });
                    }
                }
                RunnerEvent::Progress {
                    job_id,
                    stage,
                    step,
                    total_steps,
                    detail,
                    fraction,
                } => {
                    if let Some(current) = state.current_job.as_ref() {
                        if current.job_id == job_id {
                            let progress = Progress {
                                stage,
                                step,
                                total_steps,
                                detail: detail.unwrap_or_default(),
                                fraction: fraction.unwrap_or_default(),
                                ..Default::default()
                            };
                            let _ = state
                                .job_supervisor
                                .cast(JobSupervisorMsg::RunnerProgress { job_id, progress });
                        }
                    }
                }
                RunnerEvent::Result {
                    job_id,
                    ok,
                    artifact,
                    error,
                } => {
                    let Some(output_dir) = state
                        .current_job
                        .as_ref()
                        .filter(|current| current.job_id == job_id)
                        .map(|current| current.output_dir.clone())
                    else {
                        return Ok(());
                    };

                    let outcome = if ok {
                        let outcome = match artifact {
                            Some(RunnerArtifact {
                                file,
                                mime,
                                width,
                                height,
                                duration_s,
                            }) if validate_basename(&file) => {
                                let path = output_dir.join(&file);
                                match tokio::fs::metadata(&path).await {
                                    Ok(meta) => RunnerOutcome::Artifact {
                                        file,
                                        mime_type: mime,
                                        width,
                                        height,
                                        duration_s: duration_s.unwrap_or_default(),
                                        bytes: meta.len(),
                                    },
                                    Err(err) => RunnerOutcome::Error(format!(
                                        "runner artifact {file} is missing: {err}"
                                    )),
                                }
                            }
                            Some(artifact) => RunnerOutcome::Error(format!(
                                "runner returned an invalid artifact path: {}",
                                artifact.file
                            )),
                            None => RunnerOutcome::Error(
                                "runner returned ok without an artifact".into(),
                            ),
                        };
                        outcome
                    } else {
                        RunnerOutcome::Error(
                            error.unwrap_or_else(|| "runner reported failure".to_string()),
                        )
                    };

                    let ok_flag = matches!(outcome, RunnerOutcome::Artifact { .. });
                    let _ = state.job_supervisor.cast(JobSupervisorMsg::RunnerResult {
                        job_id: job_id.clone(),
                        result: outcome,
                    });
                    let _ = state
                        .supervisor
                        .cast(ModelSupervisorMsg::GenerationFinished {
                            model_key: state.model_key.clone(),
                            generation: state.generation,
                            job_id,
                            ok: ok_flag,
                        });
                    state.phase = Phase::Ready;
                    state.current_job = None;
                }
            },

            ModelProcessMsg::RunnerExited {
                description,
                success: _,
            } => {
                let tail = stderr_tail(&state.runner);
                let _ = state.runner.take();

                if state.expect_exit {
                    state.expect_exit = false;
                    if let Some(reply) = state.shutdown_reply.take() {
                        let _ = reply.send(());
                    }
                    myself.stop(None);
                    return Ok(());
                }

                let error = if tail.is_empty() {
                    format!("runner exited unexpectedly: {description}")
                } else {
                    format!("runner exited unexpectedly: {description}\nstderr:\n{tail}")
                };

                match state.phase {
                    Phase::Loading => {
                        let _ = state
                            .supervisor
                            .cast(ModelSupervisorMsg::ModelRunnerLoadFailed {
                                model_key: state.model_key.clone(),
                                generation: state.generation,
                                error,
                            });
                    }
                    _ => {
                        let job_id = state.current_job.as_ref().map(|job| job.job_id.clone());
                        let _ = state.supervisor.cast(ModelSupervisorMsg::RunnerCrashed {
                            model_key: state.model_key.clone(),
                            generation: state.generation,
                            job_id,
                            error,
                        });
                    }
                }
                state.phase = Phase::Idle;
                state.current_job = None;
                myself.stop(None);
            }

            ModelProcessMsg::Kill => {
                if let Some(runner) = state.runner.as_ref() {
                    state.expect_exit = true;
                    let pid = runner.pid;
                    signal_group(pid, libc::SIGTERM);
                    let pid_cell = runner.pid_cell.clone();
                    let myself_timer = myself.clone();
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_secs(5)).await;
                        if pid_cell.load(Ordering::SeqCst) == pid as i32 {
                            let _ = myself_timer.cast(ModelProcessMsg::HardKill { pid });
                        }
                    });
                } else {
                    myself.stop(None);
                }
            }

            ModelProcessMsg::HardKill { pid } => {
                if let Some(runner) = state.runner.as_ref() {
                    if runner.pid == pid && runner.pid_cell.load(Ordering::SeqCst) == pid as i32 {
                        signal_group(pid, libc::SIGKILL);
                    }
                }
            }

            ModelProcessMsg::Shutdown(reply) => {
                if state.runner.is_none() {
                    let _ = reply.send(());
                    myself.stop(None);
                    return Ok(());
                }
                state.expect_exit = true;
                state.shutdown_reply = Some(reply);
                begin_shutdown(&myself, state).await;
            }

            ModelProcessMsg::ShutdownAsync => {
                if state.runner.is_none() {
                    myself.stop(None);
                    return Ok(());
                }
                state.expect_exit = true;
                begin_shutdown(&myself, state).await;
            }
        }
        Ok(())
    }
}

async fn begin_shutdown(myself: &ActorRef<ModelProcessMsg>, state: &mut ModelProcessState) {
    let _ = write_command(state, &RunnerCommand::Shutdown).await;
    if let Some(runner) = state.runner.as_ref() {
        let pid = runner.pid;
        signal_group(pid, libc::SIGTERM);
        let pid_cell = runner.pid_cell.clone();
        let myself_timer = myself.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            if pid_cell.load(Ordering::SeqCst) == pid as i32 {
                let _ = myself_timer.cast(ModelProcessMsg::HardKill { pid });
            }
        });
    }
}
