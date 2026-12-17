import { create } from "@bufbuild/protobuf";
import { createClient } from "@connectrpc/connect";
import {
  Mode,
  Models,
  PrepareModelRequestSchema,
  UnloadModelRequestSchema,
} from "./client/localdiff/v1/models_pb";
import {
  JobSpecSchema,
  Jobs,
  JobStatus,
  SubmitJobRequestSchema,
  WatchJobRequestSchema,
  CancelJobRequestSchema,
} from "./client/localdiff/v1/jobs_pb";

export const MODE_BY_NAME = {
  image: Mode.IMAGE,
  edit: Mode.EDIT,
  video: Mode.VIDEO,
  audio: Mode.AUDIO,
  upscale: Mode.UPSCALE,
};

export function modeName(mode) {
  if (mode === Mode.IMAGE) return "image";
  if (mode === Mode.EDIT) return "edit";
  if (mode === Mode.VIDEO) return "video";
  if (mode === Mode.AUDIO) return "audio";
  if (mode === Mode.UPSCALE) return "upscale";
  return "unknown";
}

export class LocaldiffAdapter {
  constructor(transport) {
    this.modelsClient = createClient(Models, transport);
    this.jobsClient = createClient(Jobs, transport);
    this.modelCache = new Map();
    this.onModel = null;
    this.activeJobId = null;
  }

  async listModels() {
    const response = await this.modelsClient.listModels({});
    this.modelCache = new Map(response.models.map((model) => [model.key, model]));
    return response.models;
  }

  model(modelKey) {
    return this.modelCache.get(modelKey);
  }

  /// Legacy adapter method: validates that the selected model is known to the server.
  async check(modelKey) {
    const models = await this.listModels();
    const found = models.find((model) => model.key === modelKey);
    if (!found) throw new Error(`model ${modelKey} is not available`);
    return found;
  }

  isReady(modelKey) {
    const model = this.model(modelKey);
    return !!model && (model.state === "ready" || model.state === "running");
  }

  notifyModel(modelKey) {
    const model = this.model(modelKey);
    if (model) this.onModel?.(model);
  }

  /// Loads a model if needed and streams load progress until ready/failed.
  async prepare(modelKey, { signal, onEvent } = {}) {
    const stream = this.modelsClient.prepareModel(
      create(PrepareModelRequestSchema, { modelKey }),
      { signal },
    );
    for await (const event of stream) {
      onEvent?.(event);
      const cached = this.model(modelKey);
      if (cached) {
        cached.state = event.state;
        cached.resident = event.state === "loading" || event.state === "ready" || event.state === "running";
      }
      if (event.state === "failed") {
        throw new Error(event.error || "model load failed");
      }
      if (event.state === "ready") {
        await this.listModels();
        this.notifyModel(modelKey);
        return this.model(modelKey);
      }
    }
    throw new Error("prepare stream ended before the model was ready");
  }

  async unload(modelKey) {
    await this.modelsClient.unloadModel(create(UnloadModelRequestSchema, { modelKey }));
    await this.listModels();
    this.notifyModel(modelKey);
  }

  async cancel(jobId) {
    if (!jobId) return;
    await this.jobsClient.cancelJob(create(CancelJobRequestSchema, { jobId }));
  }

  async listJobs() {
    const response = await this.jobsClient.listJobs({});
    return response.jobs;
  }

  async getJob(jobId) {
    return this.jobsClient.getJob({ jobId });
  }

  async deleteJob(jobId) {
    await this.jobsClient.deleteJob({ jobId });
  }

  async deleteFinishedJobs() {
    const response = await this.jobsClient.deleteFinishedJobs({});
    return response.deleted;
  }

  /// Watch a job to its terminal event, invoking onEvent for every event.
  async watchJob(jobId, { signal, onEvent } = {}) {
    const stream = this.jobsClient.watchJob(
      create(WatchJobRequestSchema, { jobId }),
      { signal },
    );
    let finished = null;
    for await (const event of stream) {
      onEvent?.(event);
      if (event.kind.case === "finished") {
        finished = event.kind.value;
        break;
      }
    }
    if (!finished) throw new Error("job stream closed before the job finished");
    return finished;
  }

  /// Submit a job, watch to completion, and return { jobId, artifact }.
  async run(specInit, { signal, onEvent } = {}) {
    const spec = create(JobSpecSchema, { ...specInit, source: specInit.source || "ui" });
    const submitted = await this.jobsClient.submitJob(
      create(SubmitJobRequestSchema, { spec }),
      { signal },
    );
    const jobId = submitted.jobId;
    this.activeJobId = jobId;
    onEvent?.({ case: "submitted", jobId });
    try {
      const finished = await this.watchJob(jobId, { signal, onEvent });
      if (finished.status === JobStatus.DONE) {
        return { jobId, artifact: finished.artifact };
      }
      if (finished.status === JobStatus.CANCELLED) {
        const error = new Error(finished.error || "job cancelled");
        error.cancelled = true;
        throw error;
      }
      throw new Error(finished.error || "generation failed");
    } finally {
      if (this.activeJobId === jobId) this.activeJobId = null;
    }
  }
}
