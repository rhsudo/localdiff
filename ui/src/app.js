import { Code } from "@connectrpc/connect";
import { AUTH_TOKEN_KEY, createTransport } from "./transport.js";
import { LocaldiffAdapter, MODE_BY_NAME, modeName } from "./adapter.js";
import { JobStatus } from "./client/localdiff/v1/jobs_pb";
import {
  ACE_LANGUAGES,
  ACE_KEYSCALES,
  ACE_TIME_SIGNATURES,
  DURATION_LABELS,
  SHOWCASE_EXAMPLES,
  SONG_EXAMPLES,
} from "./song-examples.js";

const $ = (id) => document.getElementById(id);
const icon = (name) =>
  `<svg class="icon" aria-hidden="true"><use href="#i-${name}"/></svg>`;

function node(html) {
  const template = document.createElement("template");
  template.innerHTML = html.trim();
  return template.content.firstElementChild;
}

function iconNode(name) {
  return node(icon(name));
}

function uid() {
  return crypto.randomUUID ? crypto.randomUUID() : `${Date.now()}-${Math.random()}`;
}

function errorMessage(error) {
  if (!error) return "Unknown error";
  if (typeof error === "string") return error;
  return error.message || String(error);
}

function formatBytes(value) {
  const bytes = Number(value) || 0;
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  let n = bytes;
  let index = 0;
  while (n >= 1000 && index < units.length - 1) {
    n /= 1000;
    index += 1;
  }
  const digits = n >= 100 ? 0 : n >= 10 ? 1 : 2;
  return `${n.toFixed(digits).replace(/(\.0+|(\.\d*[1-9])0+)$/, "$1")} ${units[index]}`;
}

function formatTime(seconds) {
  if (!Number.isFinite(seconds) || seconds < 0) return "";
  if (seconds < 60) return `${Math.ceil(seconds)} s`;
  return `${Math.round(seconds / 60)} min`;
}

function isTerminalStatus(status) {
  return status === JobStatus.DONE || status === JobStatus.FAILED || status === JobStatus.CANCELLED;
}

function statusLabel(status) {
  switch (status) {
    case JobStatus.QUEUED: return "queued";
    case JobStatus.LOADING_MODEL: return "loading model";
    case JobStatus.RUNNING: return "running";
    case JobStatus.SAVING: return "saving";
    case JobStatus.DONE: return "done";
    case JobStatus.FAILED: return "failed";
    case JobStatus.CANCELLED: return "cancelled";
    default: return "unknown";
  }
}

function sourceLabel(source) {
  return String(source || "api").toLowerCase();
}

function formatTimestamp(value) {
  if (!value) return "";
  const date = new Date(Number(value));
  return Number.isNaN(date.getTime()) ? "" : date.toLocaleString();
}

function mapProgress(progress) {
  if (!progress) return null;
  return {
    stage: progress.stage || "",
    step: Number(progress.step) || 0,
    totalSteps: Number(progress.totalSteps) || 0,
    detail: progress.detail || "",
    fraction: Number.isFinite(Number(progress.fraction)) ? Number(progress.fraction) : 0,
  };
}

function mapArtifact(artifact) {
  if (!artifact) return null;
  return {
    url: artifact.url || "",
    mimeType: artifact.mimeType || "application/octet-stream",
    width: Number(artifact.width) || 0,
    height: Number(artifact.height) || 0,
    durationS: Number(artifact.durationS) || 0,
    bytes: Number(artifact.bytes) || 0,
  };
}

function recordFromSummary(summary) {
  const spec = summary.spec || {};
  const model = state.models.find((candidate) => candidate.key === spec.modelKey) || null;
  const status = summary.status;
  const createdAt = Number(summary.createdAtMs || 0n);
  const finishedAt = Number(summary.finishedAtMs || 0n);
  return {
    id: summary.jobId,
    jobId: summary.jobId,
    modelKey: spec.modelKey || "",
    modelLabel: model?.label || spec.modelKey || "Unknown model",
    mode: spec.mode != null ? modeName(spec.mode) : "image",
    prompt: spec.prompt || "",
    negativePrompt: spec.negativePrompt || "",
    lyrics: spec.lyrics || "",
    width: spec.width ?? null,
    height: spec.height ?? null,
    steps: spec.steps ?? null,
    seed: spec.seed ?? null,
    cfg: spec.cfg != null ? Number(spec.cfg) : null,
    lora: spec.lora || "",
    loraScale: spec.loraScale != null ? Number(spec.loraScale) : null,
    durationS: spec.durationS != null ? Number(spec.durationS) : null,
    frames: spec.frames ?? null,
    upscaleFactor: spec.upscaleFactor != null ? Number(spec.upscaleFactor) : null,
    creativity: spec.creativity ?? null,
    bpm: spec.bpm ?? null,
    keyscale: spec.keyscale || "",
    timesignature: spec.timesignature || "",
    language: spec.vocalLanguage || "",
    source: summary.source || spec.source || "api",
    status,
    statusName: statusLabel(status),
    progress: mapProgress(summary.progress),
    error: summary.error || "",
    artifact: mapArtifact(summary.artifact),
    inputArtifacts: (summary.inputArtifacts || []).map(mapArtifact).filter(Boolean),
    createdAt: createdAt > 0 ? createdAt : finishedAt > 0 ? finishedAt : Date.now(),
    finishedAt: finishedAt > 0 ? finishedAt : null,
    spec: summary.spec,
  };
}

function recordMediaGroup(record) {
  if (record.mode === "video") return "video";
  if (record.mode === "audio") return "audio";
  return "image";
}

function finishedDisplayRecords() {
  return state.records.filter((record) => record.artifact && record.status === JobStatus.DONE);
}

function oldestActiveRecord() {
  const active = state.records.filter((record) => !isTerminalStatus(record.status));
  if (!active.length) return null;
  return active.slice().sort((a, b) => (a.createdAt || 0) - (b.createdAt || 0))[0];
}

let showcaseCache = null;

function showcaseRecords() {
  if (showcaseCache) return showcaseCache;
  showcaseCache = SHOWCASE_EXAMPLES.map((item, index) => {
    const mimeType = item.mode === "video"
      ? "video/mp4"
      : item.mode === "audio"
        ? "audio/mpeg"
        : "image/webp";
    return {
      id: `example:${item.id || index}`,
      jobId: null,
      example: true,
      title: item.title || "",
      modelKey: "",
      modelLabel: "Example",
      mode: item.mode,
      prompt: item.prompt || "",
      negativePrompt: "",
      lyrics: item.lyrics || "",
      width: item.width ?? null,
      height: item.height ?? null,
      steps: null,
      seed: null,
      cfg: null,
      lora: "",
      loraScale: null,
      durationS: item.duration ?? null,
      frames: item.frames ?? null,
      upscaleFactor: null,
      creativity: null,
      bpm: item.bpm ?? null,
      keyscale: item.keyscale || "",
      timesignature: item.timesignature || "",
      language: item.language || "",
      source: "example",
      status: JobStatus.DONE,
      statusName: "example",
      progress: null,
      error: "",
      artifact: mapArtifact({
        url: item.url,
        mimeType,
        width: item.width || 0,
        height: item.height || 0,
        durationS: item.duration || 0,
        bytes: 0,
      }),
      inputArtifacts: item.inputUrl
        ? [mapArtifact({
            url: item.inputUrl,
            mimeType: "image/webp",
            width: 1024,
            height: 1024,
            durationS: 0,
            bytes: 0,
          })]
        : [],
      posterUrl: item.posterUrl || null,
      createdAt: null,
      finishedAt: null,
      spec: null,
    };
  });
  return showcaseCache;
}

function isFavorite(record) {
  return Boolean(record?.jobId) && state.favorites.includes(record.jobId);
}

function toggleFavorite(record) {
  if (!record?.jobId || record.example) return;
  const id = record.jobId;
  state.favorites = state.favorites.includes(id)
    ? state.favorites.filter((favorite) => favorite !== id)
    : [id, ...state.favorites];
  writeStorage(STORAGE.favorites, state.favorites);
  if (state.currentRecord?.jobId === id && !$("record")?.hidden) {
    renderDetails(state.currentRecord);
  }
  if (!$("library")?.hidden) renderLibrary();
}

const STORAGE = {
  history: "localdiff:history",
  prompts: "localdiff:prompts",
  settings: "localdiff:settings",
  favorites: "localdiff:favorites",
};
const AUTH_COOKIE = "localdiff_token";
const AUTH_COOKIE_MAX_AGE = 60 * 60 * 24 * 30;

function readStoredAuthToken() {
  try {
    return { available: true, token: localStorage.getItem(AUTH_TOKEN_KEY) || "" };
  } catch {
    return { available: false, token: "" };
  }
}

function readAuthToken() {
  return readStoredAuthToken().token;
}

function writeAuthToken(token) {
  try {
    if (token) localStorage.setItem(AUTH_TOKEN_KEY, token);
    else localStorage.removeItem(AUTH_TOKEN_KEY);
  } catch {
    // Storage can be unavailable in private browsing; the cookie still works per-tab.
  }
  syncAuthCookie(token);
}

function syncAuthCookie(token) {
  let value = token;
  if (value === undefined) {
    const stored = readStoredAuthToken();
    // If localStorage is unavailable, keep any existing cookie rather than
    // interpreting failure as "no token" and deleting a valid session.
    if (!stored.available) return;
    value = stored.token;
  }
  try {
    document.cookie = value
      ? `${AUTH_COOKIE}=${encodeURIComponent(value)}; Path=/; SameSite=Strict; Max-Age=${AUTH_COOKIE_MAX_AGE}`
      : `${AUTH_COOKIE}=; Path=/; SameSite=Strict; Max-Age=0`;
  } catch {
    // Cookies can be disabled; signed media URLs still work.
  }
}

function promptForToken() {
  const value = window.prompt(
    "This server requires an access token. Enter the auth_token from the server config:",
    readAuthToken(),
  );
  if (value == null) return "";
  const token = value.trim();
  writeAuthToken(token);
  return token;
}

function isUnauthenticated(error) {
  return error?.code === Code.Unauthenticated;
}

async function withAuthRetry(action) {
  try {
    return await action();
  } catch (error) {
    if (!isUnauthenticated(error)) throw error;
    const token = promptForToken();
    if (!token) throw error;
    return await action();
  }
}

function readStorage(key, fallback) {
  try {
    const raw = localStorage.getItem(key);
    return raw ? JSON.parse(raw) : fallback;
  } catch {
    return fallback;
  }
}

function writeStorage(key, value) {
  try {
    localStorage.setItem(key, JSON.stringify(value));
  } catch {
    // Storage can be unavailable in private browsing; the UI still works in-memory.
  }
}

function removeStorage(key) {
  try {
    localStorage.removeItem(key);
  } catch {
    // Storage can be unavailable in private browsing; the UI still works in-memory.
  }
}

function readFavorites() {
  const stored = readStorage(STORAGE.favorites, []);
  return Array.isArray(stored)
    ? stored.filter((id) => typeof id === "string")
    : [];
}

const STAGE_LABELS = {
  text_encoder: "Reading the prompt",
  vision_encoder: "Reading the picture",
  vae_encoder: "Encoding the picture",
  condition_encoder: "Reading the lyrics",
  denoise: "Starting",
  vae: "Finishing",
  transformer: "Preparing",
  unet: "Preparing",
};

const PART_COLORS = {
  denoiser: "var(--part-denoiser)",
  lora: "var(--part-lora)",
  text_encoder: "var(--part-text)",
  vae: "var(--part-vae)",
  vision_encoder: "var(--part-vision)",
  condition_encoder: "var(--part-condition)",
};

const MODE_LABELS = {
  image: "Image",
  edit: "Edit",
  video: "Video",
  audio: "Audio",
  upscale: "Upscale",
};

const MODE_ICONS = {
  image: "image",
  edit: "edit",
  video: "video",
  audio: "audio",
  upscale: "upscale",
};

const RATIOS = [
  ["1:1", 1, 1],
  ["4:3", 4, 3],
  ["3:4", 3, 4],
  ["3:2", 3, 2],
  ["2:3", 2, 3],
  ["16:9", 16, 9],
  ["9:16", 9, 16],
];

const EDGES = [512, 768, 1024];
const AUDIO_DURATIONS = [10, 30, 60, 120, 180, 240];
const MAX_REFERENCE_EDGE = 2048;
const MAX_UPLOAD_BYTES = 15 * 1024 * 1024;

const EXAMPLE_REFS = [
  ["qwen-claymation.webp", "Claymation portrait"],
  ["flux-kyoto.webp", "Quiet Kyoto street"],
  ["fox-under-lanterns.webp", "Fox under lanterns"],
  ["sunrise-heron.webp", "Heron at sunrise"],
  ["tangerine-cassette.webp", "Tangerine cassette"],
  ["glass-spectrum.webp", "Glass spectrum"],
];

const EXAMPLE_PROMPTS = {
  image: [
    "A translucent tangerine cassette and white earbuds on a deep blue background, hard sunlight, sharp shadows, studio photography.",
    "A blue heron in a still lake at sunrise, soft mist, warm golden light, nature photography.",
    "A quiet street in Kyoto in autumn, red maple leaves, wooden houses, soft evening light, film photo.",
  ],
  edit: [
    "Turn this picture into a soft watercolor painting.",
    "Make the background snowy mountains at dusk.",
    "Turn this picture into a claymation scene with warm studio lighting.",
  ],
  video: [
    "A tabby and white cat walks through grass toward the camera, realistic.",
    "A translucent pink moon jellyfish pulses gently through deep green water.",
  ],
  audio: [
    "Intimate indie folk ballad with fingerpicked acoustic guitar, warm male vocals, gentle waltz feel.",
    "Upbeat synth-pop with pulsing bass, bright female vocals, catchy hook.",
  ],
  upscale: ["Upscale this picture with extra detail."],
};

const adapter = new LocaldiffAdapter(createTransport("/"));
const state = {
  models: [],
  supportedModes: new Set(),
  modelKey: null,
  mode: "image",
  lastImageMode: "image",
  prompt: "",
  negativePrompt: "",
  lyrics: "",
  width: null,
  height: null,
  edge: 512,
  ratio: "1:1",
  steps: null,
  seed: 0,
  randomSeed: true,
  cfg: null,
  lora: "",
  loraScale: null,
  frames: null,
  durationS: null,
  upscaleFactor: null,
  creativity: null,
  bpm: null,
  keyscale: "",
  timesignature: "",
  language: "",
  variations: 1,
  compareView: "single",
  favorites: readFavorites(),
  refs: [],
  records: [],
  promptHistory: readStorage(STORAGE.prompts, []),
  libraryFilter: "All",
  currentRecord: null,
  processing: false,
  abort: null,
  jobId: null,
  prepareAbort: null,
  prepareModelKey: null,
  loadingParts: new Map(),
  modelsLoaded: false,
  jobsRefreshPromise: null,
  jobsFingerprint: null,
  watchAbort: null,
  watchingJobId: null,
  pollTimer: null,
};

function loadSettings() {
  const saved = readStorage(STORAGE.settings, null);
  if (!saved || typeof saved !== "object") return;
  if (typeof saved.prompt === "string") state.prompt = saved.prompt;
  if (typeof saved.negativePrompt === "string") state.negativePrompt = saved.negativePrompt;
  if (typeof saved.lyrics === "string") state.lyrics = saved.lyrics;
  if (typeof saved.mode === "string") state.mode = saved.mode;
  if (typeof saved.modelKey === "string") state.modelKey = saved.modelKey;
  if (typeof saved.bpm === "number") state.bpm = saved.bpm;
  if (typeof saved.keyscale === "string") state.keyscale = saved.keyscale;
  if (typeof saved.timesignature === "string") state.timesignature = saved.timesignature;
  if (typeof saved.language === "string") state.language = saved.language;
}

