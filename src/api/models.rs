#![allow(refining_impl_trait)]

use std::sync::Arc;

use connectrpc::{
    ConnectError, RequestContext, Response, ServiceRequest, ServiceResult, ServiceStream,
};
use futures_util::stream;
use ractor::ActorRef;
use ractor::call_t;
use tokio::sync::broadcast;

use crate::actors::model_supervisor::{ModelState, ModelSupervisorMsg, PrepareOutcome};
use crate::config::Config;
use crate::error::ApiError;
use crate::proto::localdiff::v1::{
    ListModelsRequest, ListModelsResponse, Mode, ModelEvent, ModelInfo, Models, ParamSpec,
    PrepareModelRequest, UnloadModelRequest, UnloadModelResponse,
};

pub struct ModelsService {
    config: Arc<Config>,
    supervisor: ActorRef<ModelSupervisorMsg>,
}

impl ModelsService {
    pub fn new(config: Arc<Config>, supervisor: ActorRef<ModelSupervisorMsg>) -> Self {
        Self { config, supervisor }
    }

    fn model_infos(
        &self,
        states: &std::collections::HashMap<String, ModelState>,
    ) -> Vec<ModelInfo> {
        self.config
            .models
            .iter()
            .map(|(key, model)| {
                let state = states.get(key).copied().unwrap_or(ModelState::NotLoaded);
                ModelInfo {
                    key: key.clone(),
                    label: model.label.clone(),
                    note: model.note.clone(),
                    modes: model
                        .modes
                        .iter()
                        .map(|m| mode_from_str(m).into())
                        .collect(),
                    default_modes: model
                        .default_for
                        .iter()
                        .map(|m| mode_from_str(m).into())
                        .collect(),
                    max_input_images: model.max_input_images.map(|max| max as u32),
                    variants: model.variants.clone(),
                    params: model
                        .params
                        .iter()
                        .map(|(name, spec)| ParamSpec {
                            name: name.clone(),
                            min: spec.min,
                            max: spec.max,
                            default: spec.default,
                            step: spec.step,
                            ..Default::default()
                        })
                        .collect(),
                    estimated_bytes: (model.estimated_gb * 1_000_000_000.0) as i64,
                    resident: state.resident(),
                    state: state.as_str().to_string(),
                    ..Default::default()
                }
            })
            .collect()
    }
}

impl Models for ModelsService {
    async fn list_models(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, ListModelsRequest>,
    ) -> ServiceResult<ListModelsResponse> {
        let states =
            call_t!(self.supervisor, ModelSupervisorMsg::GetStates, 5_000).map_err(|err| {
                ConnectError::internal(format!("model supervisor unavailable: {err}"))
            })?;
        Response::ok(ListModelsResponse {
            models: self.model_infos(&states),
            ..Default::default()
        })
    }

    async fn prepare_model(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, PrepareModelRequest>,
    ) -> ServiceResult<ServiceStream<ModelEvent>> {
        let key = request.model_key.to_string();

        if !self.config.models.contains_key(&key) {
            let stream: ServiceStream<ModelEvent> = Box::pin(stream::once(async move {
                Err::<ModelEvent, ConnectError>(ConnectError::not_found(format!(
                    "unknown model: {key}"
                )))
            }));
            return Ok(Response::stream(stream));
        }

        let outcome = call_t!(
            self.supervisor,
            ModelSupervisorMsg::PrepareModel,
            5_000,
            key.clone()
        )
        .map_err(|err| ConnectError::internal(format!("model supervisor unavailable: {err}")))?;

        match outcome {
            Ok(PrepareOutcome::AlreadyReady) => {
                let event = ModelEvent {
                    model_key: key,
                    state: "ready".to_string(),
                    ..Default::default()
                };
                let stream: ServiceStream<ModelEvent> =
                    Box::pin(stream::once(async move { Ok(event) }));
                Ok(Response::stream(stream))
            }
            Ok(PrepareOutcome::Loading(rx)) => {
                let model_key = key;
                let events = stream::unfold((rx, false), move |(mut rx, done)| {
                    let model_key = model_key.clone();
                    async move {
                        if done {
                            return None;
                        }
                        loop {
                            match rx.recv().await {
                                Ok(event) if event.model_key == model_key => {
                                    let terminal =
                                        event.state == "ready" || event.state == "failed";
                                    return Some((Ok(event), (rx, terminal)));
                                }
                                Ok(_) => continue,
                                Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                Err(broadcast::error::RecvError::Closed) => return None,
                            }
                        }
                    }
                });
                let stream: ServiceStream<ModelEvent> = Box::pin(events);
                Ok(Response::stream(stream))
            }
            Err(api_error) => {
                let stream: ServiceStream<ModelEvent> = Box::pin(stream::once(async move {
                    Err::<ModelEvent, ConnectError>(api_error.into_connect())
                }));
                Ok(Response::stream(stream))
            }
        }
    }

    async fn unload_model(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, UnloadModelRequest>,
    ) -> ServiceResult<UnloadModelResponse> {
        let key = request.model_key.to_string();
        let outcome = call_t!(
            self.supervisor,
            ModelSupervisorMsg::UnloadModel,
            12_000,
            key
        )
        .map_err(|err| ConnectError::internal(format!("model supervisor unavailable: {err}")))?;
        outcome.map_err(ApiError::into_connect)?;
        Response::ok(UnloadModelResponse::default())
    }
}

fn mode_from_str(mode: &str) -> Mode {
    match mode {
        "image" => Mode::IMAGE,
        "edit" => Mode::EDIT,
        "video" => Mode::VIDEO,
        "audio" => Mode::AUDIO,
        "upscale" => Mode::UPSCALE,
        _ => Mode::MODE_UNSPECIFIED,
    }
}
