use std::collections::{HashMap, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

use ractor::{Actor, ActorProcessingErr, ActorRef, RpcReplyPort, SupervisionEvent, call_t};
use tokio::sync::broadcast;

use crate::actors::job_supervisor::JobSupervisorMsg;
use crate::actors::model_process::{ModelProcess, ModelProcessArgs, ModelProcessMsg};
use crate::config::Config;
use crate::error::ApiError;
use crate::proto::localdiff::v1::{JobSpec, ModelEvent, Progress};

pub const FAILURE_WINDOW: Duration = Duration::from_secs(5 * 60);
pub const FAILURE_LIMIT: usize = 3;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelState {
    NotLoaded,
    Loading,
    Ready,
    Running,
    Failed,
    Unavailable,
}

impl ModelState {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::NotLoaded => "not_loaded",
            Self::Loading => "loading",
            Self::Ready => "ready",
            Self::Running => "running",
            Self::Failed => "failed",
            Self::Unavailable => "unavailable",
        }
    }

    pub fn resident(self) -> bool {
        matches!(self, Self::Loading | Self::Ready | Self::Running)
    }
}

pub enum PrepareOutcome {
    AlreadyReady,
    Loading(broadcast::Receiver<ModelEvent>),
}

pub enum ModelSupervisorMsg {
    SetJobSupervisor(ActorRef<JobSupervisorMsg>, RpcReplyPort<()>),
    EnsureLoaded(String, String, RpcReplyPort<Result<(), String>>),
    PrepareModel(String, RpcReplyPort<Result<PrepareOutcome, ApiError>>),
    UnloadModel(String, RpcReplyPort<Result<(), ApiError>>),
    StartGeneration(
        String,
        String,
        JobSpec,
        PathBuf,
        Vec<String>,
        RpcReplyPort<Result<(), String>>,
    ),
    KillModel(String, String, RpcReplyPort<()>),
    GetStates(RpcReplyPort<HashMap<String, ModelState>>),
    ModelRunnerLoadProgress {
        model_key: String,
        generation: u64,
        part: String,
        loaded: u64,
        total: u64,
    },
    ModelRunnerReady {
        model_key: String,
        generation: u64,
    },
    ModelRunnerLoadFailed {
        model_key: String,
        generation: u64,
        error: String,
    },
    GenerationFinished {
        model_key: String,
        generation: u64,
        job_id: String,
        ok: bool,
    },
    RunnerCrashed {
        model_key: String,
        generation: u64,
        job_id: Option<String>,
        error: String,
    },
    Shutdown(RpcReplyPort<()>),
}

pub struct ModelSupervisor;

pub struct ModelSupervisorArgs {
    pub config: Arc<Config>,
}

struct PendingLoad {
    job_id: String,
    reply: RpcReplyPort<Result<(), String>>,
}

struct ModelSlot {
    state: ModelState,
    process: Option<ActorRef<ModelProcessMsg>>,
    generation: u64,
    pending_loads: Vec<PendingLoad>,
    last_used: u64,
    recent_failures: VecDeque<Instant>,
    active_job: Option<String>,
}

impl ModelSlot {
    fn new() -> Self {
        Self {
            state: ModelState::NotLoaded,
            process: None,
            generation: 0,
            pending_loads: Vec::new(),
            last_used: 0,
            recent_failures: VecDeque::new(),
            active_job: None,
        }
    }

    fn record_failure(&mut self, error_state: ModelState) {
        let now = Instant::now();
        self.recent_failures
            .retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
        self.recent_failures.push_back(now);
        self.state = if self.recent_failures.len() >= FAILURE_LIMIT {
            ModelState::Unavailable
        } else {
            error_state
        };
    }
}

pub struct ModelSupervisorState {
    config: Arc<Config>,
    job_supervisor: Option<ActorRef<JobSupervisorMsg>>,
    slots: HashMap<String, ModelSlot>,
    load_tx: broadcast::Sender<ModelEvent>,
    tick: u64,
    dying: Vec<ActorRef<ModelProcessMsg>>,
}

impl ModelSupervisorState {
    fn tick(&mut self) -> u64 {
        self.tick = self.tick.saturating_add(1);
        self.tick
    }

    fn loaded_estimate_gb(&self) -> f64 {
        self.slots
            .iter()
            .filter(|(_, slot)| {
                slot.process.is_some()
                    && matches!(
                        slot.state,
                        ModelState::Loading | ModelState::Ready | ModelState::Running
                    )
            })
            .filter_map(|(key, _)| self.config.models.get(key))
            .map(|model| model.estimated_gb)
            .sum()
    }