function saveSettings() {
  writeStorage(STORAGE.settings, {
    prompt: state.prompt,
    negativePrompt: state.negativePrompt,
    lyrics: state.lyrics,
    mode: state.mode,
    modelKey: state.modelKey,
    bpm: state.bpm,
    keyscale: state.keyscale,
    timesignature: state.timesignature,
    language: state.language,
  });
}

function savePromptHistory() {
  writeStorage(STORAGE.prompts, state.promptHistory.slice(0, 20));
}

function currentModel() {
  return state.models.find((model) => model.key === state.modelKey) || null;
}

function paramSpec(model, name) {
  return model?.params?.find((param) => param.name === name) || null;
}

function modelSupports(model, mode) {
  return !!model && model.modes.some((value) => modeName(value) === mode);
}

function modelIsDefaultFor(model, mode) {
  return !!model && (model.defaultModes || []).some((value) => modeName(value) === mode);
}

function defaultModelForMode(mode) {
  return state.models.find((candidate) => modelIsDefaultFor(candidate, mode)) ||
    state.models.find((candidate) => modelSupports(candidate, mode)) ||
    null;
}

function referenceLimit(model) {
  const limit = Number(model?.maxInputImages);
  return Number.isInteger(limit) && limit > 0 ? limit : null;
}

function referenceLimitMessage(model, max, count = null) {
  const noun = max === 1 ? "image" : "images";
  const suffix = count == null ? "" : `, got ${count}`;
  return `${model?.label || "This model"} accepts at most ${max} reference ${noun} for edit${suffix}.`;
}

function referenceLimitViolation(model) {
  if (state.mode !== "edit") return "";
  const limit = referenceLimit(model);
  if (limit === null || state.refs.length <= limit) return "";
  return referenceLimitMessage(model, limit, state.refs.length);
}

function mediaGroup(mode) {
  if (mode === "video") return "video";
  if (mode === "audio") return "audio";
  return "image";
}

function tasksForGroup(group) {
  const order = group === "image" ? ["image", "edit", "upscale"] : [group];
  return order.filter((mode) => state.supportedModes.has(mode));
}

function updateSupportedModes() {
  const supported = new Set();
  for (const model of state.models) {
    for (const mode of model.modes) supported.add(modeName(mode));
  }
  state.supportedModes = supported;
}

function chooseSelection() {
  const order = ["image", "edit", "upscale", "video", "audio"];
  if (!state.supportedModes.has(state.mode)) {
    state.mode = order.find((mode) => state.supportedModes.has(mode)) || state.mode;
  }
  const saved = state.models.find((candidate) => candidate.key === state.modelKey);
  let model =
    (saved && modelSupports(saved, state.mode) ? saved : null) ||
    defaultModelForMode(state.mode) ||
    state.models[0] ||
    null;
  if (model && !modelSupports(model, state.mode)) {
    const fallback = model.modes.map((value) => modeName(value)).find((mode) => state.supportedModes.has(mode));
    if (fallback) state.mode = fallback;
  }
  state.modelKey = model ? model.key : null;
}

function alignDimension(value, spec) {
  const min = spec?.min ?? 256;
  const max = spec?.max ?? 2048;
  const step = spec?.step && spec.step > 0 ? spec.step : 1;
  const numeric = Number(value);
  if (!Number.isFinite(numeric)) return spec?.default ?? min;
  const aligned = Math.round(numeric / step) * step;
  return Math.max(min, Math.min(max, aligned));
}

function resetParamsForModel(model) {
  const width = paramSpec(model, "width");
  const height = paramSpec(model, "height");
  const steps = paramSpec(model, "steps");
  const seed = paramSpec(model, "seed");
  const cfg = paramSpec(model, "cfg");
  const loraScale = paramSpec(model, "lora_scale");
  const frames = paramSpec(model, "frames");
  const duration = paramSpec(model, "duration_s");
  const factor = paramSpec(model, "upscale_factor");
  const creativity = paramSpec(model, "creativity");
  state.width = width ? alignDimension(width.default, width) : null;
  state.height = height ? alignDimension(height.default, height) : null;
  state.edge = state.width || 512;
  state.ratio = detectRatio(state.width, state.height);
  state.steps = null;
  state.seed = seed ? Math.round(seed.default) : 0;
  state.randomSeed = true;
  state.cfg = cfg ? cfg.default : null;
  state.loraScale = loraScale ? loraScale.default : null;
  state.frames = frames ? Math.round(frames.default) : null;
  state.durationS = duration ? duration.default : null;
  state.upscaleFactor = factor ? factor.default : null;
  state.creativity = creativity ? creativity.default : null;
  state.lora = "";
  state.bpm = null;
  state.keyscale = "";
  state.timesignature = "";
  state.language = "";
  state.variations = 1;
  // Keep unused params absent rather than carrying values between models.
  if (!steps) state.steps = null;
}

function detectRatio(width, height) {
  if (!width || !height) return "1:1";
  const found = RATIOS.find(
    ([, w, h]) => Math.abs(width / height - w / h) < 0.03,
  );
  return found ? found[0] : "";
}

function capabilities() {
  const model = currentModel();
  return {
    image: state.mode === "image" || state.mode === "edit",
    edit: state.mode === "edit",
    edits: state.mode === "edit",
    upscale: state.mode === "upscale",
    video: state.mode === "video",
    audio: state.mode === "audio",
    pictures: state.mode === "edit" || state.mode === "upscale",
    negative: !!paramSpec(model, "cfg"),
    offloads: false,
  };
}

function applyVisibility() {
  const caps = capabilities();
  for (const element of document.querySelectorAll("[data-if]")) {
    element.hidden = !caps[element.dataset.if];
  }
  for (const element of document.querySelectorAll("[data-unless]")) {
    element.hidden = element.dataset.unless
      .split(" ")
      .some((name) => caps[name]);
  }
}

function logoForModel(model) {
  const key = model?.key || "";
  if (key.includes("qwen")) return "./assets/qwen.svg";
  if (key.includes("wan")) return "./assets/wan-2.1.svg";
  if (key.includes("ace")) return "./assets/ace-step.svg";
  if (key.includes("kandinsky")) return "./assets/kandinsky-lab.svg";
  if (key.includes("bonsai")) return "./assets/prism.svg";
  if (key.includes("flux")) return "./assets/bfl.svg";
  if (key.includes("dreamlite")) return "./assets/dreamlite-mobile.svg";
  return "./assets/localdiff.svg";
}

function showToast(message) {
  const toast = $("toast");
  if (!toast) return;
  const openDialog = document.querySelector("dialog[open]");
  (openDialog || document.body).append(toast);
  toast.textContent = message;
  toast.classList.add("show");
  clearTimeout(showToast.timer);
  showToast.timer = setTimeout(() => toast.classList.remove("show"), 3200);
}

let activeReferenceLimitNotice = "";

function setNotice(message) {
  const notice = $("notice");
  if (!notice) return;
  notice.textContent = message || "";
  notice.hidden = !message;
}

function updateModelChip() {
  const model = currentModel();
  const chip = $("modelChip");
  const name = $("modelName");
  const dot = $("modelDot");
  if (!chip || !name || !dot) return;
  if (!model) {
    name.textContent = state.modelsLoaded ? "No models" : "Connecting…";
    dot.dataset.state = "";
    chip.title = name.textContent;
    return;
  }
  name.textContent = model.label;
  const resident = model.resident || ["ready", "loading", "running"].includes(model.state);
  dot.dataset.state = resident ? "loaded" : "saved";
  chip.title = `${model.label} · ${model.state.replace(/_/g, " ")}`;
}

function updateSizeSummary() {
  const label = $("sizeLabel");
  if (!label) return;
  if (state.mode === "video") {
    const size = state.width && state.height ? `${state.width} × ${state.height} · ` : "";
    label.textContent = state.frames ? `${size}${state.frames} frames` : "Video";
  } else if (state.mode === "audio") {
    label.textContent = state.durationS ? formatTime(state.durationS) : "Audio";
  } else if (state.mode === "upscale") {
    label.textContent = state.upscaleFactor ? `${state.upscaleFactor}×` : "Upscale";
  } else if (state.width && state.height) {
    const variations = state.variations > 1 ? ` · ${state.variations} variations` : "";
    label.textContent = `${state.width} × ${state.height}${variations}`;
  } else {
    label.textContent = "Settings";
  }
}

function updateTaskButton() {
  const task = $("task");
  if (!task) return;
  task.replaceChildren(
    iconNode(MODE_ICONS[state.mode] || "image"),
    Object.assign(document.createElement("span"), { textContent: MODE_LABELS[state.mode] || "Generate" }),
    iconNode("chevron"),
  );
  task.setAttribute("aria-label", `Choose a task: ${MODE_LABELS[state.mode] || state.mode}`);
}

function positionTaskMenu(force = false) {
  const menu = $("task-menu");
  const task = $("task");
  if (!menu || !task) return;
  const open = menu.matches(":popover-open");
  if (!open && !force) return;
  let display;
  let visibility;
  if (!open) {
    display = menu.style.display;
    visibility = menu.style.visibility;
    menu.style.display = "block";
    menu.style.visibility = "hidden";
  }
  const margin = 8;
  const gap = 6;
  const anchor = task.getBoundingClientRect();
  const bounds = menu.getBoundingClientRect();
  const maxLeft = Math.max(margin, window.innerWidth - bounds.width - margin);
  const left = Math.min(Math.max(anchor.left, margin), maxLeft);
  const below = anchor.bottom + gap;
  const above = anchor.top - gap - bounds.height;
  const fitsBelow = below + bounds.height <= window.innerHeight - margin;
  const fitsAbove = above >= margin;
  const rawTop = fitsBelow || !fitsAbove ? below : above;
  const maxTop = Math.max(margin, window.innerHeight - bounds.height - margin);
  const top = Math.min(Math.max(rawTop, margin), maxTop);
  menu.style.left = `${Math.round(left)}px`;
  menu.style.top = `${Math.round(top)}px`;
  if (!open) {
    menu.style.display = display;
    menu.style.visibility = visibility;
  }
}

function renderTaskMenu() {
  const menu = $("task-menu");
  const list = menu?.querySelector(".task-list");
  if (!list) return;
  list.replaceChildren();
  const group = mediaGroup(state.mode);
  const tasks = tasksForGroup(group);
  for (const mode of tasks) {
    const wrapper = document.createElement("div");
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.mode = mode;
    button.setAttribute("aria-pressed", String(mode === state.mode));
    button.append(
      iconNode(MODE_ICONS[mode] || "image"),
      Object.assign(document.createElement("span"), { textContent: MODE_LABELS[mode] }),
    );
    button.addEventListener("click", () => {
      menu.hidePopover?.();
      setMode(mode);
    });
    wrapper.append(button);
    list.append(wrapper);
  }
}

function renderNav() {
  const buttons = document.querySelectorAll("#modes button");
  for (const button of buttons) {
    const group = button.dataset.mode;
    const supported = tasksForGroup(group).length > 0;
    button.hidden = !supported;
    button.setAttribute("aria-pressed", String(mediaGroup(state.mode) === group));
    button.onclick = () => {
      const tasks = tasksForGroup(group);
      if (!tasks.length) return;
      if (group === "image") {
        const preferred = tasks.includes(state.lastImageMode) ? state.lastImageMode : tasks[0];
        setMode(preferred);
      } else {
        setMode(tasks[0]);
      }
    };
  }
}

function updateRefs() {
  const refsEl = $("refs");
  const attach = $("attach");
  const caps = capabilities();
  if (refsEl) {
    refsEl.replaceChildren();
    for (const [index, ref] of state.refs.entries()) {
      const figure = document.createElement("figure");
      figure.className = "ref";
      const image = document.createElement("img");
      image.src = ref.url;
      image.alt = `Reference ${index + 1}`;
      const caption = document.createElement("figcaption");
      caption.textContent = String(index + 1);
      const remove = document.createElement("button");
      remove.type = "button";
      remove.className = "square";
      remove.title = `Remove picture ${index + 1}`;
      remove.setAttribute("aria-label", `Remove picture ${index + 1}`);
      remove.innerHTML = icon("x");
      remove.addEventListener("click", () => removeReference(index));
      figure.append(image, caption, remove);
      refsEl.append(figure);
    }
    refsEl.hidden = state.refs.length === 0;
  }
  if (attach) {
    attach.hidden = !caps.pictures || (state.mode === "upscale" && state.refs.length > 0);
  }
}

function updateUpscaleLine() {
  const line = $("upscaleLine");
  if (!line) return;
  if (state.mode !== "upscale") {
    line.hidden = true;
    return;
  }
  line.hidden = false;
  const ref = state.refs[0];
  const factor = state.upscaleFactor || 2;
  if (!ref) {
    line.textContent = "Add a picture to upscale: drop it here, paste it, or pick one.";
    line.classList.remove("slow");
    return;
  }
  const width = ref.width * factor;
  const height = ref.height * factor;
  const slow = width * height > 4_000_000;
  line.textContent = `${ref.width} × ${ref.height} becomes ${width} × ${height}.` +
    (slow ? " Over 4 megapixels, so slow: each tile is a pass of the denoiser." : "");
  line.classList.toggle("slow", slow);
}

function updateComposer() {
  applyVisibility();
  updateModelChip();
  updateTaskButton();
  updateSizeSummary();
  updateRefs();
  updateUpscaleLine();
  const model = currentModel();
  const limitMessage = referenceLimitViolation(model);
  if (limitMessage) {
    activeReferenceLimitNotice = limitMessage;
    setNotice(limitMessage);
  } else if (activeReferenceLimitNotice) {
    if ($("notice")?.textContent === activeReferenceLimitNotice) setNotice("");
    activeReferenceLimitNotice = "";
  }
  const generate = $("generate");
  if (generate) {
    const missingRef = state.mode === "edit"
      ? state.refs.length === 0
      : state.mode === "upscale"
        ? state.refs.length !== 1
        : false;
    generate.disabled = state.processing || !model || missingRef || !!limitMessage;
    generate.title = state.processing
      ? "Generating…"
      : missingRef
        ? "Add a picture first"
        : limitMessage
          ? limitMessage
          : `Generate ${MODE_LABELS[state.mode]?.toLowerCase() || ""}`;
  }
  const task = $("task");
  if (task) task.disabled = state.processing || state.models.length === 0;
  const options = $("options");
  if (options) options.disabled = state.processing || !model;
  const chip = $("modelChip");
  if (chip) chip.disabled = state.processing;
}

function renderChoiceButtons(container, items, selected, onPick, render = (value) => String(value)) {
  if (!container) return;
  container.replaceChildren();
  for (const item of items) {
    const value = typeof item === "object" ? item.value : item;
    const button = document.createElement("button");
    button.type = "button";
    button.dataset.value = String(value);
    button.setAttribute("aria-pressed", String(value === selected));
    if (typeof item === "object" && item.html) {
      button.innerHTML = item.html;
    } else if (typeof item === "object" && item.label) {
      button.textContent = item.label;
    } else {
      button.textContent = render(value);
    }
    if (typeof item === "object" && item.title) button.title = item.title;
    button.addEventListener("click", () => onPick(value));
    container.append(button);
  }
}

function alignCanvasSize(ratio, edge, widthSpec, heightSpec) {
  const [, rw, rh] = ratio;
  let width;
  let height;
  if (rw >= rh) {
    width = edge;
    height = (edge * rh) / rw;
  } else {
    height = edge;
    width = (edge * rw) / rh;
  }
  return {
    width: alignDimension(width, widthSpec),
    height: alignDimension(height, heightSpec),
  };
}

function setRatio(ratioName) {
  const model = currentModel();
  const ratio = RATIOS.find(([name]) => name === ratioName);
  const widthSpec = paramSpec(model, "width");
  const heightSpec = paramSpec(model, "height");
  if (!ratio || !widthSpec || !heightSpec) return;
  const size = alignCanvasSize(ratio, state.edge || 512, widthSpec, heightSpec);
  state.width = size.width;
  state.height = size.height;
  state.ratio = ratioName;
  renderControls();
  updateComposer();
}

