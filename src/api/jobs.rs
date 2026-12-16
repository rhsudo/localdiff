#![allow(refining_impl_trait)]

use connectrpc::{ConnectError, RequestContext, ServiceRequest, ServiceResult, ServiceStream};

use crate::proto::diffusers::v1::{
    CancelJobRequest, CancelJobResponse, JobEvent, Jobs, SubmitJobRequest, SubmitJobResponse,
    WatchJobRequest,
};

/// Jobs service placeholder for PR 2; real queueing lands with the actor tree in PR 3/4.
pub struct JobsService;

impl JobsService {
    pub fn new() -> Self {
        Self
    }
}

impl Jobs for JobsService {
    async fn submit_job(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, SubmitJobRequest>,
    ) -> ServiceResult<SubmitJobResponse> {
        Err(ConnectError::unimplemented("Jobs.SubmitJob lands in PR 4"))
    }

    async fn watch_job(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, WatchJobRequest>,
    ) -> ServiceResult<ServiceStream<JobEvent>> {
        Err(ConnectError::unimplemented("Jobs.WatchJob lands in PR 4"))
    }

    async fn cancel_job(
        &self,
        _ctx: RequestContext,
        _request: ServiceRequest<'_, CancelJobRequest>,
    ) -> ServiceResult<CancelJobResponse> {
        Err(ConnectError::unimplemented("Jobs.CancelJob lands in PR 4"))
    }
}
