#![allow(refining_impl_trait)]

use connectrpc::{
    ConnectError, RequestContext, Response, ServiceRequest, ServiceResult, ServiceStream,
};
use futures_util::stream;
use ractor::ActorRef;
use ractor::call_t;
use tokio::sync::broadcast;

use crate::actors::job_supervisor::{JobSupervisorMsg, WatchStart};
use crate::error::ApiError;
use crate::proto::localdiff::v1::job_event::Kind;
use crate::proto::localdiff::v1::{
    CancelJobRequest, CancelJobResponse, DeleteFinishedJobsRequest, DeleteFinishedJobsResponse,
    DeleteJobRequest, DeleteJobResponse, GetJobRequest, JobEvent, JobFinished, JobSnapshot,
    JobSummary, Jobs, ListJobsRequest, ListJobsResponse, SubmitJobRequest, SubmitJobResponse,
    WatchJobRequest,
};

pub struct JobsService {
    supervisor: ActorRef<JobSupervisorMsg>,
}

impl JobsService {
    pub fn new(supervisor: ActorRef<JobSupervisorMsg>) -> Self {
        Self { supervisor }
    }
}

struct WatchStreamState {
    snapshot: Option<JobSnapshot>,
    finished: Option<JobFinished>,
    rx: Option<broadcast::Receiver<JobEvent>>,
    done: bool,
    job_id: String,
}

impl Jobs for JobsService {
    async fn submit_job(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, SubmitJobRequest>,
    ) -> ServiceResult<SubmitJobResponse> {
        let owned = request.to_owned_message();
        let spec = owned.spec.into_option().unwrap_or_default();
        let result = call_t!(self.supervisor, JobSupervisorMsg::Submit, 5_000, spec)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        let job_id = result.map_err(ApiError::into_connect)?;
        Response::ok(SubmitJobResponse {
            job_id,
            ..Default::default()
        })
    }

    async fn watch_job(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, WatchJobRequest>,
    ) -> ServiceResult<ServiceStream<JobEvent>> {
        let job_id = request.job_id.to_string();
        let result = call_t!(
            self.supervisor,
            JobSupervisorMsg::Watch,
            5_000,
            job_id.clone()
        )
        .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;

        match result {
            Err(api_error) => {
                let stream: ServiceStream<JobEvent> = Box::pin(stream::once(async move {
                    Err::<JobEvent, ConnectError>(api_error.into_connect())
                }));
                Ok(Response::stream(stream))
            }
            Ok(WatchStart {
                snapshot,
                finished,
                rx,
            }) => {
                let state = WatchStreamState {
                    snapshot: Some(snapshot),
                    finished,
                    rx,
                    done: false,
                    job_id,
                };
                let events = stream::unfold(state, move |mut state| async move {
                    if state.done {
                        return None;
                    }
                    if let Some(snapshot) = state.snapshot.take() {
                        let event = JobEvent {
                            job_id: state.job_id.clone(),
                            kind: Some(Kind::Snapshot(Box::new(snapshot))),
                            ..Default::default()
                        };
                        return Some((Ok(event), state));
                    }
                    if let Some(finished) = state.finished.take() {
                        state.done = true;
                        let event = JobEvent {
                            job_id: state.job_id.clone(),
                            kind: Some(Kind::Finished(Box::new(finished))),
                            ..Default::default()
                        };
                        return Some((Ok(event), state));
                    }
                    if state.rx.is_some() {
                        let received = {
                            let rx = state.rx.as_mut().expect("checked above");
                            loop {
                                match rx.recv().await {
                                    Ok(event) => break Some(event),
                                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                                    Err(broadcast::error::RecvError::Closed) => break None,
                                }
                            }
                        };
                        match received {
                            Some(event) => {
                                if matches!(event.kind, Some(Kind::Finished(_))) {
                                    state.done = true;
                                    state.rx = None;
                                }
                                return Some((Ok(event), state));
                            }
                            None => return None,
                        }
                    }
                    None
                });
                let stream: ServiceStream<JobEvent> = Box::pin(events);
                Ok(Response::stream(stream))
            }
        }
    }

    async fn cancel_job(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, CancelJobRequest>,
    ) -> ServiceResult<CancelJobResponse> {
        let job_id = request.job_id.to_string();
        let result = call_t!(self.supervisor, JobSupervisorMsg::Cancel, 7_000, job_id)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        result.map_err(ApiError::into_connect)?;
        Response::ok(CancelJobResponse::default())
    }

    async fn list_jobs(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, ListJobsRequest>,
    ) -> ServiceResult<ListJobsResponse> {
        let jobs = call_t!(self.supervisor, JobSupervisorMsg::List, 5_000)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        Response::ok(ListJobsResponse {
            jobs,
            ..Default::default()
        })
    }

    async fn get_job(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, GetJobRequest>,
    ) -> ServiceResult<JobSummary> {
        let job_id = request.job_id.to_string();
        let result = call_t!(self.supervisor, JobSupervisorMsg::Get, 5_000, job_id)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        Response::ok(result.map_err(ApiError::into_connect)?)
    }

    async fn delete_job(
        &self,
        _ctx: RequestContext,
        request: ServiceRequest<'_, DeleteJobRequest>,
    ) -> ServiceResult<DeleteJobResponse> {
        let job_id = request.job_id.to_string();
        let result = call_t!(self.supervisor, JobSupervisorMsg::Delete, 7_000, job_id)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        result.map_err(ApiError::into_connect)?;
        Response::ok(DeleteJobResponse::default())
    }

    async fn delete_finished_jobs(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, DeleteFinishedJobsRequest>,
    ) -> ServiceResult<DeleteFinishedJobsResponse> {
        let result = call_t!(self.supervisor, JobSupervisorMsg::DeleteFinished, 30_000)
            .map_err(|err| ConnectError::internal(format!("job supervisor unavailable: {err}")))?;
        let deleted = result.map_err(ApiError::into_connect)?;
        Response::ok(DeleteFinishedJobsResponse {
            deleted,
            ..Default::default()
        })
    }
}
