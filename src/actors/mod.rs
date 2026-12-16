pub mod job_supervisor;
pub mod model_process;
pub mod model_supervisor;
pub mod root;

use std::sync::Arc;
use std::time::Duration;

use anyhow::{Result, anyhow};
use ractor::{Actor, ActorRef, call_t};

use crate::actors::job_supervisor::JobSupervisorMsg;
use crate::actors::model_supervisor::ModelSupervisorMsg;
use crate::actors::root::{RootSupervisor, RootSupervisorArgs, RootSupervisorMsg};
use crate::config::Config;

#[derive(Clone)]
pub struct ActorHandles {
    pub model_supervisor: ActorRef<ModelSupervisorMsg>,
    pub job_supervisor: ActorRef<JobSupervisorMsg>,
}

pub struct ActorTree {
    root: ActorRef<RootSupervisorMsg>,
    root_join: tokio::task::JoinHandle<()>,
    handles: ActorHandles,
}

impl ActorTree {
    pub fn handles(&self) -> ActorHandles {
        self.handles.clone()
    }

    pub async fn shutdown(self) -> Result<()> {
        let _ = call_t!(self.root, RootSupervisorMsg::Shutdown, 25_000);
        if tokio::time::timeout(Duration::from_secs(5), self.root_join)
            .await
            .is_err()
        {
            tracing::warn!("root supervisor did not stop within 5 seconds");
        }
        Ok(())
    }
}

pub async fn start(config: Arc<Config>) -> Result<ActorTree> {
    let (root, root_join) = Actor::spawn(None, RootSupervisor, RootSupervisorArgs { config })
        .await
        .map_err(|err| anyhow!("failed to spawn root supervisor: {err}"))?;
    let handles = call_t!(root, RootSupervisorMsg::GetHandles, 10_000)
        .map_err(|err| anyhow!("root supervisor unavailable: {err}"))?;
    Ok(ActorTree {
        root,
        root_join,
        handles,
    })
}
