// Placeholder shell for M0; the full UI adapter replaces this in PR 4.
// Calls ListModels over the binary Connect transport the adapter will use.
import { createClient } from "@connectrpc/connect";
import { Models } from "./client/localdiff/v1/models_pb";
import { createTransport } from "./transport";

const models = createClient(Models, createTransport("/"));
models
  .listModels({})
  .then((response) => console.log("localdiff", response.models.length, "models"))
  .catch((error) => console.warn("localdiff server unreachable", error));