function setEdge(edge) {
  const model = currentModel();
  const widthSpec = paramSpec(model, "width");
  const heightSpec = paramSpec(model, "height");
  if (!widthSpec || !heightSpec) return;
  state.edge = edge;
  const ratio = RATIOS.find(([name]) => name === state.ratio);
  if (ratio) {
    const size = alignCanvasSize(ratio, edge, widthSpec, heightSpec);
    state.width = size.width;
    state.height = size.height;
  }
  renderControls();
  updateComposer();
}

function renderControls() {
  const model = currentModel();
  const caps = capabilities();
  const steps = paramSpec(model, "steps");
  const seed = paramSpec(model, "seed");
  const widthSpec = paramSpec(model, "width");
  const heightSpec = paramSpec(model, "height");
  const cfg = paramSpec(model, "cfg");
  const loraScale = paramSpec(model, "lora_scale");
  const frames = paramSpec(model, "frames");
  const duration = paramSpec(model, "duration_s");
  const factor = paramSpec(model, "upscale_factor");
  const creativity = paramSpec(model, "creativity");

  const countsEl = $("counts");
  if (countsEl) {
    const variations = Math.max(1, Math.min(4, Number(state.variations) || 1));
    state.variations = variations;
    countsEl.replaceChildren();
    for (const count of [1, 2, 3, 4]) {
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.count = String(count);
      button.textContent = String(count);
      button.setAttribute("aria-pressed", String(count === variations));
      button.addEventListener("click", () => {
        state.variations = count;
        renderControls();
        saveSettings();
        updateComposer();
      });
      countsEl.append(button);
    }
  }

  const bpmInput = $("bpm");
  if (bpmInput) {
    bpmInput.min = "30";
    bpmInput.max = "300";
    bpmInput.step = "1";
    bpmInput.placeholder = "Auto";
    bpmInput.value = state.bpm == null ? "" : String(state.bpm);
  }
  const keyscaleSelect = $("keyscale");
  if (keyscaleSelect) {
    if (!keyscaleSelect.options.length) {
      keyscaleSelect.append(new Option("Auto", ""));
      for (const value of ACE_KEYSCALES) keyscaleSelect.append(new Option(value, value));
    }
    keyscaleSelect.value = ACE_KEYSCALES.includes(state.keyscale) ? state.keyscale : "";
  }
  const timesignatureSelect = $("timesignature");
  if (timesignatureSelect) {
    if (!timesignatureSelect.options.length) {
      timesignatureSelect.append(new Option("Auto", ""));
      for (const value of ACE_TIME_SIGNATURES) {
        timesignatureSelect.append(new Option(value, value));
      }
    }
    timesignatureSelect.value = ACE_TIME_SIGNATURES.includes(state.timesignature)
      ? state.timesignature
      : "";
  }
  const languageSelect = $("language");
  if (languageSelect) {
    if (!languageSelect.options.length) {
      for (const [code, label] of Object.entries(ACE_LANGUAGES)) {
        languageSelect.append(new Option(label, code));
      }
    }
    languageSelect.value = ACE_LANGUAGES[state.language] ? state.language : "en";
  }
  const hasSize = Boolean(widthSpec && heightSpec);
  const videoSizeField = $("videoSize")?.closest(".field");
  if (videoSizeField) videoSizeField.hidden = !hasSize;
  for (const id of ["ratios", "edges"]) {
    const field = $(id)?.closest(".field");
    if (field) field.hidden = !hasSize;
  }
  const framesField = $("frames")?.closest(".field");
  if (framesField) framesField.hidden = !frames;
  const durationField = $("duration")?.closest(".field");
  if (durationField) durationField.hidden = !duration;
  const cache = $("cache");
  if (cache) {
    const label = cache.closest("label");
    if (label) label.hidden = true;
  }

  for (const id of ["variantField", "textField", "vaeField"]) {
    const element = $(id);
    if (element) element.hidden = true;
  }
  const visionNote = $("visionNote");
  if (visionNote) visionNote.hidden = true;

  const loraField = $("loraField");
  const loras = $("loras");
  const strength = $("strength");
  if (loraField) loraField.hidden = !loraScale;
  if (loras) loras.hidden = true;
  if (strength) strength.hidden = !loraScale;
  if (loraScale) {
    const input = $("loraScale");
    input.min = loraScale.min;
    input.max = loraScale.max;
    input.step = loraScale.step ?? 0.05;
    input.value = state.loraScale ?? loraScale.default;
    $("loraScaleOut").textContent = Number(input.value).toFixed(2);
  }

  const stepsInput = $("steps");
  if (stepsInput) {
    if (steps) {
      stepsInput.min = steps.min;
      stepsInput.max = steps.max;
      stepsInput.step = steps.step ?? 1;
      stepsInput.placeholder = String(steps.default);
      stepsInput.disabled = false;
      stepsInput.hidden = false;
      stepsInput.value = state.steps == null ? "" : String(state.steps);
    } else {
      stepsInput.disabled = true;
      stepsInput.hidden = true;
    }
  }
  const seedInput = $("seed");
  if (seedInput) {
    seedInput.min = seed?.min ?? 0;
    seedInput.max = seed?.max ?? 4_294_967_295;
    seedInput.step = seed?.step ?? 1;
    seedInput.value = state.randomSeed ? "" : String(state.seed ?? 0);
    seedInput.disabled = state.randomSeed;
  }
  const randomSeed = $("randomSeed");
  if (randomSeed) randomSeed.checked = state.randomSeed;

  const negative = $("negative");
  if (negative) negative.value = state.negativePrompt || "";
  const cfgInput = $("cfg");
  if (cfgInput) {
    if (cfg) {
      cfgInput.min = cfg.min;
      cfgInput.max = cfg.max;
      cfgInput.step = cfg.step ?? 0.5;
      cfgInput.placeholder = String(cfg.default);
      cfgInput.value = state.cfg == null ? "" : String(state.cfg);
      cfgInput.hidden = false;
    } else {
      cfgInput.hidden = true;
    }
  }

  if (widthSpec && heightSpec) {
    const widthInput = $("width");
    const heightInput = $("height");
    widthInput.min = widthSpec.min;
    widthInput.max = widthSpec.max;
    widthInput.step = widthSpec.step ?? 1;
    heightInput.min = heightSpec.min;
    heightInput.max = heightSpec.max;
    heightInput.step = heightSpec.step ?? 1;
    widthInput.value = state.width ?? widthSpec.default;
    heightInput.value = state.height ?? heightSpec.default;
    const ratiosEl = $("ratios");
    ratiosEl.replaceChildren();
    for (const [name, rw, rh] of RATIOS) {
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.ratio = name;
      button.setAttribute("aria-pressed", String(state.ratio === name));
      const mark = document.createElement("i");
      Object.assign(mark.style, {
        width: `${22 * Math.min(1, rw / rh)}px`,
        height: `${22 * Math.min(1, rh / rw)}px`,
      });
      const label = document.createElement("span");
      label.textContent = name;
      button.append(mark, label);
      button.addEventListener("click", () => setRatio(name));
      ratiosEl.append(button);
    }
    const edgesEl = $("edges");
    edgesEl.replaceChildren();
    for (const edge of EDGES) {
      if (edge < widthSpec.min || edge > widthSpec.max) continue;
      if (edge < heightSpec.min || edge > heightSpec.max) continue;
      const button = document.createElement("button");
      button.type = "button";
      button.dataset.edge = String(edge);
      button.setAttribute("aria-pressed", String(state.edge === edge));
      const ratio = RATIOS.find(([name]) => name === state.ratio);
      const size = ratio ? alignCanvasSize(ratio, edge, widthSpec, heightSpec) : { width: edge, height: edge };
      button.textContent = `${size.width} × ${size.height}`;
      button.addEventListener("click", () => setEdge(edge));
      edgesEl.append(button);
    }
  }

  if (factor) {
    const factorValues = [1, 2, 4].filter((value) => value >= factor.min && value <= factor.max);
    if (!factorValues.includes(Math.round(state.upscaleFactor))) {
      state.upscaleFactor = factor.default;
    }
    renderChoiceButtons(
      $("factor"),
      factorValues,
      Math.round(state.upscaleFactor),
      (value) => {
        state.upscaleFactor = value;
        renderControls();
        updateComposer();
      },
      (value) => `${value}×`,
    );
    const creativityInput = $("creativity");
    if (creativity) {
      const creativitySpec = creativity;
      creativityInput.min = creativitySpec.min;
      creativityInput.max = creativitySpec.max;
      creativityInput.step = creativitySpec.step ?? 1;
      creativityInput.value = state.creativity ?? creativitySpec.default;
      $("creativityOut").textContent = String(creativityInput.value);
    }
  }
  const scaleEl = $("scale");
  if (scaleEl) {
    scaleEl.replaceChildren();
    if (factor) {
      const values = [1, 2, 4].filter((value) => value >= factor.min && value <= factor.max);
      renderChoiceButtons(scaleEl, values, Math.round(state.upscaleFactor), (value) => {
        state.upscaleFactor = value;
        renderControls();
        updateComposer();
      }, (value) => `${value}×`);
    }
  }

  const videoSizeEl = $("videoSize");
  if (videoSizeEl) {
    videoSizeEl.replaceChildren();
    if (widthSpec && heightSpec) {
      const presets = [
        ["416x256", 416, 256, "416 × 256", "Small and wide: the quickest, to try ideas."],
        ["256x416", 256, 416, "256 × 416", "Small and tall."],
        ["832x480", 832, 480, "832 × 480", "Wide at 480p, the size Wan 2.1 was trained for. Several times slower."],
        ["480x832", 480, 832, "480 × 832", "Tall at 480p."],
      ];
      let options = presets
        .filter(([, w, h]) => w >= widthSpec.min && w <= widthSpec.max && h >= heightSpec.min && h <= heightSpec.max)
        .map(([value, w, h, label, title]) => ({ value, w, h, label, title }));
      const current = `${state.width || widthSpec.default}x${state.height || heightSpec.default}`;
      if (options.length && !options.some((option) => option.value === current)) {
        options = [{
          value: current,
          w: state.width || widthSpec.default,
          h: state.height || heightSpec.default,
          label: `${state.width || widthSpec.default} × ${state.height || heightSpec.default}`,
        }, ...options];
      }
      renderChoiceButtons(videoSizeEl, options, current, (value) => {
        const [w, h] = String(value).split("x").map(Number);
        if (!Number.isFinite(w) || !Number.isFinite(h)) return;
        state.width = w;
        state.height = h;
        state.ratio = detectRatio(w, h);
        renderControls();
        updateComposer();
      });
      const selected = options.find((option) => option.value === current);
      const videoSizeNote = $("videoSizeNote");
      if (videoSizeNote) videoSizeNote.textContent = selected?.title || "";
    }
  }

  if (frames) {
    const values = [];
    const step = frames.step && frames.step > 0 ? frames.step : Math.max(1, Math.round((frames.max - frames.min) / 4));
    for (let value = frames.min; value <= frames.max + 0.001; value += step) {
      values.push(Math.round(value));
    }
    if (!values.includes(Math.round(frames.default))) values.push(Math.round(frames.default));
    if (!values.includes(Math.round(state.frames))) state.frames = Math.round(frames.default);
    const unique = [...new Set(values)].sort((a, b) => a - b);
    renderChoiceButtons($("frames"), unique, Math.round(state.frames), (value) => {
      state.frames = value;
      renderControls();
      updateComposer();
    }, (value) => `${value}`);
    const note = $("framesNote");
    if (note) note.textContent = `${state.frames} frames · ${formatTime(state.frames / 16)}`;
  }

  if (duration) {
    const values = AUDIO_DURATIONS.filter((value) => value >= duration.min && value <= duration.max);
    if (!values.includes(Math.round(duration.default))) values.push(Math.round(duration.default));
    if (!values.includes(Math.round(state.durationS))) state.durationS = duration.default;
    const unique = [...new Set(values)].sort((a, b) => a - b);
    renderChoiceButtons($("duration"), unique, Math.round(state.durationS), (value) => {
      state.durationS = value;
      renderControls();
      updateComposer();
    }, (value) => formatTime(value));
    const note = $("durationNote");
    if (note) note.textContent = durationNote(state.durationS);
  }

  const adapterNote = $("adapter");
  if (adapterNote) {
    adapterNote.textContent = loraScale
      ? "LoRA and sampling defaults come from the server model config."
      : "Sampling defaults come from the server model config.";
  }
  const factorNote = $("factorNote");
  if (factorNote) factorNote.textContent = "1× sharpens, 2× and 4× enlarge the picture.";

  // Keep mode-specific visibility up to date after rebuilding controls.
  applyVisibility();
}

function durationNote(seconds) {
  if (!seconds) return "";
  if (seconds >= 120) return "2 minutes or longer is room for several sections.";
  if (seconds >= 60) return "About a verse and a chorus.";
  return "The quickest, to try ideas.";
}

function modelStateLabel(stateName) {
  return {
    not_loaded: "Not loaded",
    loading: "Loading",
    ready: "Ready",
    running: "Running",
    failed: "Failed",
    unavailable: "Unavailable",
  }[stateName] || stateName || "Unknown";
}

function renderModelDialog() {
  const dialog = $("modelDialog");
  if (!dialog) return;
  const modelsList = $("models");
  if (!modelsList) return;
  modelsList.replaceChildren();
  const visibleModels = state.models.filter((model) => modelSupports(model, state.mode));
  if (!state.modelsLoaded && state.models.length === 0) {
    const row = document.createElement("p");
    row.className = "hint";
    row.textContent = "Connecting to the server…";
    modelsList.append(row);
  } else if (visibleModels.length === 0) {
    const row = document.createElement("p");
    row.className = "hint";
    row.textContent = "No server models support this mode.";
    modelsList.append(row);
  }
  for (const model of visibleModels) {
    const row = document.createElement("button");
    row.type = "button";
    row.className = "model-row";
    row.setAttribute("role", "radio");
    row.setAttribute("aria-checked", String(model.key === state.modelKey));
    const logo = document.createElement("span");
    logo.className = "logo";
    const image = document.createElement("img");
    image.src = logoForModel(model);
    image.alt = "";
    logo.append(image);
    const text = document.createElement("span");
    text.className = "text";
    const label = document.createElement("b");
    label.textContent = model.label;
    const note = document.createElement("small");
    note.textContent = model.note || "";
    text.append(label, note);
    const meta = document.createElement("span");
    meta.className = "row-meta";
    const dot = document.createElement("span");
    dot.className = "dot";
    dot.dataset.state = model.resident ? "loaded" : "saved";
    const stateText = document.createElement("span");
    stateText.className = "state";
    stateText.textContent = modelStateLabel(model.state);
    meta.append(dot, stateText);
    row.append(logo, text, meta);
    row.addEventListener("click", () => {
      state.modelKey = model.key;
      if (!modelSupports(model, state.mode)) {
        const nextMode = model.modes.map((value) => modeName(value)).find((mode) => state.supportedModes.has(mode));
        if (nextMode) state.mode = nextMode;
      }
      normalizeReferencesForMode();
      resetParamsForModel(model);
      saveSettings();
      renderControls();
      updateComposer();
      renderTaskMenu();
      renderNav();
      renderModelDialog();
    });
    modelsList.append(row);
  }

  const model = currentModel();
  const loadMark = $("loadMark");
  const loadTitle = $("loadTitle");
  const loadNext = $("loadNext");
  const paneName = $("paneName");
  const paneNote = $("paneNote");
  const paneAct = $("paneAct");
  const paneNotice = $("paneNotice");
  if (!model) {
    if (loadTitle) loadTitle.textContent = "No model";
    if (loadNext) loadNext.textContent = "";
    if (paneName) paneName.textContent = "No model selected";
    if (paneNote) paneNote.textContent = "";
    if (paneAct) paneAct.replaceChildren();
    if (paneNotice) paneNotice.hidden = true;
    return;
  }
  if (loadMark) {
    loadMark.innerHTML = `<span class="logo"><img src="${logoForModel(model)}" alt=""></span>`;
  }
  if (loadTitle) loadTitle.textContent = model.label;
  if (loadNext) loadNext.textContent = model.note || "";
  if (paneName) paneName.textContent = model.label;
  if (paneNote) paneNote.textContent = model.note || "";
  if (paneNotice) paneNotice.hidden = true;
  const total = Number(model.estimatedBytes || 0n);
  if ($("sizeTotal")) $("sizeTotal").textContent = formatBytes(total);
  if ($("sizeStatus")) $("sizeStatus").textContent = modelStateLabel(model.state);
  if ($("sizeBar")) {
    const segment = document.createElement("div");
    segment.className = "segment";
    segment.style.setProperty("--part", "var(--part-denoiser)");
    const fill = document.createElement("i");
    fill.style.width = "100%";
    segment.append(fill);
    $("sizeBar").replaceChildren(segment);
  }
  const legend = $("legend");
  if (legend) legend.replaceChildren();
  if (paneAct) {
    paneAct.replaceChildren();
    const use = document.createElement("button");
    use.type = "button";
    use.className = model.resident ? "primary" : "chip";
    use.textContent = "Use";
    use.addEventListener("click", () => {
      dialog.close();
      updateComposer();
    });
    paneAct.append(use);
    if (model.resident) {
      const unload = document.createElement("button");
      unload.type = "button";
      unload.className = "chip";
      unload.textContent = "Unload";
      unload.addEventListener("click", async () => {
        unload.disabled = true;
        try {
          await adapter.unload(model.key);
          await refreshModels();
          renderModelDialog();
        } catch (error) {
          unload.disabled = false;
          showToast(errorMessage(error));
        }
      });
      paneAct.append(unload);
    } else {
      const prepare = document.createElement("button");
      prepare.type = "button";
      prepare.className = "primary";
      prepare.textContent = "Prepare";
      prepare.addEventListener("click", () => loadModelForDialog(model.key));
      paneAct.append(prepare);
    }
  }
  renderDialogGroups(model);
}