    fn broadcast(&self, event: ModelEvent) {
        let _ = self.load_tx.send(event);
    }
}

impl ModelSupervisor {
    async fn begin_load(
        &self,
        myself: &ActorRef<ModelSupervisorMsg>,
        state: &mut ModelSupervisorState,
        model_key: &str,
    ) -> Result<(), ApiError> {
        let model_cfg = state
            .config
            .models
            .get(model_key)
            .cloned()
            .ok_or_else(|| ApiError::NotFound(format!("unknown model: {model_key}")))?;
        let job_supervisor = state
            .job_supervisor
            .clone()
            .ok_or_else(|| ApiError::Internal("job supervisor is not attached".to_string()))?;

        {
            let slot = state
                .slots
                .entry(model_key.to_string())
                .or_insert_with(ModelSlot::new);
            let now = Instant::now();
            slot.recent_failures
                .retain(|at| now.duration_since(*at) < FAILURE_WINDOW);
            if slot.recent_failures.len() >= FAILURE_LIMIT {
                slot.state = ModelState::Unavailable;
                return Err(ApiError::FailedPrecondition(format!(
                    "model {model_key} is unavailable after {FAILURE_LIMIT} failures within 5 minutes"
                )));
            }
        }

        // Evict idle LRU models until the new model fits the configured memory budget.
        let budget = state.config.server.memory_budget_gb;
        let needed = model_cfg.estimated_gb;
        loop {
            if state.loaded_estimate_gb() + needed <= budget {
                break;
            }
            let victim = state
                .slots
                .iter()
                .filter(|(key, slot)| {
                    key.as_str() != model_key
                        && slot.state == ModelState::Ready
                        && slot.active_job.is_none()
                        && slot.process.is_some()
                })
                .min_by_key(|(_, slot)| slot.last_used)
                .map(|(key, _)| key.clone());
            let Some(victim_key) = victim else {
                break;
            };
            let mut removed = None;
            if let Some(slot) = state.slots.get_mut(&victim_key) {
                removed = slot.process.take();
                slot.state = ModelState::NotLoaded;
            }
            if let Some(proc_ref) = removed {
                if call_t!(proc_ref, ModelProcessMsg::Shutdown, 6500).is_err() {
                    state.dying.push(proc_ref);
                }
            }
        }

        let generation = {
            let slot = state
                .slots
                .entry(model_key.to_string())
                .or_insert_with(ModelSlot::new);
            slot.generation = slot.generation.saturating_add(1);
            slot.generation
        };
        let args = ModelProcessArgs {
            model_key: model_key.to_string(),
            model: model_cfg,
            data_dir: state.config.server.data_dir.clone(),
            generation,
            supervisor: myself.clone(),
            job_supervisor,
        };
        let (proc_ref, _handle) =
            match Actor::spawn_linked(None, ModelProcess, args, myself.get_cell()).await {
                Ok(pair) => pair,
                Err(err) => {
                    let error = format!("failed to start model process: {err}");
                    let tick = state.tick();
                    if let Some(slot) = state.slots.get_mut(model_key) {
                        slot.record_failure(ModelState::Failed);
                        slot.last_used = tick;
                    }
                    state.broadcast(ModelEvent {
                        model_key: model_key.to_string(),
                        state: "failed".to_string(),
                        error: error.clone(),
                        ..Default::default()
                    });
                    return Err(ApiError::FailedPrecondition(error));
                }
            };

        let tick = state.tick();
        {
            let slot = state.slots.get_mut(model_key).expect("slot exists");
            slot.process = Some(proc_ref.clone());
            slot.state = ModelState::Loading;
            slot.active_job = None;
            slot.last_used = tick;
        }
        state.broadcast(ModelEvent {
            model_key: model_key.to_string(),
            state: "loading".to_string(),
            ..Default::default()
        });

        if proc_ref.cast(ModelProcessMsg::Load).is_err() {
            let error = "failed to send load command to model process".to_string();
            if let Some(slot) = state.slots.get_mut(model_key) {
                slot.process = None;
                slot.record_failure(ModelState::Failed);
            }
            state.broadcast(ModelEvent {
                model_key: model_key.to_string(),
                state: "failed".to_string(),
                error: error.clone(),
                ..Default::default()
            });
            return Err(ApiError::FailedPrecondition(error));
        }
        Ok(())
    }
}

impl Actor for ModelSupervisor {
    type Msg = ModelSupervisorMsg;
    type State = ModelSupervisorState;
    type Arguments = ModelSupervisorArgs;

