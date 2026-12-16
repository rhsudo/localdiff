// Placeholder shell for M0; the Connect UI adapter replaces this in M1.
fetch("/healthz")
  .then((r) => console.log("localdiff", r.ok ? "ready" : "offline"))
  .catch(() => console.warn("localdiff server unreachable"));