function renderDialogGroups(model) {
  // The model picker is server-driven: only loRA strength is editable here when exposed.
  const loraScale = paramSpec(model, "lora_scale");
  const loraField = $("loraField");
  if (loraField) loraField.hidden = !loraScale;
  if (loraScale) {
    const input = $("loraScale");
    input.min = loraScale.min;
    input.max = loraScale.max;
    input.step = loraScale.step ?? 0.05;
    input.value = state.loraScale ?? loraScale.default;
    $("loraScaleOut").textContent = Number(input.value).toFixed(2);
  }
}

function renderLoadBar(parts, fallbackFraction) {
  const bar = $("sizeBar");
  if (!bar) return;
  bar.replaceChildren();
  const entries = [...parts.values()];
  if (!entries.length) {
    const segment = document.createElement("div");
    segment.className = "segment";
    segment.style.setProperty("--part", "var(--part-denoiser)");
    const fill = document.createElement("i");
    fill.style.width = `${Math.round(Math.max(0, Math.min(1, fallbackFraction || 0)) * 100)}%`;
    segment.append(fill);
    bar.append(segment);
    return;
  }
  for (const part of entries) {
    const fraction = Math.max(0, Math.min(1, Number(part.fraction) || 0));
    const segment = document.createElement("div");
    segment.className = "segment";
    segment.style.setProperty("--part", PART_COLORS[part.stage] || "var(--part-denoiser)");
    segment.title = `${part.stage}: ${Math.round(fraction * 100)}%${part.detail ? ` · ${part.detail}` : ""}`;
    const fill = document.createElement("i");
    fill.style.width = `${fraction * 100}%`;
    segment.append(fill);
    bar.append(segment);
  }
}

async function loadModelForDialog(modelKey) {
  const dialog = $("modelDialog");
  const model = state.models.find((candidate) => candidate.key === modelKey) || currentModel();
  if (!model) return;
  const controller = new AbortController();
  state.prepareAbort = controller;
  state.prepareModelKey = modelKey;
  state.loadingParts = new Map();
  dialog.classList.add("preparing");
  if (!dialog.open) dialog.showModal();
  if ($("loadMark")) {
    $("loadMark").innerHTML = `<span class="logo"><img src="${logoForModel(model)}" alt=""></span>`;
  }
  if ($("loadTitle")) $("loadTitle").textContent = model.label;
  if ($("loadNext")) $("loadNext").textContent = "Loading the model on the server…";
  if ($("loadStage")) $("loadStage").textContent = "Loading the model";
  if ($("loadPercent")) $("loadPercent").textContent = "";
  if ($("loadBytes")) $("loadBytes").textContent = "";
  if ($("loadRate")) $("loadRate").textContent = "";
  const stopLoad = $("stopLoad");
  if (stopLoad) stopLoad.disabled = false;

  const update = (event) => {
    if (event.parts) {
      for (const part of event.parts) {
        state.loadingParts.set(part.stage, {
          stage: part.stage,
          fraction: Number(part.fraction) || 0,
          detail: part.detail || "",
        });
      }
    }
    const parts = [...state.loadingParts.values()];
    const last = parts[parts.length - 1];
    const fraction = last ? Math.max(0, Math.min(1, Number(last.fraction) || 0)) : 0;
    if ($("loadStage")) {
      $("loadStage").textContent = event.state === "loading"
        ? (last ? `Loading ${last.stage.replace(/_/g, " ")}` : "Loading the model")
        : "Preparing model";
    }
    if ($("loadPercent")) $("loadPercent").textContent = `${Math.floor(fraction * 100)}%`;
    if ($("loadBytes")) $("loadBytes").textContent = last?.detail || "Loading…";
    if ($("loadRate")) $("loadRate").textContent = "";
    renderLoadBar(state.loadingParts, fraction);
  };

  try {
    await withAuthRetry(() =>
      adapter.prepare(modelKey, { signal: controller.signal, onEvent: update }),
    );
    dialog.classList.remove("preparing");
    await refreshModels();
    renderModelDialog();
    showToast(`${model.label} is ready`);
  } catch (error) {
    dialog.classList.remove("preparing");
    if (controller.signal.aborted) {
      showToast("Stopped loading");
    } else {
      const message = errorMessage(error);
      showToast(message);
      if ($("paneNotice")) {
        $("paneNotice").hidden = false;
        $("paneNotice").textContent = message;
      }
    }
    if (!isUnauthenticated(error)) {
      try {
        await refreshModels();
      } catch {
        // Keep the last known model list if refresh fails.
      }
    }
    renderModelDialog();
  } finally {
    if (state.prepareAbort === controller) state.prepareAbort = null;
    if (state.prepareModelKey === modelKey) state.prepareModelKey = null;
    if (stopLoad) stopLoad.disabled = false;
  }
}

async function refreshModels() {
  state.models = await withAuthRetry(() => adapter.listModels());
  state.modelsLoaded = true;
  const previousModelKey = state.modelKey;
  updateSupportedModes();
  chooseSelection();
  if (state.modelKey !== previousModelKey) resetParamsForModel(currentModel());
  renderNav();
  renderTaskMenu();
  renderControls();
  updateComposer();
  renderModelDialog();
  renderRecents();
}

function fingerprintJobs(records) {
  return JSON.stringify(records.map((record) => ({
    jobId: record.jobId,
    modelKey: record.modelKey,
    modelLabel: record.modelLabel,
    mode: record.mode,
    prompt: record.prompt,
    negativePrompt: record.negativePrompt,
    lyrics: record.lyrics,
    width: record.width,
    height: record.height,
    steps: record.steps,
    seed: record.seed,
    cfg: record.cfg,
    lora: record.lora,
    loraScale: record.loraScale,
    durationS: record.durationS,
    frames: record.frames,
    upscaleFactor: record.upscaleFactor,
    creativity: record.creativity,
    bpm: record.bpm,
    keyscale: record.keyscale,
    timesignature: record.timesignature,
    language: record.language,
    source: record.source,
    status: record.status,
    statusName: record.statusName,
    progress: record.progress,
    error: record.error,
    artifact: record.artifact
      ? { ...record.artifact, url: record.artifact.url.split("?")[0] }
      : null,
    inputArtifacts: record.inputArtifacts.map((artifact) => ({
      ...artifact,
      url: artifact.url.split("?")[0],
    })),
    createdAt: record.createdAt,
    finishedAt: record.finishedAt,
  })));
}

async function refreshJobs({ quiet = false } = {}) {
  if (state.jobsRefreshPromise) {
    if (quiet) return state.jobsRefreshPromise.catch(() => state.records);
    try {
      await state.jobsRefreshPromise;
    } catch {
      // Ignore the in-flight failure and start a fresh request below.
    }
  }
  const promise = (async () => {
    try {
      const summaries = quiet
        ? await adapter.listJobs()
        : await withAuthRetry(() => adapter.listJobs());
      const records = summaries.map(recordFromSummary);
      const fingerprint = fingerprintJobs(records);
      const changed = fingerprint !== state.jobsFingerprint;
      state.records = records;
      state.jobsFingerprint = fingerprint;
      if (state.currentRecord) {
        const updated = records.find((record) => record.jobId === state.currentRecord.jobId);
        if (updated) state.currentRecord = updated;
      }
      if (changed) {
        renderRecents();
        renderTimeline();
        if (!$("library")?.hidden) renderLibrary();
      }
      return records;
    } catch (error) {
      if (!quiet) throw error;
      return state.records;
    }
  })();
  state.jobsRefreshPromise = promise;
  try {
    return await promise;
  } finally {
    if (state.jobsRefreshPromise === promise) state.jobsRefreshPromise = null;
  }
}

function startJobPolling() {
  if (state.pollTimer) return;
  state.pollTimer = setInterval(() => {
    if (document.visibilityState === "visible") {
      refreshJobs({ quiet: true }).catch(() => {});
    }
  }, 2000);
  document.addEventListener("visibilitychange", () => {
    if (document.visibilityState === "visible") {
      refreshJobs({ quiet: true }).catch(() => {});
    }
  });
}

function abortRemoteWatch() {
  if (state.watchAbort) {
    state.watchAbort.abort();
    state.watchAbort = null;
  }
  state.watchingJobId = null;
}

async function loadModels() {
  loadSettings();
  const savedAudio = {
    bpm: state.bpm,
    keyscale: state.keyscale,
    timesignature: state.timesignature,
    language: state.language,
  };
  removeStorage(STORAGE.history);
  try {
    state.models = await withAuthRetry(() => adapter.listModels());
    state.modelsLoaded = true;
  } catch (error) {
    state.modelsLoaded = true;
    const message = isUnauthenticated(error)
      ? "Authentication required"
      : `localdiff server unreachable: ${errorMessage(error)}`;
    setNotice(message);
    showToast(message);
  }
  updateSupportedModes();
  chooseSelection();
  resetParamsForModel(currentModel());
  state.bpm = savedAudio.bpm;
  state.keyscale = savedAudio.keyscale;
  state.timesignature = savedAudio.timesignature;
  state.language = savedAudio.language;
  renderNav();
  renderTaskMenu();
  renderControls();
  updateComposer();
  renderModelDialog();
  renderRecents();
  if ($("prompt")) $("prompt").value = state.prompt;
  if ($("lyrics")) $("lyrics").value = state.lyrics;
  if ($("negative")) $("negative").value = state.negativePrompt;

  let jobsLoaded = false;
  try {
    await refreshJobs();
    jobsLoaded = true;
  } catch (error) {
    if (!isUnauthenticated(error)) {
      const message = `Could not load job history: ${errorMessage(error)}`;
      setNotice(message);
      showToast(message);
    }
  }

  const requestedJob = new URLSearchParams(location.search).get("job");
  if (requestedJob) {
    if (!jobsLoaded) return;
    const record = state.records.find((candidate) => candidate.jobId === requestedJob);
    if (record) {
      showRecord(record);
      return;
    }
    showToast("That job was not found");
    showHome();
    return;
  }
  if (location.hash === "#library") {
    showLibrary();
    return;
  }
  const active = oldestActiveRecord();
  if (active) showRecord(active);
}

function normalizeReferencesForMode() {
  if (state.mode === "upscale") {
    if (state.refs.length > 1) {
      for (const ref of state.refs.slice(1)) URL.revokeObjectURL(ref.url);
      state.refs = state.refs.slice(0, 1);
    }
    return;
  }
  if (state.mode !== "edit" && state.refs.length) {
    for (const ref of state.refs) URL.revokeObjectURL(ref.url);
    state.refs = [];
  }
}

function setMode(mode) {
  if (!state.supportedModes.has(mode)) return;
  const previousModelKey = state.modelKey;
  state.mode = mode;
  normalizeReferencesForMode();
  if (mediaGroup(mode) === "image") state.lastImageMode = mode;
  const model = currentModel();
  if (!model || !modelSupports(model, mode)) {
    const replacement = defaultModelForMode(mode);
    if (replacement) state.modelKey = replacement.key;
  }
  if (state.modelKey !== previousModelKey) {
    resetParamsForModel(currentModel());
  }
  saveSettings();
  renderNav();
  renderTaskMenu();
  renderControls();
  updateComposer();
  renderRecents();
}

function removeReference(index) {
  const [removed] = state.refs.splice(index, 1);
  if (removed?.url) URL.revokeObjectURL(removed.url);
  updateComposer();
  renderTimeline();
}

function addReference(blob, width, height, name = "reference.png") {
  const model = currentModel();
  if (state.mode === "upscale") {
    const next = {
      blob,
      url: URL.createObjectURL(blob),
      width,
      height,
      name,
    };
    for (const ref of state.refs) URL.revokeObjectURL(ref.url);
    state.refs = [next];
  } else {
    const limit = referenceLimit(model);
    if (limit !== null && state.refs.length >= limit) {
      showToast(referenceLimitMessage(model, limit));
      return false;
    }
    state.refs.push({
      blob,
      url: URL.createObjectURL(blob),
      width,
      height,
      name,
    });
  }
  updateComposer();
  renderTimeline();
  return true;
}

async function decodeImageElement(file) {
  if (typeof createImageBitmap === "function") {
    try {
      const bitmap = await createImageBitmap(file);
      return { source: bitmap, close: () => bitmap.close?.() };
    } catch {
      // Fall through to HTMLImageElement for formats createImageBitmap rejects.
    }
  }
  const url = URL.createObjectURL(file);
  try {
    const img = await new Promise((resolve, reject) => {
      const image = new Image();
      image.onload = () => resolve(image);
      image.onerror = () => reject(new Error("Could not read that image"));
      image.src = url;
    });
    return { source: img, close: () => URL.revokeObjectURL(url) };
  } catch (error) {
    URL.revokeObjectURL(url);
    throw error;
  }
}

async function resizeImageFile(file) {
  const decoded = await decodeImageElement(file);
  try {
    const source = decoded.source;
    const sourceWidth = source.width || source.naturalWidth;
    const sourceHeight = source.height || source.naturalHeight;
    if (!sourceWidth || !sourceHeight) throw new Error("Image has no dimensions");
    const scale = Math.min(1, MAX_REFERENCE_EDGE / Math.max(sourceWidth, sourceHeight));
    const width = Math.max(1, Math.round(sourceWidth * scale));
    const height = Math.max(1, Math.round(sourceHeight * scale));
    const canvas = document.createElement("canvas");
    const context = canvas.getContext("2d");
    canvas.width = width;
    canvas.height = height;
    context.drawImage(source, 0, 0, width, height);
    let blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
    if (!blob) throw new Error("Could not encode that image");
    let currentWidth = width;
    let currentHeight = height;
    // Stay comfortably under the 16 MB server upload limit for noisy PNGs.
    while (blob.size > MAX_UPLOAD_BYTES && Math.max(currentWidth, currentHeight) > 512) {
      currentWidth = Math.max(1, Math.round(currentWidth * 0.75));
      currentHeight = Math.max(1, Math.round(currentHeight * 0.75));
      canvas.width = currentWidth;
      canvas.height = currentHeight;
      context.drawImage(source, 0, 0, currentWidth, currentHeight);
      blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/png"));
      if (!blob) throw new Error("Could not encode that image");
    }
    return { blob, width: currentWidth, height: currentHeight };
  } finally {
    decoded.close();
  }
}