    async fn pre_start(
        &self,
        _myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let mut slots = HashMap::new();
        for key in args.config.models.keys() {
            slots.insert(key.clone(), ModelSlot::new());
        }
        let (load_tx, _) = broadcast::channel(256);
        Ok(ModelSupervisorState {
            config: args.config,
            job_supervisor: None,
            slots,
            load_tx,
            tick: 0,
            dying: Vec::new(),
        })
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            ModelSupervisorMsg::SetJobSupervisor(job_supervisor, reply) => {
                state.job_supervisor = Some(job_supervisor);
                let _ = reply.send(());
            }

            ModelSupervisorMsg::EnsureLoaded(model_key, job_id, reply) => {
                if !state.config.models.contains_key(&model_key) {
                    let _ = reply.send(Err(format!("unknown model: {model_key}")));
                    return Ok(());
                }
                let status = state
                    .slots
                    .get(&model_key)
                    .map(|slot| slot.state)
                    .unwrap_or(ModelState::NotLoaded);
                match status {
                    ModelState::Ready => {
                        if let Some(slot) = state.slots.get_mut(&model_key) {
                            slot.active_job = Some(job_id);
                        }
                        let _ = reply.send(Ok(()));
                    }
                    ModelState::Loading => {
                        if let Some(slot) = state.slots.get_mut(&model_key) {
                            if slot.active_job.is_none() {
                                slot.active_job = Some(job_id.clone());
                            }
                            slot.pending_loads.push(PendingLoad { job_id, reply });
                        }
                    }
                    ModelState::Unavailable => {
                        let _ = reply.send(Err(format!(
                            "model {model_key} is unavailable after {FAILURE_LIMIT} failures within 5 minutes"
                        )));
                    }
                    ModelState::Running => {
                        // The active job's GenerationFinished resets the slot to Ready;
                        // wait for that before letting the next job proceed.
                        if let Some(slot) = state.slots.get_mut(&model_key) {
                            slot.pending_loads.push(PendingLoad { job_id, reply });
                        }
                    }
                    ModelState::NotLoaded | ModelState::Failed => {
                        match self.begin_load(&myself, state, &model_key).await {
                            Ok(()) => {
                                if let Some(slot) = state.slots.get_mut(&model_key) {
                                    slot.active_job = Some(job_id.clone());
                                    slot.pending_loads.push(PendingLoad { job_id, reply });
                                }
                            }
                            Err(err) => {
                                let _ = reply.send(Err(err.to_string()));
                            }
                        }
                    }
                }
            }

            ModelSupervisorMsg::PrepareModel(model_key, reply) => {
                if !state.config.models.contains_key(&model_key) {
                    let _ = reply.send(Err(ApiError::NotFound(format!(
                        "unknown model: {model_key}"
                    ))));
                    return Ok(());
                }
                let status = state
                    .slots
                    .get(&model_key)
                    .map(|slot| slot.state)
                    .unwrap_or(ModelState::NotLoaded);
                match status {
                    ModelState::Ready | ModelState::Running => {
                        let _ = reply.send(Ok(PrepareOutcome::AlreadyReady));
                    }
                    ModelState::Unavailable => {
                        let _ = reply.send(Err(ApiError::FailedPrecondition(format!(
                            "model {model_key} is unavailable after {FAILURE_LIMIT} failures within 5 minutes"
                        ))));
                    }
                    ModelState::Loading => {
                        let rx = state.load_tx.subscribe();
                        let _ = reply.send(Ok(PrepareOutcome::Loading(rx)));
                    }
                    ModelState::NotLoaded | ModelState::Failed => {
                        let rx = state.load_tx.subscribe();
                        match self.begin_load(&myself, state, &model_key).await {
                            Ok(()) => {
                                let _ = reply.send(Ok(PrepareOutcome::Loading(rx)));
                            }
                            Err(err) => {
                                let _ = reply.send(Err(err));
                            }
                        }
                    }
                }
            }

            ModelSupervisorMsg::UnloadModel(model_key, reply) => {
                if !state.config.models.contains_key(&model_key) {
                    let _ = reply.send(Err(ApiError::NotFound(format!(
                        "unknown model: {model_key}"
                    ))));
                    return Ok(());
                }
                let (proc_ref, pending, was_loading) = {
                    let Some(slot) = state.slots.get_mut(&model_key) else {
                        let _ = reply.send(Ok(()));
                        return Ok(());
                    };
                    if slot.active_job.is_some()
                        || slot.state == ModelState::Running
                        || !slot.pending_loads.is_empty()
                    {
                        let _ = reply.send(Err(ApiError::FailedPrecondition(format!(
                            "model {model_key} is running a job"
                        ))));
                        return Ok(());
                    }
                    let was_loading = slot.state == ModelState::Loading;
                    let proc_ref = slot.process.take();
                    let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                    slot.state = ModelState::NotLoaded;
                    slot.active_job = None;
                    (proc_ref, pending, was_loading)
                };
                if let Some(proc_ref) = proc_ref {
                    if call_t!(proc_ref, ModelProcessMsg::Shutdown, 6500).is_err() {
                        state.dying.push(proc_ref);
                    }
                }
                for pending_load in pending {
                    let _ = pending_load.reply.send(Err("model unloaded".to_string()));
                }
                if was_loading {
                    state.broadcast(ModelEvent {
                        model_key: model_key.clone(),
                        state: "failed".to_string(),
                        error: "model unloaded".to_string(),
                        ..Default::default()
                    });
                }
                let _ = reply.send(Ok(()));
            }

            ModelSupervisorMsg::StartGeneration(
                model_key,
                job_id,
                spec,
                output_dir,
                input_files,
                reply,
            ) => {
                let tick = state.tick();
                let Some(slot) = state.slots.get_mut(&model_key) else {
                    let _ = reply.send(Err(format!("model {model_key} is not loaded")));
                    return Ok(());
                };
                if slot.state != ModelState::Ready {
                    let _ = reply.send(Err(format!(
                        "model {model_key} is not ready (state {})",
                        slot.state.as_str()
                    )));
                    return Ok(());
                }
                let Some(proc_ref) = slot.process.clone() else {
                    let _ = reply.send(Err(format!("model {model_key} process is missing")));
                    return Ok(());
                };
                slot.state = ModelState::Running;
                slot.active_job = Some(job_id.clone());
                slot.last_used = tick;
                if proc_ref
                    .cast(ModelProcessMsg::Generate {
                        job_id: job_id.clone(),
                        spec,
                        output_dir,
                        input_files,
                    })
                    .is_err()
                {
                    slot.state = ModelState::Ready;
                    slot.active_job = None;
                    let _ = reply.send(Err("model process is gone".to_string()));
                } else {
                    let _ = reply.send(Ok(()));
                }
            }

            ModelSupervisorMsg::KillModel(model_key, _job_id, reply) => {
                let (proc_ref, pending, was_loading) = {
                    let Some(slot) = state.slots.get_mut(&model_key) else {
                        let _ = reply.send(());
                        return Ok(());
                    };
                    let was_loading = slot.state == ModelState::Loading;
                    let proc_ref = slot.process.take();
                    let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                    slot.state = ModelState::NotLoaded;
                    slot.active_job = None;
                    (proc_ref, pending, was_loading)
                };
                if let Some(proc_ref) = proc_ref {
                    let _ = proc_ref.cast(ModelProcessMsg::Kill);
                    state.dying.push(proc_ref);
                }
                for pending_load in pending {
                    let _ = pending_load
                        .reply
                        .send(Err("model load cancelled".to_string()));
                }
                if was_loading {
                    state.broadcast(ModelEvent {
                        model_key,
                        state: "failed".to_string(),
                        error: "model load cancelled".to_string(),
                        ..Default::default()
                    });
                }
                let _ = reply.send(());
            }

            ModelSupervisorMsg::GetStates(reply) => {
                let states = state
                    .config
                    .models
                    .keys()
                    .map(|key| {
                        (
                            key.clone(),
                            state
                                .slots
                                .get(key)
                                .map(|slot| slot.state)
                                .unwrap_or(ModelState::NotLoaded),
                        )
                    })
                    .collect();
                let _ = reply.send(states);
            }

            ModelSupervisorMsg::ModelRunnerLoadProgress {
                model_key,
                generation,
                part,
                loaded,
                total,
            } => {
                let Some(slot) = state.slots.get(&model_key) else {
                    return Ok(());
                };
                if slot.generation != generation || slot.state != ModelState::Loading {
                    return Ok(());
                }
                let fraction = if total > 0 {
                    loaded as f32 / total as f32
                } else {
                    0.0
                };
                let progress = Progress {
                    stage: part.clone(),
                    detail: format!("{part}: {loaded} / {total}"),
                    fraction,
                    ..Default::default()
                };
                state.broadcast(ModelEvent {
                    model_key,
                    state: "loading".to_string(),
                    parts: vec![progress],
                    ..Default::default()
                });
            }

            ModelSupervisorMsg::ModelRunnerReady {
                model_key,
                generation,
            } => {
                let tick = state.tick();
                let pending = {
                    let Some(slot) = state.slots.get_mut(&model_key) else {
                        return Ok(());
                    };
                    if slot.generation != generation || slot.state != ModelState::Loading {
                        return Ok(());
                    }
                    slot.state = ModelState::Ready;
                    slot.last_used = tick;
                    let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                    if let Some(next) = pending.last() {
                        slot.active_job = Some(next.job_id.clone());
                    }
                    pending
                };
                state.broadcast(ModelEvent {
                    model_key,
                    state: "ready".to_string(),
                    ..Default::default()
                });
                for pending_load in pending {
                    let _ = pending_load.reply.send(Ok(()));
                }
            }

            ModelSupervisorMsg::ModelRunnerLoadFailed {
                model_key,
                generation,
                error,
            } => {
                let (pending, proc_ref, state_after) = {
                    let Some(slot) = state.slots.get_mut(&model_key) else {
                        return Ok(());
                    };
                    if slot.generation != generation {
                        return Ok(());
                    }
                    let proc_ref = slot.process.take();
                    slot.active_job = None;
                    slot.record_failure(ModelState::Failed);
                    let state_after = slot.state;
                    let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                    (pending, proc_ref, state_after)
                };
                tracing::warn!(model = %model_key, state = state_after.as_str(), error = %error, "model load failed");
                if let Some(proc_ref) = proc_ref {
                    state.dying.push(proc_ref);
                }
                state.broadcast(ModelEvent {
                    model_key,
                    state: "failed".to_string(),
                    error: error.clone(),
                    ..Default::default()
                });
                for pending_load in pending {
                    let _ = pending_load.reply.send(Err(error.clone()));
                }
            }

            ModelSupervisorMsg::GenerationFinished {
                model_key,
                generation,
                job_id,
                ok,
            } => {
                let tick = state.tick();
                let pending = if let Some(slot) = state.slots.get_mut(&model_key) {
                    if slot.generation == generation && slot.state == ModelState::Running {
                        if slot.active_job.as_deref() == Some(job_id.as_str()) {
                            slot.active_job = None;
                            slot.state = ModelState::Ready;
                            slot.last_used = tick;
                            let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                            if let Some(next) = pending.last() {
                                slot.active_job = Some(next.job_id.clone());
                            }
                            tracing::debug!(model = %model_key, job = %job_id, ok, "generation finished");
                            Some(pending)
                        } else {
                            None
                        }
                    } else {
                        None
                    }
                } else {
                    None
                };
                if let Some(pending) = pending {
                    for pending_load in pending {
                        let _ = pending_load.reply.send(Ok(()));
                    }
                }
            }

            ModelSupervisorMsg::RunnerCrashed {
                model_key,
                generation,
                job_id,
                error,
            } => {
                let (proc_ref, pending) = {
                    let Some(slot) = state.slots.get_mut(&model_key) else {
                        return Ok(());
                    };
                    if slot.generation != generation {
                        return Ok(());
                    }
                    let proc_ref = slot.process.take();
                    slot.active_job = None;
                    slot.record_failure(ModelState::NotLoaded);
                    let pending: Vec<_> = slot.pending_loads.drain(..).collect();
                    (proc_ref, pending)
                };
                tracing::warn!(model = %model_key, error = %error, "model runner crashed");
                if let Some(proc_ref) = proc_ref {
                    state.dying.push(proc_ref);
                }
                for pending_load in pending {
                    let _ = pending_load.reply.send(Err(error.clone()));
                }
                if let (Some(job_supervisor), Some(job_id)) = (state.job_supervisor.clone(), job_id)
                {
                    let _ = job_supervisor.cast(JobSupervisorMsg::RunnerCrashed { job_id, error });
                }
            }

            ModelSupervisorMsg::Shutdown(reply) => {
                let mut procs: Vec<ActorRef<ModelProcessMsg>> = Vec::new();
                for slot in state.slots.values_mut() {
                    for pending_load in slot.pending_loads.drain(..) {
                        let _ = pending_load
                            .reply
                            .send(Err("server shutting down".to_string()));
                    }
                    slot.active_job = None;
                    slot.state = ModelState::NotLoaded;
                    if let Some(proc_ref) = slot.process.take() {
                        procs.push(proc_ref);
                    }
                }
                procs.append(&mut state.dying);
                for proc_ref in procs {
                    let _ = call_t!(proc_ref, ModelProcessMsg::Shutdown, 6500);
                }
                let _ = reply.send(());
                myself.stop(None);
            }
        }
        Ok(())
    }

    async fn handle_supervisor_evt(
        &self,
        _myself: ActorRef<Self::Msg>,
        message: SupervisionEvent,
        _state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        if let SupervisionEvent::ActorFailed(actor, error) = message {
            tracing::warn!(?actor, error = %error, "model process actor failed");
        }
        Ok(())
    }
}
