use std::sync::Arc;

use ractor::{Actor, ActorProcessingErr, ActorRef, RpcReplyPort, SupervisionEvent, call_t};

use crate::actors::{
    ActorHandles,
    job_supervisor::{JobSupervisor, JobSupervisorArgs, JobSupervisorMsg},
    model_supervisor::{ModelSupervisor, ModelSupervisorArgs, ModelSupervisorMsg},
};
use crate::config::Config;

pub struct RootSupervisor;

pub struct RootSupervisorArgs {
    pub config: Arc<Config>,
}

pub enum RootSupervisorMsg {
    GetHandles(RpcReplyPort<ActorHandles>),
    Shutdown(RpcReplyPort<()>),
}

pub struct RootSupervisorState {
    model_supervisor: ActorRef<ModelSupervisorMsg>,
    job_supervisor: ActorRef<JobSupervisorMsg>,
}

impl Actor for RootSupervisor {
    type Msg = RootSupervisorMsg;
    type State = RootSupervisorState;
    type Arguments = RootSupervisorArgs;

    async fn pre_start(
        &self,
        myself: ActorRef<Self::Msg>,
        args: Self::Arguments,
    ) -> Result<Self::State, ActorProcessingErr> {
        let (model_supervisor, _ms_handle) = Actor::spawn_linked(
            None,
            ModelSupervisor,
            ModelSupervisorArgs {
                config: args.config.clone(),
            },
            myself.get_cell(),
        )
        .await
        .map_err(|err| -> ActorProcessingErr {
            format!("failed to spawn model supervisor: {err}").into()
        })?;

        let (job_supervisor, _js_handle) = Actor::spawn_linked(
            None,
            JobSupervisor,
            JobSupervisorArgs {
                config: args.config,
                model_supervisor: model_supervisor.clone(),
            },
            myself.get_cell(),
        )
        .await
        .map_err(|err| -> ActorProcessingErr {
            format!("failed to spawn job supervisor: {err}").into()
        })?;

        call_t!(
            model_supervisor,
            ModelSupervisorMsg::SetJobSupervisor,
            5_000,
            job_supervisor.clone()
        )
        .map_err(|err| -> ActorProcessingErr {
            format!("failed to attach job supervisor to model supervisor: {err}").into()
        })?;

        Ok(RootSupervisorState {
            model_supervisor,
            job_supervisor,
        })
    }

    async fn handle(
        &self,
        myself: ActorRef<Self::Msg>,
        message: Self::Msg,
        state: &mut Self::State,
    ) -> Result<(), ActorProcessingErr> {
        match message {
            RootSupervisorMsg::GetHandles(reply) => {
                let _ = reply.send(ActorHandles {
                    model_supervisor: state.model_supervisor.clone(),
                    job_supervisor: state.job_supervisor.clone(),
                });
            }
            RootSupervisorMsg::Shutdown(reply) => {
                let model_supervisor = state.model_supervisor.clone();
                let job_supervisor = state.job_supervisor.clone();
                let _ = call_t!(model_supervisor, ModelSupervisorMsg::Shutdown, 20_000);
                let _ = call_t!(job_supervisor, JobSupervisorMsg::Shutdown, 5_000);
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
            tracing::warn!(?actor, error = %error, "supervised actor failed");
        }
        Ok(())
    }
}