async function acceptImageFile(file) {
  await acceptImageFiles([file]);
}

async function acceptImageFiles(files) {
  const images = [...files].filter((file) => file && file.type.startsWith("image/"));
  if (!images.length) {
    showToast("Choose an image file");
    return;
  }
  if (state.mode === "image" && !state.supportedModes.has("edit")) {
    showToast("Choose Edit or Upscale in the Image tab to add a picture.");
    return;
  }
  const selected = state.mode === "upscale" ? images.slice(0, 1) : images;
  for (const file of selected) {
    if (state.mode !== "upscale") {
      const model = currentModel();
      const limit = referenceLimit(model);
      if (limit !== null && state.refs.length >= limit) {
        showToast(referenceLimitMessage(model, limit));
        break;
      }
    }
    try {
      const resized = await resizeImageFile(file);
      if (!addReference(resized.blob, resized.width, resized.height, file.name)) break;
      if (state.mode === "image" && state.supportedModes.has("edit")) setMode("edit");
      setNotice("");
    } catch (error) {
      showToast(errorMessage(error));
    }
  }
}

async function loadExampleReference(path) {
  try {
    const response = await fetch(`assets/${path}`);
    if (!response.ok) throw new Error("Could not load this example.");
    const blob = await response.blob();
    const file = new File([blob], path, { type: blob.type || "image/webp" });
    await acceptImageFile(file);
    if ($("source")) $("source").close();
  } catch (error) {
    showToast(errorMessage(error));
  }
}

function showView(view) {
  for (const id of ["home", "record", "library"]) {
    const element = $(id);
    if (element) element.hidden = id !== view;
  }
}

function showHome() {
  abortRemoteWatch();
  state.currentRecord = null;
  showView("home");
  const url = new URL(location.href);
  url.searchParams.delete("job");
  url.hash = "";
  if (location.hash || location.search !== url.search) {
    history.replaceState(null, "", url.pathname + url.search);
  }
  renderRecents();
  updateComposer();
  $("prompt")?.focus({ preventScroll: true });
}

function showLibrary() {
  if (state.processing) return;
  abortRemoteWatch();
  const url = new URL(location.href);
  url.searchParams.delete("job");
  url.hash = "#library";
  if (location.hash !== "#library" || location.search) {
    history.replaceState(null, "", url.pathname + url.search + "#library");
  }
  showView("library");
  renderLibrary();
  refreshJobs({ quiet: true })
    .then(() => {
      if (!$("library")?.hidden) renderLibrary();
    })
    .catch(() => {});
}

function renderTimeline() {
  const timeline = $("timeline");
  if (!timeline) return;
  timeline.replaceChildren();
  const records = finishedDisplayRecords().slice(0, 12);
  if (!records.length) return;
  const filmstrip = document.createElement("div");
  filmstrip.className = "filmstrip";
  const strip = document.createElement("div");
  strip.className = "strip";
  for (const record of records) {
    const button = document.createElement("button");
    button.type = "button";
    button.className = "thumbnail";
    button.title = recordTitle(record);
    button.setAttribute("aria-label", recordTitle(record));
    if (record.artifact.mimeType?.startsWith("image/")) {
      const image = document.createElement("img");
      image.src = record.artifact.url;
      image.alt = "";
      button.append(image);
    } else if (record.artifact.mimeType?.startsWith("video/")) {
      const video = document.createElement("video");
      video.muted = true;
      video.playsInline = true;
      video.preload = "metadata";
      video.src = record.artifact.url;
      button.append(video);
    } else {
      button.append(node(`<span class="wave-art">${icon("audio")}</span>`));
    }
    if (record.artifact.mimeType?.startsWith("video/")) button.append(iconNode("play"));
    button.addEventListener("click", () => showRecord(record));
    strip.append(button);
  }
  const add = document.createElement("button");
  add.type = "button";
  add.className = "add-library";
  add.title = "Open Library";
  add.setAttribute("aria-label", "Open Library");
  add.innerHTML = icon("plus");
  add.addEventListener("click", showLibrary);
  strip.append(add);
  filmstrip.append(strip);
  timeline.append(filmstrip);
}

function recordTitle(record) {
  if (record.title?.trim()) return record.title.trim();
  if (record.prompt?.trim()) return record.prompt.trim();
  if (record.mode === "upscale") return `Upscaled ${record.upscaleFactor || 2}×`;
  return `${MODE_LABELS[record.mode] || "Result"}`;
}

function mediaDownloadAction(artifact) {
  const actions = document.createElement("div");
  actions.className = "actions";
  const download = document.createElement("a");
  download.href = artifact.url;
  download.download = "";
  download.title = "Download";
  download.setAttribute("aria-label", "Download");
  download.innerHTML = icon("download");
  actions.append(download);
  return actions;
}

function renderMedia(record) {
  const media = $("media");
  if (!media) return;
  media.replaceChildren();
  const artifact = record.artifact;
  const compare = $("compare");
  if (!artifact) {
    if (compare) compare.hidden = true;
    const figure = document.createElement("figure");
    figure.className = "single missing";
    figure.textContent = record.error || (record.status === JobStatus.CANCELLED ? "Cancelled" : "No output artifact");
    media.append(figure);
    return;
  }
  const inputUrl = record.inputArtifacts?.[0]?.url || "";
  const imageArtifact = (artifact.mimeType || "").startsWith("image/");
  const compareAvailable = Boolean(inputUrl && imageArtifact);
  const compareView = compareAvailable ? state.compareView || "single" : "single";
  if (compare) {
    compare.hidden = !compareAvailable;
    for (const button of compare.children) {
      button.setAttribute("aria-pressed", String(button.dataset.view === compareView));
    }
  }
  const ratio = artifact.width && artifact.height ? artifact.width / artifact.height : record.mode === "video" ? 16 / 9 : record.mode === "audio" ? 1.25 : 1;
  media.style.setProperty("--ratio", ratio);
  const mime = artifact.mimeType || "";
  if (mime.startsWith("video/")) {
    const clip = document.createElement("div");
    clip.className = "clip";
    const video = document.createElement("video");
    video.controls = true;
    video.playsInline = true;
    video.src = artifact.url;
    if (record.posterUrl) video.poster = record.posterUrl;
    clip.append(video, mediaDownloadAction(artifact));
    media.append(clip);
  } else if (mime.startsWith("audio/")) {
    const track = document.createElement("div");
    track.className = "track";
    const artwork = document.createElement("div");
    artwork.className = "wave-art";
    artwork.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true"><use href="#i-audio"/></svg>`;
    const audio = document.createElement("audio");
    audio.controls = true;
    audio.src = artifact.url;
    track.append(artwork, audio);
    media.append(track);
  } else if (compareAvailable && compareView === "split") {
    const twins = document.createElement("div");
    twins.className = "twins";
    const beforeFigure = document.createElement("figure");
    const beforeImage = document.createElement("img");
    beforeImage.src = inputUrl;
    beforeImage.alt = "Before";
    const beforeLabel = document.createElement("em");
    beforeLabel.textContent = "Before";
    beforeFigure.append(beforeImage, beforeLabel);
    const afterFigure = document.createElement("figure");
    const afterImage = document.createElement("img");
    afterImage.src = artifact.url;
    afterImage.alt = recordTitle(record);
    const afterLabel = document.createElement("em");
    afterLabel.textContent = "After";
    afterFigure.append(afterImage, afterLabel, mediaDownloadAction(artifact));
    twins.append(beforeFigure, afterFigure);
    media.append(twins);
  } else if (compareAvailable && compareView === "wipe") {
    const wipe = document.createElement("figure");
    wipe.className = "wipe";
    const afterImage = document.createElement("img");
    afterImage.src = artifact.url;
    afterImage.alt = recordTitle(record);
    const beforeImage = document.createElement("img");
    beforeImage.className = "before";
    beforeImage.src = inputUrl;
    beforeImage.alt = "Before";
    const beforeLabel = document.createElement("em");
    beforeLabel.textContent = "Before";
    const afterLabel = document.createElement("em");
    afterLabel.textContent = "After";
    const line = document.createElement("div");
    line.className = "line";
    line.innerHTML = icon("handle");
    const range = document.createElement("input");
    range.type = "range";
    range.className = "swipe";
    range.min = "0";
    range.max = "100";
    range.step = "0.1";
    range.value = "50";
    range.setAttribute("aria-label", "Reveal input");
    const sync = () => wipe.style.setProperty("--w", `${range.value}%`);
    range.addEventListener("input", sync);
    sync();
    wipe.append(afterImage, beforeImage, beforeLabel, afterLabel, line, range, mediaDownloadAction(artifact));
    media.append(wipe);
  } else {
    const figure = document.createElement("figure");
    figure.className = "single";
    const image = document.createElement("img");
    image.src = artifact.url;
    image.alt = recordTitle(record);
    image.addEventListener("click", () => openViewer(image));
    figure.append(image, mediaDownloadAction(artifact));
    media.append(figure);
  }
}

function openViewer(image) {
  const viewer = $("viewer");
  if (!viewer) return;
  const clone = image.cloneNode(true);
  clone.removeAttribute("style");
  const actions = document.createElement("div");
  actions.className = "actions";
  const close = document.createElement("button");
  close.type = "button";
  close.title = "Exit full screen";
  close.setAttribute("aria-label", "Exit full screen");
  close.innerHTML = icon("x");
  close.addEventListener("click", closeViewer);
  actions.append(close);
  viewer.replaceChildren(clone, actions);
  viewer.hidden = false;
  $("bar")?.setAttribute("inert", "");
  document.querySelector("main")?.setAttribute("inert", "");
  close.focus({ preventScroll: true });
}

function closeViewer() {
  const viewer = $("viewer");
  if (!viewer) return;
  viewer.hidden = true;
  viewer.replaceChildren();
  $("bar")?.removeAttribute("inert");
  document.querySelector("main")?.removeAttribute("inert");
}

function renderDetails(record) {
  const details = $("details");
  if (!details) return;
  details.hidden = false;
  details.replaceChildren();
  const metadata = document.createElement("div");
  metadata.className = "metadata";
  const title = document.createElement("h1");
  title.textContent = recordTitle(record);
  metadata.append(title);
  if (record.negativePrompt) {
    const h2 = document.createElement("h2");
    h2.textContent = "Negative prompt";
    const p = document.createElement("p");
    p.textContent = record.negativePrompt;
    metadata.append(h2, p);
  }
  if (record.error) {
    const h2 = document.createElement("h2");
    h2.textContent = "Error";
    const p = document.createElement("p");
    p.textContent = record.error;
    metadata.append(h2, p);
  }
  const artifact = record.artifact;
  const dl = document.createElement("dl");
  const rows = [];
  if (record.example) {
    rows.push(["Kind", "Example"], ["Mode", MODE_LABELS[record.mode] || record.mode]);
  } else {
    rows.push(
      ["Model", record.modelLabel || record.modelKey],
      ["Mode", MODE_LABELS[record.mode] || record.mode],
      ["Status", statusLabel(record.status)],
      ["Source", sourceLabel(record.source)],
    );
  }
  if (record.mode === "audio") {
    rows.push(
      ["Tempo", record.bpm ? `${record.bpm} BPM` : "Auto"],
      ["Key", record.keyscale || "Auto"],
      ["Time signature", record.timesignature || "Auto"],
      ["Language", ACE_LANGUAGES[record.language] || record.language || "Auto"],
    );
  }
  if (record.mode === "upscale") rows.push(["Upscale", `${record.upscaleFactor || 2}×`]);
  if (record.frames != null) rows.push(["Frames", record.frames]);
  rows.push(
    ["Size", artifact && artifact.width && artifact.height ? `${artifact.width} × ${artifact.height}` : ""],
    ["Duration", artifact && artifact.durationS ? `${artifact.durationS.toFixed(1)} s` : ""],
  );
  if (!record.example) {
    rows.push(
      ["Steps", record.steps ?? ""],
      ["Seed", record.seed ?? ""],
      ["Created", formatTimestamp(record.createdAt)],
    );
  }
  for (const [key, value] of rows) {
    if (value === "" || value == null) continue;
    const row = document.createElement("div");
    const dt = document.createElement("dt");
    dt.textContent = key;
    const dd = document.createElement("dd");
    dd.textContent = String(value);
    row.append(dt, dd);
    dl.append(row);
  }
  metadata.append(dl);
  const tools = document.createElement("div");
  tools.className = "record-tools";
  if (artifact?.url) {
    const download = document.createElement("a");
    download.className = "chip bordered";
    download.href = artifact.url;
    download.download = "";
    download.title = "Download";
    download.innerHTML = `${icon("download")}<span>Download</span>`;
    tools.append(download);
  }
  if (record.example) {
    const exampleAction = document.createElement("button");
    exampleAction.type = "button";
    exampleAction.className = "chip bordered";
    exampleAction.title = record.inputArtifacts.length ? "Try this example" : "Use these settings";
    exampleAction.innerHTML = `${icon("reuse")}<span>${record.inputArtifacts.length ? "Try example" : "Use settings"}</span>`;
    exampleAction.addEventListener("click", () => useExampleRecord(record).catch((error) => showToast(errorMessage(error))));
    tools.append(exampleAction);
    details.append(metadata, tools);
    return;
  }
  const reuse = document.createElement("button");
  reuse.type = "button";
  reuse.className = "chip bordered";
  reuse.title = "Reuse this prompt and settings";
  reuse.innerHTML = `${icon("reuse")}<span>Reuse</span>`;
  reuse.addEventListener("click", () => reuseRecord(record).catch((error) => showToast(errorMessage(error))));
  tools.append(reuse);
  const favorite = document.createElement("button");
  favorite.type = "button";
  favorite.className = `chip bordered${isFavorite(record) ? " liked" : ""}`;
  favorite.setAttribute("aria-label", "Favorite");
  favorite.setAttribute("aria-pressed", String(isFavorite(record)));
  favorite.title = isFavorite(record) ? "Remove from favorites" : "Favorite";
  favorite.innerHTML = `${icon("heart")}<span>Favorite</span>`;
  favorite.addEventListener("click", () => toggleFavorite(record));
  tools.append(favorite);
  if (artifact?.url && artifact.mimeType?.startsWith("image/")) {
    const copyImage = document.createElement("button");
    copyImage.type = "button";
    copyImage.className = "chip bordered";
    copyImage.title = "Copy image";
    copyImage.innerHTML = `${icon("copy")}<span>Copy image</span>`;
    copyImage.addEventListener("click", () => copyImageToClipboard(record));
    tools.append(copyImage);
  }
  const copyLink = document.createElement("button");
  copyLink.type = "button";
  copyLink.className = "chip bordered";
  copyLink.title = "Copy link";
  copyLink.innerHTML = `${icon("link")}<span>Copy link</span>`;
  copyLink.addEventListener("click", () => copyJobLink(record.jobId));
  tools.append(copyLink);
  const remove = document.createElement("button");
  remove.type = "button";
  remove.className = "chip bordered";
  remove.title = "Delete";
  remove.innerHTML = `${icon("trash")}<span>Delete</span>`;
  remove.addEventListener("click", () => deleteRecord(record.jobId));
  tools.append(remove);
  details.append(metadata, tools);
}

async function copyImageToClipboard(record) {
  if (!record.artifact?.url || !record.artifact.mimeType?.startsWith("image/")) return;
  try {
    const response = await fetch(record.artifact.url);
    if (!response.ok) throw new Error(`Could not fetch image (${response.status})`);
    const blob = await response.blob();
    if (!navigator.clipboard?.write || typeof ClipboardItem === "undefined") {
      throw new Error("Clipboard image copy is not available in this browser");
    }
    const type = blob.type || record.artifact.mimeType || "image/png";
    await navigator.clipboard.write([new ClipboardItem({ [type]: blob })]);
    showToast("Image copied");
  } catch (error) {
    showToast(`Could not copy image: ${errorMessage(error)}`);
  }
}

