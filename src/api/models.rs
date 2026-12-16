#![allow(refining_impl_trait)]

use std::sync::Arc;

use connectrpc::{
    ConnectError, RequestContext, Response, ServiceRequest, ServiceResult, ServiceStream,
};
use futures_util::stream;

use crate::config::Config;
use crate::proto::diffusers::v1::{
    ListModelsRequest, ListModelsResponse, Mode, ModelEvent, ModelInfo, Models, ParamSpec,
    PrepareModelRequest, UnloadModelRequest, UnloadModelResponse,
};

pub struct ModelsService {
    config: Arc<Config>,
}

impl ModelsService {
    pub fn new(config: Arc<Config>) -> Self {
        Self { config }
    }

    pub fn model_infos(&self) -> Vec<ModelInfo> {
        self.config
            .models
            .iter()
            .map(|(key, model)| ModelInfo {
                key: key.clone(),
                label: model.label.clone(),
                note: model.note.clone(),
                modes: model
                    .modes
                    .iter()
                    .map(|m| mode_from_str(m).into())
                    .collect(),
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
                resident: false,
                state: "not_loaded".to_string(),
                ..Default::default()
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
        Response::ok(ListModelsResponse {
            models: self.model_infos(),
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
            return Err(ConnectError::not_found(format!("unknown model: {key}")));
        }

        // PR 2 transport spike: placeholder load stream until the model actors land in PR 3.
        let events = vec![
            Ok(ModelEvent {
                model_key: key.clone(),
                state: "loading".to_string(),
                ..Default::default()
            }),
            Ok(ModelEvent {
                model_key: key,
                state: "ready".to_string(),
                ..Default::default()
            }),
        ];
        Ok(Response::stream(stream::iter(events)))
    }

    async fn unload_model(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, UnloadModelRequest>,
    ) -> ServiceResult<UnloadModelResponse> {
        let key = request.model_key.to_string();
        if !self.config.models.contains_key(&key) {
            return Err(ConnectError::not_found(format!("unknown model: {key}")));
        }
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