function jobShareUrl(jobId) {
  const url = new URL(location.href);
  url.search = "";
  url.hash = "";
  url.searchParams.set("job", jobId);
  return url.toString();
}

async function copyJobLink(jobId) {
  const url = jobShareUrl(jobId);
  try {
    if (navigator.clipboard?.writeText) {
      await navigator.clipboard.writeText(url);
    } else {
      const area = document.createElement("textarea");
      area.value = url;
      area.style.position = "fixed";
      area.style.opacity = "0";
      document.body.append(area);
      area.select();
      const copied = document.execCommand?.("copy");
      area.remove();
      if (!copied) throw new Error("Clipboard unavailable");
    }
    showToast("Link copied");
  } catch (error) {
    showToast(`Could not copy link: ${errorMessage(error)}`);
  }
}

async function restoreInputRefs(record) {
  for (const ref of state.refs) {
    if (ref?.url) URL.revokeObjectURL(ref.url);
  }
  state.refs = [];
  if (!["edit", "upscale"].includes(record.mode)) return;
  const artifacts = record.inputArtifacts || [];
  if (!artifacts.length) return;
  const restored = [];
  for (const [index, artifact] of artifacts.entries()) {
    try {
      const response = await fetch(artifact.url);
      if (!response.ok) throw new Error(`Could not load input image ${index + 1}`);
      const blob = await response.blob();
      const decoded = await decodeImageElement(blob);
      let width = 0;
      let height = 0;
      try {
        width = decoded.source.width || decoded.source.naturalWidth || 0;
        height = decoded.source.height || decoded.source.naturalHeight || 0;
      } finally {
        decoded.close();
      }
      const name = artifact.url.split("?")[0].split("/").pop() || `reference-${index + 1}.png`;
      restored.push({ blob, url: URL.createObjectURL(blob), width, height, name });
    } catch (error) {
      showToast(errorMessage(error));
    }
  }
  state.refs = restored;
}

async function reuseRecord(record) {
  const model = state.models.find((candidate) => candidate.key === record.modelKey);
  if (!model) {
    showToast("That model is not available");
    return;
  }
  state.modelKey = model.key;
  if (state.supportedModes.has(record.mode) && modelSupports(model, record.mode)) {
    state.mode = record.mode;
  } else {
    const fallback = model.modes.map((mode) => modeName(mode)).find((mode) => state.supportedModes.has(mode));
    if (fallback) state.mode = fallback;
  }
  if (mediaGroup(state.mode) === "image") state.lastImageMode = state.mode;
  resetParamsForModel(model);
  state.prompt = record.prompt || "";
  state.negativePrompt = record.negativePrompt || "";
  state.lyrics = record.lyrics || "";
  if (record.width != null) state.width = record.width;
  if (record.height != null) state.height = record.height;
  if (state.width && state.height) {
    state.edge = Math.max(state.width, state.height);
    state.ratio = detectRatio(state.width, state.height);
  }
  state.steps = record.steps != null ? record.steps : null;
  if (record.seed != null) {
    state.seed = record.seed;
    state.randomSeed = false;
  } else {
    state.randomSeed = true;
  }
  state.cfg = record.cfg != null ? record.cfg : null;
  state.lora = record.lora || "";
  state.loraScale = record.loraScale != null ? record.loraScale : null;
  state.frames = record.frames != null ? record.frames : null;
  state.durationS = record.durationS != null ? record.durationS : null;
  state.upscaleFactor = record.upscaleFactor != null ? record.upscaleFactor : null;
  state.creativity = record.creativity != null ? record.creativity : null;
  state.bpm = record.bpm != null ? record.bpm : null;
  state.keyscale = record.keyscale || "";
  state.timesignature = record.timesignature || "";
  state.language = record.language || "";
  await restoreInputRefs(record);
  if ($("prompt")) $("prompt").value = state.prompt;
  if ($("lyrics")) $("lyrics").value = state.lyrics;
  if ($("negative")) $("negative").value = state.negativePrompt;
  saveSettings();
  renderControls();
  renderNav();
  renderTaskMenu();
  updateComposer();
  showHome();
}

async function useExampleRecord(record) {
  const model = state.models.find((candidate) => modelSupports(candidate, record.mode)) || currentModel();
  if (!model || !modelSupports(model, record.mode)) {
    showToast(`No model available for ${MODE_LABELS[record.mode] || record.mode}`);
    return;
  }
  state.modelKey = model.key;
  state.mode = record.mode;
  if (mediaGroup(state.mode) === "image") state.lastImageMode = state.mode;
  resetParamsForModel(currentModel());
  state.prompt = record.prompt || "";
  state.negativePrompt = record.negativePrompt || "";
  state.lyrics = record.lyrics || "";
  if (record.width != null) state.width = record.width;
  if (record.height != null) state.height = record.height;
  if (state.width && state.height) {
    state.edge = Math.max(state.width, state.height);
    state.ratio = detectRatio(state.width, state.height);
  }
  state.seed = 0;
  state.randomSeed = true;
  if (record.durationS != null) state.durationS = record.durationS;
  if (record.frames != null) state.frames = record.frames;
  state.bpm = record.bpm ?? null;
  state.keyscale = record.keyscale || "";
  state.timesignature = record.timesignature || "";
  state.language = record.language || "";
  await restoreInputRefs(record);
  if ($("prompt")) $("prompt").value = state.prompt;
  if ($("lyrics")) {
    $("lyrics").value = state.lyrics;
    $("lyrics").scrollTop = 0;
  }
  if ($("negative")) $("negative").value = state.negativePrompt;
  saveSettings();
  renderControls();
  renderNav();
  renderTaskMenu();
  updateComposer();
  showHome();
  $("prompt")?.focus();
}

function applySongExample(song) {
  const model = state.models.find((candidate) => modelSupports(candidate, "audio")) || currentModel();
  if (!model || !modelSupports(model, "audio")) {
    showToast("No audio model available");
    return;
  }
  state.modelKey = model.key;
  state.mode = "audio";
  normalizeReferencesForMode();
  resetParamsForModel(currentModel());
  state.prompt = song.prompt || "";
  state.lyrics = song.lyrics || "";
  state.durationS = song.duration ?? state.durationS;
  state.bpm = song.bpm ?? null;
  state.keyscale = song.keyscale || "";
  state.timesignature = song.timesignature || "";
  state.language = song.language || "";
  if ($("prompt")) $("prompt").value = state.prompt;
  if ($("lyrics")) {
    $("lyrics").value = state.lyrics;
    $("lyrics").scrollTop = 0;
  }
  saveSettings();
  renderNav();
  renderTaskMenu();
  renderControls();
  updateComposer();
  $("prompt")?.focus();
}

function populateSongExamples() {
  const container = $("songExamples");
  if (!container || container.childElementCount) return;
  for (const [key, song] of Object.entries(SONG_EXAMPLES)) {
    const row = document.createElement("div");
    row.className = "example";
    const text = document.createElement("span");
    const title = document.createElement("b");
    title.textContent = song.title || "Example";
    const meta = document.createElement("small");
    meta.textContent = [
      song.duration ? DURATION_LABELS[song.duration] || `${song.duration} s` : "",
      song.bpm ? `${song.bpm} BPM` : "",
      song.keyscale || "",
      song.timesignature || "",
      ACE_LANGUAGES[song.language] || song.language || "",
    ]
      .filter(Boolean)
      .join(" · ");
    text.append(title, meta);
    const button = document.createElement("button");
    button.type = "button";
    button.className = "chip";
    button.textContent = "Use it";
    button.dataset.song = key;
    button.addEventListener("click", () => {
      $("songGuide")?.close();
      applySongExample(song);
    });
    row.append(text, button);
    container.append(row);
  }
}

function showRecord(record) {
  const latest = state.records.find((item) => item.jobId === record.jobId) || record;
  if (!isTerminalStatus(latest.status)) {
    showActiveRecord(latest);
    return;
  }
  abortRemoteWatch();
  state.currentRecord = latest;
  showView("record");
  const recordView = $("record");
  recordView?.classList.remove("processing");
  if ($("details")) $("details").hidden = false;
  if ($("compare")) $("compare").hidden = true;
  renderMedia(latest);
  renderDetails(latest);
  renderTimeline();
  updateComposer();
}

function updateMeterForJobState(report, tracker, status, progress = null) {
  switch (status) {
    case JobStatus.QUEUED:
      report({ text: "Queued", detail: "Waiting for the queue", fraction: null });
      break;
    case JobStatus.LOADING_MODEL:
      report({ text: "Loading model", detail: "Preparing on the server", fraction: null });
      break;
    case JobStatus.RUNNING:
      if (progress) tracker.update(progress);
      else report({ text: "Starting", detail: "", fraction: null });
      break;
    case JobStatus.SAVING:
      report({ text: "Finishing", detail: "Saving artifact", fraction: 1 });
      break;
    case JobStatus.DONE:
      report({ text: "Done", detail: "", fraction: 1 });
      break;
    default:
      report({ text: statusLabel(status), detail: "", fraction: null });
  }
}

function showPendingRecord(model, mode, options = {}) {
  const {
    onStop = null,
    cancelLabel = "Stop",
    width = state.width,
    height = state.height,
  } = options;
  const recordView = $("record");
  showView("record");
  recordView?.classList.add("processing");
  const details = $("details");
  if (details) {
    details.hidden = true;
    details.replaceChildren();
  }
  if ($("compare")) $("compare").hidden = true;
  const media = $("media");
  if (!media) return null;
  const ratio = mode === "video" ? 16 / 9 : mode === "audio" ? 1.25 : width && height ? width / height : 1;
  media.style.setProperty("--ratio", ratio);
  const figure = document.createElement("figure");
  figure.className = "single pending";
  const meter = node(`<div class="render-meter">
    <div><span role="status">Preparing</span><output></output><button type="button" class="chip">${icon("stop")}<span>${cancelLabel}</span></button></div>
    <progress max="1" aria-label="Generation progress"></progress>
    <small></small>
  </div>`);
  const stopButton = meter.querySelector("button");
  const stopText = stopButton.querySelector("span");
  stopButton.setAttribute("aria-label", cancelLabel);
  stopButton.addEventListener("click", () => {
    stopButton.disabled = true;
    stopText.textContent = cancelLabel === "Cancel" ? "Cancelling…" : "Stopping…";
    Promise.resolve(onStop ? onStop() : stopGeneration()).catch((error) => {
      stopButton.disabled = false;
      stopText.textContent = cancelLabel;
      if (error) showToast(errorMessage(error));
    });
  });
  figure.append(meter);
  media.replaceChildren(figure);
  renderTimeline();
  return { figure, meter, stopButton, model, mode };
}

async function cancelRemoteJob(jobId) {
  const viewing = state.currentRecord?.jobId === jobId && !$("record")?.hidden;
  await withAuthRetry(() => adapter.cancel(jobId));
  if (state.watchingJobId === jobId) abortRemoteWatch();
  await refreshJobs();
  if (viewing) {
    state.currentRecord = null;
    if (location.hash === "#library") showLibrary();
    else showHome();
  } else if (!$("library")?.hidden) {
    renderLibrary();
  }
  renderRecents();
  renderTimeline();
  showToast("Cancelled");
}

async function showActiveRecord(initialRecord, options = {}) {
  const record = state.records.find((item) => item.jobId === initialRecord.jobId) || initialRecord;
  const retries = options?.retries || 0;
  abortRemoteWatch();
  state.currentRecord = record;
  const model = state.models.find((candidate) => candidate.key === record.modelKey) || {
    key: record.modelKey,
    label: record.modelLabel || record.modelKey,
  };
  const pending = showPendingRecord(model, record.mode, {
    cancelLabel: "Cancel",
    width: record.width || record.artifact?.width,
    height: record.height || record.artifact?.height,
    onStop: () => cancelRemoteJob(record.jobId),
  });
  if (!pending) return;
  const report = renderMeter(pending);
  const tracker = createProgressTracker(report);
  updateMeterForJobState(report, tracker, record.status, record.progress);
  const controller = new AbortController();
  state.watchAbort = controller;
  state.watchingJobId = record.jobId;
  const jobId = record.jobId;
  const applyPatch = (patch) => {
    const listed = state.records.find((item) => item.jobId === jobId);
    if (listed) Object.assign(listed, patch);
    if (state.currentRecord?.jobId === jobId) Object.assign(state.currentRecord, patch);
    if (state.currentRecord === record) Object.assign(record, patch);
  };
  try {
    const finished = await withAuthRetry(() => adapter.watchJob(jobId, {
      signal: controller.signal,
      onEvent: (event) => {
        if (controller.signal.aborted || state.watchingJobId !== jobId) return;
        if (!event.kind) return;
        if (event.kind.case === "snapshot") {
          const snapshot = event.kind.value;
          applyPatch({
            status: snapshot.status,
            statusName: statusLabel(snapshot.status),
            progress: mapProgress(snapshot.progress),
          });
          updateMeterForJobState(report, tracker, snapshot.status, snapshot.progress);
        } else if (event.kind.case === "progress") {
          tracker.update(event.kind.value);
          applyPatch({ progress: mapProgress(event.kind.value) });
        }
      },
    }));
    if (controller.signal.aborted || state.watchingJobId !== jobId) return;
    applyPatch({
      status: finished.status,
      statusName: statusLabel(finished.status),
      progress: null,
      artifact: mapArtifact(finished.artifact),
      error: finished.error || "",
    });
    await refreshJobs();
    const latest = state.records.find((item) => item.jobId === jobId) || record;
    if (state.currentRecord?.jobId === jobId && isTerminalStatus(latest.status)) {
      showRecord(latest);
      if (latest.status === JobStatus.CANCELLED) showToast("Stopped");
      else if (latest.status === JobStatus.FAILED) showToast("Generation failed");
    }
    if (location.hash === "#library") renderLibrary();
    renderRecents();
    renderTimeline();
  } catch (error) {
    if (controller.signal.aborted || state.watchingJobId !== jobId) return;
    showToast(errorMessage(error));
    await refreshJobs({ quiet: true }).catch(() => {});
    if (controller.signal.aborted || state.watchingJobId !== jobId) return;
    if (state.currentRecord?.jobId !== jobId) return;
    const latest = state.records.find((item) => item.jobId === jobId);
    if (!latest) {
      state.currentRecord = null;
      if (location.hash === "#library") showLibrary();
      else showHome();
      return;
    }
    if (isTerminalStatus(latest.status)) {
      showRecord(latest);
      return;
    }
    if (retries < 3) {
      await new Promise((resolve) => setTimeout(resolve, 1000));
      if (controller.signal.aborted || state.watchingJobId !== jobId) return;
      if (state.currentRecord?.jobId !== jobId) return;
      await showActiveRecord(latest, { retries: retries + 1 });
    }
  } finally {
    if (state.watchAbort === controller) {
      state.watchAbort = null;
      if (state.watchingJobId === jobId) state.watchingJobId = null;
    }
  }
}

function renderMeter(pending) {
  if (!pending) return () => {};
  const meter = pending.meter;
  const status = meter.querySelector("span[role=status]");
  const output = meter.querySelector("output");
  const progress = meter.querySelector("progress");
  const small = meter.querySelector("small");
  return ({ text = "Preparing", detail = "", fraction = null }) => {
    status.textContent = text;
    if (Number.isFinite(fraction)) {
      output.textContent = `${Math.floor(Math.max(0, Math.min(1, fraction)) * 100)}%`;
      progress.value = Math.max(0, Math.min(1, fraction));
    } else {
      output.textContent = "";
      progress.removeAttribute("value");
    }
    small.textContent = detail || "";
  };
}

function createProgressTracker(report) {
  let denoiseStart = null;
  return {
    update(progress) {
      const stage = progress.stage || "";
      let text = STAGE_LABELS[stage] || stage || "Working";
      let fraction = Number.isFinite(progress.fraction) ? progress.fraction : null;
      let detail = progress.detail || "";
      if (stage === "denoise" && progress.totalSteps > 0) {
        const step = progress.step || 0;
        const total = progress.totalSteps;
        if (step === 1 || denoiseStart == null) denoiseStart = performance.now();
        const elapsed = (performance.now() - denoiseStart) / 1000;
        const eta = step > 1 ? (elapsed / (step - 1)) * (total - step) : null;
        text = step >= total ? "Finishing" : `Step ${step} of ${total}`;
        fraction = step / total;
        if (eta != null && eta >= 1 && step < total) detail = `About ${Math.ceil(eta)} s left`;
      } else if (stage === "vae") {
        text = "Finishing";
        fraction = Number.isFinite(progress.fraction) ? progress.fraction : 1;
      } else if (stage && stage !== "denoise" && progress.fraction) {
        fraction = progress.fraction;
      }
      report({ text, detail, fraction });
    },
  };
}

async function buildJobSpec(model, signal) {
  const spec = {
    modelKey: model.key,
    mode: MODE_BY_NAME[state.mode],
    prompt: state.prompt.trim(),
    negativePrompt: state.negativePrompt.trim(),
    lyrics: state.lyrics,
    source: "ui",
  };
  if (state.mode === "audio") spec.lyrics = state.lyrics;
  if (["image", "edit", "video"].includes(state.mode)) {
    if (state.width) spec.width = Math.round(state.width);
    if (state.height) spec.height = Math.round(state.height);
  }
  const stepsSpec = paramSpec(model, "steps");
  if (stepsSpec && state.steps != null && state.steps > 0) spec.steps = Math.round(state.steps);
  if (!state.randomSeed) spec.seed = Math.round(state.seed);
  const cfgSpec = paramSpec(model, "cfg");
  if (cfgSpec && state.cfg != null) spec.cfg = Number(state.cfg);
  if (state.lora) spec.lora = state.lora;
  const loraSpec = paramSpec(model, "lora_scale");
  if (loraSpec && state.loraScale != null) spec.loraScale = Number(state.loraScale);
  if (state.mode === "video" && state.frames) spec.frames = Math.round(state.frames);
  if (state.mode === "audio") {
    if (state.durationS) spec.durationS = Number(state.durationS);
    if (state.bpm != null) spec.bpm = Math.round(state.bpm);
    if (state.keyscale) spec.keyscale = state.keyscale;
    if (state.timesignature) spec.timesignature = state.timesignature;
    if (state.language) spec.vocalLanguage = state.language;
  }
  if (state.mode === "upscale") {
    if (state.upscaleFactor) spec.upscaleFactor = Number(state.upscaleFactor);
    if (state.creativity != null) spec.creativity = Math.round(state.creativity);
  }
  if (["edit", "upscale"].includes(state.mode)) {
    const refs = state.mode === "upscale" ? state.refs.slice(0, 1) : state.refs;
    if (!refs.length) {
      throw new Error(state.mode === "edit" ? "Add a picture to edit" : "Add a picture to upscale");
    }
    if (state.mode === "edit") {
      const limit = referenceLimit(model);
      if (limit !== null && refs.length > limit) {
        throw new Error(referenceLimitMessage(model, limit, refs.length));
      }
    }
    if (state.mode === "upscale" && state.refs.length !== 1) {
      throw new Error("Upscale uses exactly one picture");
    }
    let totalBytes = 0;
    const images = [];
    for (const ref of refs) {
      signal?.throwIfAborted?.();
      const bytes = new Uint8Array(await ref.blob.arrayBuffer());
      totalBytes += bytes.length;
      if (totalBytes > 16 * 1024 * 1024) {
        throw new Error("Reference images must total 16 MB or less");
      }
      images.push(bytes);
    }
    if (images.length === 1) {
      spec.inputImage = images[0];
    } else {
      spec.inputImages = images;
    }
  }
  return spec;
}

function stopGeneration() {
  if (!state.processing) return;
  const jobId = state.jobId;
  const loadingKey = state.prepareModelKey;
  state.abort?.abort();
  if (jobId) {
    adapter.cancel(jobId).catch(() => {});
  } else if (loadingKey) {
    adapter.unload(loadingKey).catch(() => {});
  }
}

function addPromptHistory(prompt) {
  const trimmed = prompt.trim();
  if (!trimmed) return;
  state.promptHistory = [trimmed, ...state.promptHistory.filter((item) => item !== trimmed)].slice(0, 20);
  savePromptHistory();
}

function nextRandomVariationSeed(used) {
  let seed;
  do {
    if (globalThis.crypto?.getRandomValues) {
      const buffer = new Uint32Array(1);
      globalThis.crypto.getRandomValues(buffer);
      seed = buffer[0] % 1_000_000_000;
    } else {
      seed = Math.floor(Math.random() * 1_000_000_000);
    }
  } while (used.has(seed));
  used.add(seed);
  return seed;
}

async function generate() {
  if (state.processing) return;
  const model = currentModel();
  if (!model) {
    showToast("No model available");
    return;
  }
  if (!modelSupports(model, state.mode)) {
    showToast(`Model ${model.label} does not support ${MODE_LABELS[state.mode]}`);
    return;
  }
  if (state.mode === "edit" && !state.refs.length) {
    showToast("Add a picture to edit");
    return;
  }
  if (state.mode === "upscale" && state.refs.length !== 1) {
    showToast("Add a picture to upscale");
    return;
  }
  if (state.mode === "edit") {
    const limit = referenceLimit(model);
    if (limit !== null && state.refs.length > limit) {
      const message = referenceLimitMessage(model, limit, state.refs.length);
      setNotice(message);
      showToast(message);
      return;
    }
  }
  if (state.mode !== "upscale" && !state.prompt.trim()) {
    showToast(state.mode === "edit" ? "Describe your edit" : "Enter a prompt");
    $("prompt")?.focus();
    return;
  }
  setNotice("");
  abortRemoteWatch();
  state.currentRecord = null;
  const controller = new AbortController();
  state.abort = controller;
  state.jobId = null;
  state.processing = true;
  updateComposer();
  const variations = ["image", "edit"].includes(state.mode)
    ? Math.max(1, Math.min(4, Number(state.variations) || 1))
    : 1;
  const variationSeeds = [];
  if (state.mode !== "upscale") {
    if (!state.randomSeed) {
      const baseSeed = Math.round(state.seed) || 0;
      for (let index = 0; index < variations; index += 1) {
        variationSeeds.push((baseSeed + index) % 4294967296);
      }
    } else if (variations > 1) {
      const usedSeeds = new Set();
      for (let index = 0; index < variations; index += 1) {
        variationSeeds.push(nextRandomVariationSeed(usedSeeds));
      }
    }
  }
  let currentVariation = 0;
  const pending = showPendingRecord(model, state.mode);
  const baseReport = renderMeter(pending);
  const report = (update) => {
    const prefix = variations > 1 ? `Variation ${currentVariation + 1} of ${variations}` : "";
    const detail = [prefix, update.detail].filter(Boolean).join(" · ");
    baseReport({ ...update, detail });
  };
  const tracker = createProgressTracker(report);
  const prompt = state.prompt;
  let firstRecord = null;
  try {
    if (!adapter.isReady(model.key)) {
      const parts = new Map();
      state.prepareModelKey = model.key;
      report({ text: "Loading model", detail: model.label, fraction: 0 });
      try {
        await withAuthRetry(() => adapter.prepare(model.key, {
          signal: controller.signal,
          onEvent: (event) => {
            for (const part of event.parts || []) {
              parts.set(part.stage, {
                stage: part.stage,
                fraction: Number(part.fraction) || 0,
                detail: part.detail || "",
              });
            }
            const values = [...parts.values()];
            const last = values[values.length - 1];
            report({
              text: "Loading model",
              detail: last?.detail || model.label,
              fraction: last ? Math.max(0, Math.min(1, Number(last.fraction) || 0)) : null,
            });
          },
        }));
      } finally {
        if (state.prepareModelKey === model.key) state.prepareModelKey = null;
      }
    }
    const baseSpec = await buildJobSpec(model, controller.signal);
    for (let variation = 0; variation < variations; variation += 1) {
      currentVariation = variation;
      controller.signal.throwIfAborted?.();
      const variationSpec = { ...baseSpec };
      if (variationSeeds[variation] !== undefined) {
        variationSpec.seed = variationSeeds[variation];
      }
      report({ text: "Preparing", detail: "", fraction: null });
      const result = await withAuthRetry(() => adapter.run(variationSpec, {
        signal: controller.signal,
        onEvent: (event) => {
          if (event.case === "submitted") {
            state.jobId = event.jobId;
            report({ text: "Queued", detail: "Waiting for the server", fraction: null });
            return;
          }
          if (!event.kind) return;
          if (event.kind.case === "snapshot") {
            const snapshot = event.kind.value;
            updateMeterForJobState(report, tracker, snapshot.status, snapshot.progress);
          } else if (event.kind.case === "progress") {
            tracker.update(event.kind.value);
          } else if (event.kind.case === "finished") {
            const finished = event.kind.value;
            if (finished.status === JobStatus.DONE) {
              report({ text: "Done", detail: "", fraction: 1 });
            }
          }
        },
      }));
      state.jobId = null;
      controller.signal.throwIfAborted?.();
      const artifact = result.artifact;
      if (!artifact || !artifact.url) throw new Error("The server finished without an artifact");
      const now = Date.now();
      let record = null;
      try {
        await refreshJobs({ quiet: true });
        record = state.records.find((item) => item.jobId === result.jobId) || null;
      } catch {
        // Fall back to a local record if refreshing the server job list fails.
      }
      if (!record) {
        record = recordFromSummary({
          jobId: result.jobId || uid(),
          spec: variationSpec,
          status: JobStatus.DONE,
          artifact,
          inputArtifacts: [],
          error: "",
          source: "ui",
          createdAtMs: BigInt(now),
          finishedAtMs: BigInt(now),
        });
      }
      if (!firstRecord) firstRecord = record;
    }
    addPromptHistory(prompt || recordTitle(firstRecord));
    state.currentRecord = firstRecord;
    state.processing = false;
    state.abort = null;
    state.jobId = null;
    recordViewCleanup();
    showRecord(firstRecord);
    updateComposer();
  } catch (error) {
    state.processing = false;
    state.abort = null;
    state.jobId = null;
    recordViewCleanup();
    if (controller.signal.aborted || error?.cancelled) {
      refreshJobs({ quiet: true }).catch(() => {});
      showHome();
      showToast("Stopped");
    } else {
      refreshJobs({ quiet: true }).catch(() => {});
      const message = errorMessage(error);
      showToast(message);
      setNotice(message);
      showHome();
    }
  }
}

function recordViewCleanup() {
  $("record")?.classList.remove("processing");
}

function reusePrompt(prompt) {
  state.prompt = prompt;
  if ($("prompt")) $("prompt").value = prompt;
  saveSettings();
  updateComposer();
  $("prompt")?.focus();
}

function buildShowcaseSection() {
  const section = document.createElement("section");
  section.className = "showcase";
  section.setAttribute("aria-label", "Example gallery");
  const label = document.createElement("span");
  label.className = "showcase-title";
  label.textContent = "Examples";
  section.append(label);
  const grid = document.createElement("div");
  grid.className = "showcase-grid";
  for (const record of showcaseRecords()) {
    const card = document.createElement("div");
    card.className = "showcase-card";
    card.dataset.example = "true";
    const open = document.createElement("button");
    open.type = "button";
    open.className = "showcase-open";
    open.title = recordTitle(record);
    open.setAttribute("aria-label", `Example: ${recordTitle(record)}`);
    const preview = document.createElement("span");
    preview.className = "showcase-preview";
    const mime = record.artifact?.mimeType || "";
    if (mime.startsWith("video/")) {
      const video = document.createElement("video");
      video.muted = true;
      video.playsInline = true;
      video.preload = "metadata";
      if (record.posterUrl) video.poster = record.posterUrl;
      video.src = record.artifact.url;
      preview.append(video);
    } else if (mime.startsWith("audio/")) {
      const art = document.createElement("span");
      art.className = "wave-art";
      art.innerHTML = icon("audio");
      preview.append(art);
    } else {
      const image = document.createElement("img");
      image.loading = "lazy";
      image.decoding = "async";
      image.src = record.artifact.url;
      image.alt = "";
      preview.append(image);
    }
    const name = document.createElement("span");
    name.className = "showcase-name";
    name.textContent = recordTitle(record);
    open.append(preview, name);
    const tag = document.createElement("span");
    tag.className = "showcase-tag";
    tag.textContent = "Example";
    const action = document.createElement("button");
    action.type = "button";
    action.className = "chip showcase-action";
    action.textContent = record.inputArtifacts.length ? "Try example" : "Use settings";
    action.addEventListener("click", (event) => {
      event.stopPropagation();
      useExampleRecord(record).catch((error) => showToast(errorMessage(error)));
    });
    open.addEventListener("click", () => showRecord(record));
    card.append(open, tag, action);
    grid.append(card);
  }
  section.append(grid);
  return section;
}

function renderRecents() {
  const recents = $("recents");
  if (!recents) return;
  recents.replaceChildren();
  const records = finishedDisplayRecords();
  if (records.length) {
    const label = document.createElement("span");
    label.textContent = "Recent";
    recents.append(label);
    const filmstrip = document.createElement("div");
    filmstrip.className = "filmstrip";
    const strip = document.createElement("div");
    strip.className = "strip";
    for (const record of records.slice(0, 9)) {
      const button = document.createElement("button");
      button.type = "button";
      button.className = "thumbnail";
      button.title = recordTitle(record);
      button.setAttribute("aria-label", recordTitle(record));
      if (record.artifact.mimeType?.startsWith("image/")) {
        const image = document.createElement("img");
        image.src = record.artifact.url;
        image.alt = "";
        button.append(image);
      } else if (record.artifact.mimeType?.startsWith("video/")) {
        const video = document.createElement("video");
        video.muted = true;
        video.playsInline = true;
        video.preload = "metadata";
        video.src = record.artifact.url;
        button.append(video, iconNode("play"));
      } else {
        button.append(node(`<span class="wave-art">${icon("audio")}</span>`));
      }
      button.addEventListener("click", () => showRecord(record));
      strip.append(button);
    }
    const add = document.createElement("button");
    add.type = "button";
    add.className = "add-library";
    add.title = "Open Library";
    add.setAttribute("aria-label", "Open Library");
    add.innerHTML = icon("plus");
    add.addEventListener("click", showLibrary);
    strip.append(add);
    filmstrip.append(strip);
    recents.append(filmstrip);
  }
  const prompts = state.promptHistory.slice(0, 5);
  if (prompts.length) {
    const label = document.createElement("span");
    label.textContent = "Recent prompts";
    recents.append(label);
    const ideas = document.createElement("div");
    ideas.className = "ideas";
    for (const prompt of prompts) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "chip";
      chip.textContent = prompt;
      chip.title = prompt;
      chip.addEventListener("click", () => reusePrompt(prompt));
      ideas.append(chip);
    }
    recents.append(ideas);
  } else if (!records.length) {
    const label = document.createElement("span");
    label.textContent = "Try an example";
    recents.append(label);
    const ideas = document.createElement("div");
    ideas.className = "ideas";
    for (const prompt of (EXAMPLE_PROMPTS[state.mode] || EXAMPLE_PROMPTS.image).slice(0, 3)) {
      const chip = document.createElement("button");
      chip.type = "button";
      chip.className = "chip";
      chip.textContent = prompt;
      chip.title = prompt;
      chip.addEventListener("click", () => reusePrompt(prompt));
      ideas.append(chip);
    }
    recents.append(ideas);
  }
  recents.append(buildShowcaseSection());
}

function renderLibraryFilters() {
  const filters = $("filters");
  if (!filters) return;
  filters.replaceChildren();
  for (const filter of ["All", "Images", "Video", "Audio", "Yours", "Favorites"]) {
    const button = document.createElement("button");
    button.type = "button";
    button.textContent = filter;
    button.setAttribute("aria-pressed", String(state.libraryFilter === filter));
    button.addEventListener("click", () => {
      state.libraryFilter = filter;
      renderLibrary();
    });
    filters.append(button);
  }
}

function filteredRecords() {
  const query = ($("query")?.value || "").trim().toLowerCase();
  return [...state.records, ...showcaseRecords()].filter((record) => {
    const group = recordMediaGroup(record);
    if (state.libraryFilter === "Images" && group !== "image") return false;
    if (state.libraryFilter === "Video" && group !== "video") return false;
    if (state.libraryFilter === "Audio" && group !== "audio") return false;
    if (state.libraryFilter === "Yours" && record.example) return false;
    if (state.libraryFilter === "Favorites" && (record.example || !isFavorite(record))) {
      return false;
    }
    if (!query) return true;
    return [
      record.title,
      record.prompt,
      record.negativePrompt,
      record.lyrics,
      record.modelLabel,
      record.modelKey,
      record.source,
      record.statusName,
    ]
      .filter(Boolean)
      .join(" ")
      .toLowerCase()
      .includes(query);
  });
}

function renderLibrary() {
  renderLibraryFilters();
  const pieces = $("pieces");
  if (!pieces) return;
  pieces.replaceChildren();
  const records = filteredRecords();
  if (!records.length) {
    const empty = document.createElement("p");
    empty.className = "no-matches";
    empty.textContent = "No matching results";
    pieces.append(empty);
    return;
  }
  records.forEach((record, index) => {
    const active = !isTerminalStatus(record.status);
    const placeholder = active || !record.artifact || record.status !== JobStatus.DONE;
    const card = document.createElement(placeholder ? "div" : "button");
    card.className = `piece piece-${index % 10}${placeholder ? " placeholder-piece" : ""}${active ? " active-piece" : ""}`;
    card.title = recordTitle(record);
    if (placeholder) {
      card.tabIndex = 0;
      card.setAttribute("role", "button");
      card.setAttribute("aria-label", recordTitle(record));
      const art = document.createElement("span");
      art.className = "placeholder-art";
      art.innerHTML = `<svg viewBox="0 0 24 24" aria-hidden="true"><use href="#i-${MODE_ICONS[record.mode] || "image"}"/></svg>`;
      card.append(art);
      card.addEventListener("keydown", (event) => {
        if (event.target !== card) return;
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          showRecord(record);
        }
      });
    } else {
      card.type = "button";
      const mime = record.artifact.mimeType || "";
      if (mime.startsWith("video/")) {
        const video = document.createElement("video");
        video.muted = true;
        video.playsInline = true;
        video.preload = "metadata";
        video.src = record.artifact.url;
        Object.assign(video.style, {
          position: "absolute",
          inset: "0",
          width: "100%",
          height: "100%",
          objectFit: "cover",
        });
        card.append(video);
      } else if (mime.startsWith("audio/")) {
        card.append(node(`<span class="wave-art">${icon("audio")}</span>`));
      } else {
        const image = document.createElement("img");
        image.loading = "lazy";
        image.decoding = "async";
        image.src = record.artifact.url;
        image.alt = "";
        card.append(image);
      }
    }
    const tag = document.createElement("span");
    tag.className = "piece-tag";
    tag.textContent = record.example
      ? "Example"
      : `${statusLabel(record.status)} · ${sourceLabel(record.source)}`;
    card.append(tag);
    const caption = document.createElement("span");
    caption.className = "piece-caption";
    const strong = document.createElement("strong");
    strong.textContent = recordTitle(record);
    const small = document.createElement("small");
    const size = record.artifact && record.artifact.width && record.artifact.height
      ? `${record.artifact.width} × ${record.artifact.height}`
      : record.artifact?.durationS
        ? `${record.artifact.durationS.toFixed(1)} s`
        : "";
    small.textContent = [record.example ? "Example" : record.modelLabel || record.modelKey, size]
      .filter(Boolean)
      .join(" · ");
    caption.append(strong, small);
    card.append(caption);
    if (record.jobId && !record.example && !active) {
      const favorite = document.createElement("span");
      favorite.className = `piece-favorite${isFavorite(record) ? " liked" : ""}`;
      favorite.setAttribute("role", "button");
      favorite.tabIndex = 0;
      favorite.setAttribute("aria-label", "Favorite");
      favorite.setAttribute("aria-pressed", String(isFavorite(record)));
      favorite.title = isFavorite(record) ? "Remove from favorites" : "Favorite";
      favorite.innerHTML = icon("heart");
      const toggle = (event) => {
        event.stopPropagation();
        toggleFavorite(record);
      };
      favorite.addEventListener("click", toggle);
      favorite.addEventListener("keydown", (event) => {
        if (event.key === "Enter" || event.key === " ") {
          event.preventDefault();
          toggle(event);
        }
      });
      card.append(favorite);
    }
    if (active) {
      const cancel = document.createElement("button");
      cancel.type = "button";
      cancel.className = "piece-cancel";
      cancel.textContent = "Cancel";
      cancel.title = "Cancel job";
      cancel.addEventListener("click", (event) => {
        event.stopPropagation();
        cancelRemoteJob(record.jobId).catch((error) => showToast(errorMessage(error)));
      });
      card.append(cancel);
    }
    card.addEventListener("click", () => {
      showRecord(record);
      document.querySelector("main")?.focus?.();
    });
    pieces.append(card);
  });
}

async function deleteRecord(jobId) {
  const record = state.records.find((item) => item.jobId === jobId || item.id === jobId);
  if (!record) return;
  if (!confirm("Delete this result and its files from the server?")) return;
  try {
    await withAuthRetry(() => adapter.deleteJob(record.jobId));
    if (state.currentRecord?.jobId === record.jobId) state.currentRecord = null;
    await refreshJobs();
    if (location.hash === "#library") showLibrary();
    else showHome();
    renderTimeline();
    showToast("Deleted");
  } catch (error) {
    showToast(errorMessage(error));
  }
}

async function clearHistory() {
  const finished = state.records.filter((record) => isTerminalStatus(record.status));
  if (!finished.length && !state.promptHistory.length && !state.favorites.length) {
    showToast("No history to clear");
    return;
  }
  if (!confirm("Permanently delete all finished jobs and their files from the server? Active jobs keep running. Prompt history and favorites will also be cleared.")) return;
  try {
    await withAuthRetry(() => adapter.deleteFinishedJobs());
    const currentJobId = state.currentRecord?.jobId || null;
    const currentWasTerminal = state.currentRecord ? isTerminalStatus(state.currentRecord.status) : false;
    state.promptHistory = [];
    state.favorites = [];
    removeStorage(STORAGE.prompts);
    removeStorage(STORAGE.favorites);
    removeStorage(STORAGE.history);
    await refreshJobs();
    if (currentWasTerminal) {
      state.currentRecord = null;
      if (!state.processing) {
        closeViewer();
        if (location.hash === "#library") showLibrary();
        else showHome();
        renderTimeline();
      }
    } else if (currentJobId) {
      state.currentRecord = state.records.find((item) => item.jobId === currentJobId) || null;
    }
    renderRecents();
    renderTimeline();
    if (!$("library")?.hidden) renderLibrary();
    showToast("History cleared");
  } catch (error) {
    showToast(errorMessage(error));
  }
}

function buildUI() {
  // Static dialog close buttons and backdrop dismissal.
  for (const dialog of document.querySelectorAll("dialog")) {
    dialog.addEventListener("click", (event) => {
      if (event.target === dialog || event.target.closest?.("[data-close]")) dialog.close();
    });
  }
  for (const input of document.querySelectorAll("#prompt, #lyrics, #negative")) {
    input.addEventListener("input", () => {
      if (input.id === "prompt") state.prompt = input.value;
      else if (input.id === "lyrics") state.lyrics = input.value;
      else state.negativePrompt = input.value;
      saveSettings();
    });
  }
  $("prompt")?.addEventListener("keydown", (event) => {
    if (event.key === "Enter" && !event.shiftKey && !event.isComposing) {
      event.preventDefault();
      generate();
    }
  });
  $("composer")?.addEventListener("submit", (event) => {
    event.preventDefault();
    generate();
  });
  const task = $("task");
  const taskMenu = $("task-menu");
  taskMenu?.addEventListener("beforetoggle", (event) => {
    if (event.newState === "open") {
      positionTaskMenu(true);
      task?.setAttribute("aria-expanded", "true");
    } else if (event.newState === "closed") {
      task?.setAttribute("aria-expanded", "false");
    }
  });
  taskMenu?.addEventListener("toggle", () => {
    const open = taskMenu.matches(":popover-open");
    task?.setAttribute("aria-expanded", String(open));
    if (open) positionTaskMenu();
  });
  addEventListener("resize", () => positionTaskMenu());
  addEventListener("scroll", () => positionTaskMenu(), true);
  $("modelChip")?.addEventListener("click", () => {
    renderModelDialog();
    $("modelDialog")?.showModal();
  });
  $("options")?.addEventListener("click", () => {
    renderControls();
    $("settings")?.showModal();
  });
  $("guide")?.addEventListener("click", () => $("songGuide")?.showModal());
  populateSongExamples();
  $("compare")?.addEventListener("click", (event) => {
    const button = event.target.closest?.("[data-view]");
    if (!button || !state.currentRecord) return;
    state.compareView = button.dataset.view;
    renderMedia(state.currentRecord);
  });
  $("brand")?.addEventListener("click", showHome);
  $("leaveLibrary")?.addEventListener("click", showHome);
  $("back")?.addEventListener("click", () => {
    if (state.processing) return;
    if (location.hash === "#library") showLibrary();
    else showHome();
  });
  $("stopLoad")?.addEventListener("click", () => {
    const button = $("stopLoad");
    if (button) button.disabled = true;
    if ($("loadStage")) $("loadStage").textContent = "Stopping…";
    const modelKey = state.prepareModelKey;
    state.prepareAbort?.abort();
    if (modelKey) {
      adapter
        .unload(modelKey)
        .then(() => refreshModels())
        .catch((error) => showToast(errorMessage(error)));
    }
  });

  $("randomSeed")?.addEventListener("change", (event) => {
    state.randomSeed = event.target.checked;
    renderControls();
  });
  $("seed")?.addEventListener("change", (event) => {
    const value = Number(event.target.value);
    state.seed = Number.isFinite(value) ? Math.max(0, Math.round(value)) : 0;
    state.randomSeed = false;
    if ($("randomSeed")) $("randomSeed").checked = false;
    renderControls();
  });
  $("steps")?.addEventListener("change", (event) => {
    const model = currentModel();
    const spec = paramSpec(model, "steps");
    if (!spec) return;
    if (event.target.value.trim() === "") {
      state.steps = null;
      renderControls();
      return;
    }
    const value = Number(event.target.value);
    state.steps = Number.isFinite(value) ? Math.max(spec.min, Math.min(spec.max, Math.round(value))) : null;
    renderControls();
  });
  $("cfg")?.addEventListener("change", (event) => {
    const value = Number(event.target.value);
    state.cfg = Number.isFinite(value) ? value : null;
    renderControls();
  });
  $("width")?.addEventListener("change", () => {
    const model = currentModel();
    const spec = paramSpec(model, "width");
    if (spec) state.width = alignDimension($("width").value, spec);
    state.ratio = detectRatio(state.width, state.height);
    state.edge = state.width || state.edge;
    renderControls();
    updateComposer();
  });
  $("height")?.addEventListener("change", () => {
    const model = currentModel();
    const spec = paramSpec(model, "height");
    if (spec) state.height = alignDimension($("height").value, spec);
    state.ratio = detectRatio(state.width, state.height);
    renderControls();
    updateComposer();
  });
  $("creativity")?.addEventListener("input", (event) => {
    state.creativity = Number(event.target.value);
    if ($("creativityOut")) $("creativityOut").textContent = String(state.creativity);
    updateComposer();
  });
  $("loraScale")?.addEventListener("input", (event) => {
    state.loraScale = Number(event.target.value);
    if ($("loraScaleOut")) $("loraScaleOut").textContent = state.loraScale.toFixed(2);
  });
  const updateBpm = () => {
    const input = $("bpm");
    if (!input) return;
    const raw = input.value.trim();
    if (!raw) {
      state.bpm = null;
      return;
    }
    const value = Math.round(Number(raw));
    state.bpm = Number.isFinite(value) ? Math.max(30, Math.min(300, value)) : null;
  };
  $("bpm")?.addEventListener("input", () => {
    updateBpm();
    saveSettings();
  });
  $("bpm")?.addEventListener("change", (event) => {
    updateBpm();
    event.target.value = state.bpm == null ? "" : String(state.bpm);
    saveSettings();
    renderControls();
    updateComposer();
  });
  $("keyscale")?.addEventListener("change", (event) => {
    state.keyscale = event.target.value;
    saveSettings();
  });
  $("timesignature")?.addEventListener("change", (event) => {
    state.timesignature = event.target.value;
    saveSettings();
  });
  $("language")?.addEventListener("change", (event) => {
    state.language = event.target.value;
    saveSettings();
  });
  $("reset")?.addEventListener("click", () => {
    resetParamsForModel(currentModel());
    saveSettings();
    renderControls();
    updateComposer();
  });
  $("query")?.addEventListener("input", renderLibrary);
  $("clear")?.addEventListener("click", clearHistory);
  $("clearHistory")?.addEventListener("click", clearHistory);

  $("attach")?.addEventListener("click", () => {
    populateSources();
    $("source")?.showModal();
  });
  $("upload")?.addEventListener("click", () => {
    $("source")?.close();
    $("files")?.click();
  });
  $("files")?.addEventListener("change", (event) => {
    acceptImageFiles(event.target.files);
    event.target.value = "";
  });
  const dropHandler = (event) => {
    const files = event.dataTransfer?.files || event.clipboardData?.files;
    if (!files?.length) return;
    if (!state.supportedModes.has("edit") && !state.supportedModes.has("upscale")) return;
    event.preventDefault();
    acceptImageFiles(files);
  };
  document.addEventListener("paste", (event) => {
    if (document.querySelector("dialog[open], :popover-open")) return;
    dropHandler(event);
  });
  document.addEventListener("dragover", (event) => {
    if (event.dataTransfer?.types?.includes("Files")) event.preventDefault();
  });
  document.addEventListener("drop", (event) => {
    if (event.dataTransfer?.types?.includes("Files")) {
      event.preventDefault();
      dropHandler(event);
    }
  });
  $("viewer")?.addEventListener("click", closeViewer);
  addEventListener("keydown", (event) => {
    if (event.key === "Escape") {
      if (!$("viewer")?.hidden) {
        closeViewer();
        return;
      }
      if (document.querySelector("dialog[open]")) return;
      if (state.processing) return;
    }
  });
  addEventListener("hashchange", () => {
    if (location.hash === "#library") showLibrary();
    else if (!$("library")?.hidden) showHome();
  });
}

function populateSources() {
  const sources = $("sources");
  if (!sources || sources.childElementCount) return;
  for (const [path, title] of EXAMPLE_REFS) {
    const button = document.createElement("button");
    button.type = "button";
    button.title = title;
    button.setAttribute("aria-label", title);
    const image = document.createElement("img");
    image.src = `assets/${path}`;
    image.alt = title;
    Object.assign(image.style, { width: "100%", height: "100%", objectFit: "cover", borderRadius: "10px" });
    button.append(image);
    button.addEventListener("click", () => loadExampleReference(path));
    sources.append(button);
  }
}

function boot() {
  syncAuthCookie();
  buildUI();
  $("files")?.setAttribute("accept", "image/*");
  renderNav();
  renderTaskMenu();
  renderControls();
  updateComposer();
  renderRecents();
  renderTimeline();
  startJobPolling();
  loadModels();
}

adapter.onModel = (model) => {
  const index = state.models.findIndex((candidate) => candidate.key === model.key);
  if (index >= 0) state.models[index] = model;
  else state.models.push(model);
  if (model.key === state.modelKey) updateComposer();
  const dialog = $("modelDialog");
  if (dialog?.open && !dialog.classList.contains("preparing")) renderModelDialog();
};

boot();
