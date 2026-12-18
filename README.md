# localdiff

A single-binary Rust server for localdiff that serves its embedded UI and runs image, image-edit, video, and music generation locally on Apple Silicon. The browser and remote API/MCP clients are thin clients; the Mac owns model weights, memory, GPU work, jobs, and artifacts.

**Status:** complete for remote API/MCP access, server-backed jobs and Library, and the accepted UI parity additions: Tailscale HTTPS/bearer auth, built-in `/mcp` MCP server, Jobs list/get/delete/clear RPCs, variations, multi-image edit, ACE audio controls + song guide, compare/favorites/copy/share/examples, and a server-backed Library with active-job reattach. Seven configured models: Qwen-Image 2.1 Turbo (`image`/`edit`), Bonsai Image 4B (`image`), FLUX.3 Klein (`image`/`edit`), DreamLite Mobile (`image`/`edit`), Wan 2.1 (`video`), ACE-Step 1.5 XL Turbo (`audio`), and Kandinsky ImageSR 2.0 (`upscale`). The M3 quality gate reviewed all four image/edit families; the approved final config keeps every model enabled with Qwen-Image 2.1 Turbo as the default for `image` and `edit`. MiniMax H3, `iris.c`, selectable variants, and LoRA exploration remain deferred/out of scope.

## Features

- Image generation and edit — Qwen-Image 2.1 Turbo (GGUF + DMD2 Lightning LoRA; multi-image edit); Bonsai Image 4B (ternary 2-bit MLX, image only); FLUX.3 Klein (GGUF + Qwen3-VL-4B + automatic prompt upsampling, 1–10 edit references); DreamLite Mobile (mobile UNet, 4–8 steps, exactly 1 edit reference); single-image edit stays compatible and variations run 1–4 per UI request
- Video — Wan 2.1 T2V 1.3B (480p, 81 frames default)
- Audio — ACE-Step 1.5 XL Turbo with optional BPM (30–300), key/scale (C major through B minor), time signature (2/4, 3/4, 4/4, 6/8), vocal language (19 original codes), songwriting guide examples, and 10–240 s durations
- Upscale — Kandinsky ImageSR 2.0 (1×, 2×, 4×) with creativity 0–8
- Server-backed jobs and artifacts: `SubmitJob`, `WatchJob`, `CancelJob`, `ListJobs`, `GetJob`, `DeleteJob`, `DeleteFinishedJobs`; jobs survive daemon restarts and are listed with `ui`, `mcp`, or `api` source labels
- UI Library backed by the server job list: jobs from all clients, active/queued status and cancel, reload reattach, Delete, Clear history, Reuse, Copy image, Copy link (`?job=<id>`), compare (wipe/side-by-side/single), favorites, filters/search, and labeled showcase examples
- Remote access: authenticated Connect RPCs and built-in MCP at `/mcp` over Tailscale Serve HTTPS; non-loopback binds require `auth_token`
- Auth: optional bearer token (or `localdiff_token` cookie) protects Connect, `/mcp`, and `/media`; signed short-lived `/media` URLs work for media elements
- Zero telemetry: no analytics, no external requests, no database; job history and artifacts live only under the local `data_dir`

## Architecture

```
Browser / MCP client / Connect client
   │  Connect RPC over HTTPS/Tailscale; MCP JSON-RPC at /mcp;
   │  artifacts from /media/{job_id}/{file}
   ▼
localdiff (Rust, actix-web)
   ├─ embedded UI assets (rust-embed)
   ├─ /localdiff.v1/* reverse proxy → internal connectrpc server
   ├─ POST /mcp stateless Streamable HTTP JSON-RPC MCP handler
   ├─ /media signed artifact serving
   ├─ ractor supervision tree
   │    ├─ ModelSupervisor → ModelProcess actors (one per resident model)
   │    └─ JobSupervisor (FIFO queue, one active job, event broadcasters)
   └─ Python/uv runner children (newline-delimited JSON over stdio)
data/jobs/<job_id>/
   ├─ events.jsonl       snapshots/progress/finished events (rehydrated on restart)
   ├─ input_image_N.ext  stored reference images for edit/upscale
   └─ output.*           generated artifact
```

- **Server:** Rust, `actix-web`, `connectrpc`, `ractor`, `rust-embed`
- **UI:** embedded HTML/CSS/JS shell, Connect-Web adapter to the generated client; server-backed Library and records
- **Runners:** Python 3.12 via `uv` (diffusers/MLX), one process per loaded model, killed to unload
- **Defaults:** bind `127.0.0.1:7564`, queue depth 16, upload limit 16 MB, `memory_budget_gb = 60`, one generation at a time
- **Job store:** no database; records are rehydrated from `events.jsonl` at startup; deleting a job removes its `data/jobs/<job_id>/` directory

## Requirements

- Apple Silicon Mac with Metal/MPS (target: M3 Ultra)
- Rust/cargo, Node/npm (UI build), `uv`, `ffmpeg`/`ffprobe`, `just` (optional task runner), `protoc`/`buf` only when regenerating proto clients
- ~108 GB free disk in the Hugging Face cache for all seven models (Qwen ~22.5 GB, Bonsai ~4 GB, FLUX.3 Klein ~32 GB including prompt upsampler, DreamLite ~5.1 GB, Wan ~29 GB, ACE-Step ~11 GB, Kandinsky ~4.4 GB) plus generated artifacts; resident models are bounded by `memory_budget_gb` (default 60 GB estimated)
- Modern browser with streaming `fetch` (Connect-Web), and any MCP client that supports Streamable HTTP with `Authorization` headers

## Getting started

The embedded UI lives in `ui/dist/`, which is gitignored. Build it before `cargo build` or `cargo test`; `build.rs` fails with instructions if it is missing.

```sh
just ui      # npm install (first time) + build ui/dist
just test    # cargo test against the fake runner
just run     # cargo run -- --config config/localdiff.toml
# → http://127.0.0.1:7564

# or without just:
npm --prefix ui install && npm --prefix ui run build
cargo test
cargo run -- --config config/localdiff.toml
```

`just fake` runs with `config/fake.toml`. `just --list` shows all recipes (`build`, `lint`, `fmt`, `gen`, `uv-sync`, `smoke`, `py-check`). Pass `--ui-dir ui/dist` to serve the assembled UI files from disk during development.

## Daemon lifecycle

`localdiff` manages its own background daemon on Linux and macOS (no systemd/launchd dependency):

```sh
localdiff serve            # foreground (default when no command is given)
localdiff start            # alias: localdiff daemon; starts detached background server
localdiff status           # prints running/stopped; exits 0 when running, 1 when stopped
localdiff restart
localdiff stop             # SIGTERM, waits for graceful shutdown, removes PID file
localdiff logs             # last 50 log lines
localdiff logs --lines 100 --follow
```

- PID file: `<data_dir>/localdiff.pid` (default `data/localdiff.pid`), held under an exclusive `flock` so duplicate daemons are rejected and stale PID files are recovered automatically.
- Log file: `<data_dir>/logs/localdiff.log`; runner stderr logs go to `<data_dir>/logs/<family>.log` and per-job events to `<data_dir>/jobs/<job_id>/events.jsonl`.
- Tracing spans carry `job_id` and `model_key`; `events.jsonl` records every snapshot/progress/finished event for debugging and restart rehydration.
- `start` waits for `/healthz` to return 200 before reporting success and prints the PID and paths.
- `stop` sends SIGTERM, gives active HTTP streams a 5 s graceful close, then waits up to 45 s for the daemon (including actor/runner shutdown) before failing.
- `just start`, `just stop`, `just restart`, `just status`, `just logs`, and `just logs-follow` wrap the same commands for `config/localdiff.toml`.

### M3 commands (via `M3_ALIAS` / `M3_DIR` or `.envrc`)

```sh
just push              # git push rhcr main (hook updates /Volumes/4tbnvme/localdiff)
just deploy            # push + build on M3 + restart daemon
just m3-build          # build UI + binaries on the M3, no restart
just m3-start|m3-stop|m3-restart|m3-status
just m3-logs 100       # recent daemon log lines
just m3-logs-follow    # follow daemon log until Ctrl-C
just m3-shell          # SSH into the M3 checkout with Homebrew/cargo PATH
just tunnel            # ssh -N -L 7564:127.0.0.1:7564 <M3_ALIAS>
just smoke qwen-image  # runs remotely when M3_ALIAS/M3_HOST is set
just m3-smoke qwen-image  # SSH wrapper with prerequisite + free-disk checks
```

`scripts/m3.sh` and `scripts/m3-smoke.sh` load `.envrc` when `M3_HOST`/`M3_ALIAS` is unset and prepend Homebrew/cargo/local PATH on the remote side. `scripts/m3-smoke.sh` checks `uv`, `ffmpeg`/`ffprobe`, `cargo`, `node`/`npm`, and at least `M3_MIN_FREE_GB` (default 10 GiB) on the M3 before running `scripts/smoke.sh`. Set `LOCALDIFF_REMOTE=1` to force `just smoke` to run locally despite `.envrc`.

Proto changes: `npm --prefix ui run gen` regenerates the TypeScript Connect client in `ui/src/client/`; Rust codegen runs automatically in `build.rs`.

## Remote access (Tailscale Serve + auth)

### Auth and non-loopback guard

Configure a single shared bearer token under `[server]` in `config/localdiff.toml`:

```toml
[server]
bind = "127.0.0.1:7564"
auth_token = "replace-with-a-long-random-token"
```

Rules enforced by the server at startup (`Config::validate_bind_auth()`):

- Loopback binds (`127.0.0.1`, `::1`, `localhost`) work without a token for local-only use.
- Any non-loopback bind (`0.0.0.0`, `[::]`, a LAN/Tailscale IP such as `100.107.0.4`, or a hostname) is rejected with a clear configuration error unless `auth_token` is set to a non-empty value. Whitespace does not count.
- Set `auth_token` before exposing the server over Tailscale Serve too; Tailscale Serve proxies to `127.0.0.1`, so bind stays loopback while tailnet HTTPS still needs bearer auth.
- `/healthz` and the embedded UI assets remain open so the browser can load and prompt for the token. Connect RPCs, `/mcp`, and `/media` require credentials.
- Connect and `/mcp` accept `Authorization: Bearer <token>` or the `localdiff_token` cookie; `/media` also accepts a signed `?token=<expires>.<hmac>` URL (15-minute expiry). Token comparison is constant-time and signatures are HMAC-SHA256 bound to the job/file path and expiry. `/mcp` returns the same 401 JSON as Connect when unauthenticated.
- The UI prompts once for the token, stores it in `localStorage` (`localdiff:token`), attaches it as a bearer header to Connect calls, and sets the `localdiff_token` cookie for media elements.

### Publish over Tailscale Serve

Keep localdiff on loopback and publish it on your tailnet with HTTPS:

```sh
# on the Mac running localdiff, with auth_token configured
just build
just start
tailscale serve --bg 7564
# caffeinate -i -w "$(cat data/localdiff.pid)" &   # keep the Mac awake

# check from the laptop / another tailnet machine
curl -fsS "https://<machine>.<tailnet>.ts.net/healthz"
```

`tailscale serve --bg 7564` terminates HTTPS and proxies to `127.0.0.1:7564`; no CORS is enabled because the UI and APIs share the origin. If you instead bind a non-loopback address directly, `auth_token` is mandatory and startup fails without it.

### Remote Connect API example

Connect JSON endpoints live under `/localdiff.v1/<Service>/<Method>`. Send `Content-Type: application/json` with the bearer header; request/response fields use lowerCamelCase proto JSON names and mode values are uppercase enum names (`IMAGE`, `EDIT`, `VIDEO`, `AUDIO`, `UPSCALE`):

```sh
export LOCALDIFF_URL="https://<machine>.<tailnet>.ts.net"
export LOCALDIFF_TOKEN="replace-with-a-long-random-token"

# List configured models (also works with the generated Connect clients in UI/smoke)
curl -sS "$LOCALDIFF_URL/localdiff.v1.Models/ListModels" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{}'

# Submit a job
curl -sS "$LOCALDIFF_URL/localdiff.v1.Jobs/SubmitJob" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" \
  -d '{"spec":{"modelKey":"qwen-image-2.1-turbo","mode":"IMAGE","prompt":"a red apple on a wooden table, natural light","source":"api"}}'
# → {"jobId":"<uuid>"}

# List / inspect / delete finished jobs
curl -sS "$LOCALDIFF_URL/localdiff.v1.Jobs/ListJobs" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" -d '{}'
curl -sS "$LOCALDIFF_URL/localdiff.v1.Jobs/GetJob" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" -d '{"jobId":"<uuid>"}'
curl -sS "$LOCALDIFF_URL/localdiff.v1.Jobs/DeleteJob" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" -d '{"jobId":"<uuid>"}'
curl -sS "$LOCALDIFF_URL/localdiff.v1.Jobs/DeleteFinishedJobs" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" -d '{}'
```

`WatchJob` is a server-streaming RPC; use the generated Connect client (`ui/src/adapter.js` or `localdiff-smoke`) for streaming snapshots/progress/finished events. `PrepareModel` is also server-streaming; `UnloadModel` is unary.

Jobs RPCs:

- `SubmitJob` accepts a `JobSpec` (`modelKey`, `mode`, `prompt`, `negativePrompt`, `width`, `height`, `steps`, `seed`, `cfg`, `lora`, `loraScale`, `lyrics`, `durationS`, `frames`, legacy single `inputImage`, repeated `inputImages`, `upscaleFactor`, `creativity`, ACE `bpm`/`keyscale`/`timesignature`/`vocalLanguage`, and `source` `ui`|`mcp`|`api`, default `api`). Edit requires at least one image; upscale requires exactly one; total input image bytes are checked against `max_upload_mb` (16 MB default). `inputImage` and `inputImages` cannot be combined.
- `WatchJob` streams `JobEvent`s (`snapshot`, `progress`, `finished`) for a job id. `CancelJob` cancels a queued/active job.
- `ListJobs` returns newest-first `JobSummary` records with id, model key, mode, status, source (`ui`/`mcp`/`api`), timestamps, artifact metadata, input artifacts, error, and progress. `GetJob` returns one summary by id.
- `DeleteJob` removes a finished job record and deletes its `data/jobs/<job_id>/` files. Deleting a queued/active job returns `FAILED_PRECONDITION`; an unknown id returns `NOT_FOUND`. `DeleteFinishedJobs` deletes all finished jobs/artifacts, leaves queued/active jobs running, and reports any partial failures in its message.
- Jobs remain listed after a daemon restart by rehydrating `events.jsonl`; legacy snapshots default source to `api` and derive timestamps from file mtimes.

### MCP server at `/mcp`

localdiff serves a built-in, stateless MCP Streamable HTTP endpoint at the same origin (`https://<host>/mcp`). It is POST-only (`GET`/`DELETE` return `405` with `Allow: POST`), uses the same bearer/cookie auth as Connect, has no CORS headers, and supports JSON responses with single-event SSE fallback when the client only accepts `text/event-stream`. Supported protocol versions are `2025-03-26` and `2025-06-18` (default); JSON-RPC batches and notifications are supported.

Point any MCP client at the URL with:

```
URL: https://<machine>.<tailnet>.ts.net/mcp
Headers:
  Authorization: Bearer <token>
  Content-Type: application/json
  Accept: application/json, text/event-stream
```

Example with curl:

```sh
curl -sS -X POST "https://<machine>.<tailnet>.ts.net/mcp" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'

curl -sS -X POST "https://<machine>.<tailnet>.ts.net/mcp" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"generate_image","arguments":{"prompt":"a red apple on a wooden table, natural light","variations":1}}}'
```

Tools:

- `list_models` (includes modes, `default_modes`, `max_input_images`, parameter bounds, estimated size, and load state), `prepare_model` (`model_key`, optional `timeout_seconds`), `unload_model` (`model_key`)
- `generate_image` (`prompt`, optional `model_key`, `negative_prompt`, `width`, `height`, `steps`, `seed`, `cfg`, `lora`, `lora_scale`, `variations`, `async`, `timeout_seconds`)
- `edit_image` (`prompt`, `images` array of base64/data-URL strings; same optional generation fields, `variations` 1–4)
- `generate_video` (`prompt`; optional dimensions/frames/steps/seed/cfg/lora/etc., `async`, `timeout_seconds`)
- `generate_audio` (`prompt`, optional `lyrics`, `duration_s`, `bpm`, `keyscale`, `timesignature`, `vocal_language`, `steps`, `seed`, `async`, `timeout_seconds`)
- `upscale_image` (`image` base64/data URL, optional `upscale_factor` 1/2/4, `creativity`, `prompt`, `async`, `timeout_seconds`)
- `get_job` (`job_id`), `list_jobs` (optional `limit`), `cancel_job` (`job_id`)

Semantics and limits:

- Generation tools wait for completion by default and return JSON in the MCP text content with `job_id`, `model_key`, `mode`, `status`, `source` (`"mcp"`), timestamps, `seed`, `spec`, `artifact_path`, `artifact_url`, `mime_type`, `width`, `height`, `duration_s`, `bytes`, `artifact`, and `input_artifacts` when present. Single-image results include a `results` self-array.
- `async: true` returns immediately with `job_ids` (and `job_id` for one job) so you can use `get_job`/`cancel_job`; the default wait timeout is 1800 s (max 24 h).
- `variations` is 1–4 for image/edit only; each variation is a separate job with its own seed (fixed `seed + index` when a seed is supplied, otherwise distinct random seeds) and appears individually in the UI Library. Multi-variation responses return `job_ids` and `results`.
- Image inputs must be base64 or data URLs; remote `http(s)://` image URLs are rejected and never fetched. Total decoded image bytes are capped at `max_upload_mb` (16 MB default); the `/mcp` request payload limit is `2 × max_upload_mb + 2 MiB`.
- If `model_key` is omitted, the configured default model for the mode (`default_for` / `ListModels.default_modes`) is used, falling back to the first configured model supporting the mode; invalid models/params/modes and reference counts above a model's limit return clear tool errors (`isError: true` in the MCP result).
- `artifact_path` is the path on the server (on the M3, a server-local path). Remote callers should download from `artifact_url`, which is a fresh signed `/media/{job_id}/{file}` URL relative to the server origin (valid 15 minutes; List/Get refresh it). Jobs are visible in the UI Library and remain server-backed until deleted or cleared.

## Server-backed jobs, Library, and Clear history

- Every generation from the UI (`source: "ui"`), MCP (`source: "mcp"`), or another Connect client (`source: "api"`, default) is a server job under `data/jobs/<job_id>/`. Job history and artifacts exist only under the local `data_dir`; there is no database, telemetry, analytics, or external history.
- The UI Library lists all jobs from `ListJobs` (newest first) with status and source labels, plus labeled showcase examples. It polls every 2 s while visible and refreshes after mutations.
- Active/queued jobs show their status and a Cancel button; reloading the page while a job is active reopens its pending record view and reattaches to `WatchJob`. Active jobs from other clients can also be cancelled from the Library.
- Selecting a finished record opens its record view with Download, Reuse, Copy image (for images), Copy link (`?job=<job_id>`), Delete, and compare views (single, side-by-side, wipe) when stored input artifacts exist. Reuse restores the full spec and stored input references for edit/upscale.
- **Clear history** (header button on every view + Library trash button) asks once for confirmation, then calls `DeleteFinishedJobs` to delete all finished server job records and their artifact files — including remote/MCP jobs — while leaving active/queued jobs running. It also clears browser prompt history, favorites (`localdiff:favorites`), and legacy `localdiff:history`; it reports `No history to clear` when nothing finished exists. Delete removes one finished job and its directory; active/queued jobs must be cancelled first.
- Favorites are browser-local (`localdiff:favorites`) keyed by job id and survive reload; Library filters are All, Images, Video, Audio, Yours, and Favorites, with search across prompt, lyrics, and model. Showcase examples (16 image/video/audio/edit assets) are labeled `Example`, support previews, `Use settings`, and `Try example`, never create server jobs, and stay visible after Clear history while excluded from `Yours`.
- Variations in the UI (Settings → Count 1–4) run separate server jobs with distinct seeds and appear as individual Library records. Multi-image edit accepts multiple numbered references up to the 16 MB budget; single-image edit remains compatible. ACE fields are in Settings and the song guide fills prompt/lyrics/duration/BPM/key/time signature/language.

## Testing

`cargo test` (or `just test`) runs the Rust unit, HTTP, Connect proxy, auth, actor, job, and MCP tests against the checked-in fake runner (`src/bin/fake_runner.rs`); no GPU, Python, or models are needed. Fake runner scenarios live in its `--scenario` flag: `normal`, `slow`, `crash`, `crash-once`, `loadfail`, `hang`, `error`, `evil`, `tiny-png`. `tests/auth.rs` covers unauthenticated/bad-token rejection, bearer/cookie auth, signed media URLs, tampering, and expiry; `tests/jobs.rs` covers job lifecycle, restart rehydration, multi-image inputs, ACE validation, delete/clear semantics; `tests/mcp.rs` covers `/mcp` auth, handshake/tools, wait/async, variations, multi-image limits, and SSE fallback. `just lint` runs `cargo fmt --check`, `cargo clippy --all-targets`, and `buf lint`; `just py-check` compile-checks the Python workers.

## Python workers

Workers live in `workers/`. The shared image/edit/video/audio/upscale workers use the repo-level `pyproject.toml` + `uv.lock` (Python 3.12) via `uv run workers/<family>.py`. Bonsai and DreamLite use isolated locked `uv` projects because their dependency constraints differ: `workers/bonsai-env/` (PrismML `image-studio` Apache-2.0, `mflux-prism` MIT, stock PyPI `mlx==0.31.2` override; ~1.1 GB venv) and `workers/dreamlite-env/` (`diffusers==0.39.0`, `transformers==4.57.3`, `huggingface-hub<1.0`, `torch>=2.6`, `torchvision>=0.21`; ~782 MB venv). `diffusers 0.39.0` is the first release with `DreamLiteMobilePipeline`; diffusers ≥0.41 requires `huggingface_hub>=1.32`, conflicting with the required `transformers==4.57.3` pin (`transformers 5.x` causes block artifacts per the model card). Pre-sync isolated envs on a new machine with `uv sync --project workers/bonsai-env --locked` and `uv sync --project workers/dreamlite-env --locked`; `uv run --project` will create/sync on first use.

- `workers/common.py`: JSONL loop (`load` -> `ready`, `generate` -> `progress`/`result`, `shutdown`), HF download progress as `load_progress` events (including a `huggingface_hub<1.0` legacy progress-bar fallback used by the DreamLite env), stderr logging.
- `workers/qwen_image.py`: Qwen-Image 2.1 Turbo GGUF (`Q4_K_M`) + base Qwen3-VL text encoder/VAE + DMD2 Lightning v1.5 LoRA; `image` and `edit` modes; 2-step default with sigmas `[1.0, 0.5]`; 512x512 default, 32 px alignment; edit accepts one or more ordered reference images (up to the shared upload budget) and writes `output.png`.
- `workers/bonsai.py`: Bonsai Image 4B (`prism-ml/bonsai-image-ternary-4B-mlx-2bit`, ternary 2-bit MLX transformer + 4-bit text encoder + VAE, plus `black-forest-labs/FLUX.2-small-decoder` pre-warm); `image` only, fixed 4 steps at guidance 1.0, 1024×1024 default (32-px alignment 256–2048, seed), no CFG/negative prompt. Loads progress parts `denoiser`/`text_encoder`/`vae`/`small_decoder`; writes `output.png`.
- `workers/flux3.py`: FLUX.3 Klein (`unsloth/flux-3-image-klein-GGUF` `UD-Q4_K_XL` transformer + `unsloth/flux-3-image-klein` Qwen3-VL-4B text encoder/VAE + `black-forest-labs/flux-3-image-klein-pup` automatic prompt upsampler); `image` and `edit` (1–10 references; multi-ref each side ≥16 px), fixed 16 steps, no CFG, 1024×1024 default (32-px alignment 256–2048, seed). Loads GGUF as bf16 with a local dtype override and `local_files_only` snapshots; reports `denoiser`/`text_encoder`/`vae`/`prompt_upsampler` load progress and denoise steps; writes `output.png`.
- `workers/dreamlite.py`: DreamLite Mobile (`carlofkl/DreamLite-mobile`, text encoder + mobile UNet + AutoencoderTiny) with a compatibility shim mapping `dreamlite.models.unets.unet_2d_condition_mobile` to `diffusers.models.unets.unet_dreamlite`; `image` and single-reference `edit` (exactly 1 ref), steps clamped 4–8 (default 4), no CFG, 1024×1024 default (32-px alignment 256–2048, seed), UNet forward-hook denoise progress and `text_encoder`/`denoise`/`vae` stages; writes `output.png`.
- `workers/wan.py`: Wan 2.1 T2V-1.3B (`Wan-AI/Wan2.1-T2V-1.3B-Diffusers`, UMT5-XXL + 1.3B DiT + Wan VAE); `video` mode; 81 frames at 16 fps default, 832x480 (480p flow shift 3.0), 30 steps and CFG 5 defaults; writes H.264/yuv420p `output.mp4` via `imageio`/ffmpeg. `workers/common.py` adds `write_mp4`.
- `workers/ace_step.py`: ACE-Step 1.5 XL Turbo (`ACE-Music/acestep-v15-xl-turbo-diffusers`, 5B turbo DiT + Qwen3 text encoder + condition encoder + 48 kHz stereo VAE); `audio` mode with prompt, lyrics, duration, and optional BPM/key/time signature/vocal language; 8 steps (1–20) and 120 s (2 min) defaults, 10–240 s bounds; emits `condition_encoder`, `text_encoder`, `denoise`, and `vae` progress and writes 192 kbps stereo MP3 `output.mp3` via ffmpeg (`common.write_mp3`). Multi-shard downloads share `common.download_weight_files` for aggregate per-part progress.
- `workers/kandinsky.py`: Kandinsky ImageSR 2.0 (`kandinskylab/Kandinsky-ImageSR-2.0-GGUF`, Q8_0 transformer + FLUX VAE); `upscale` mode with factor 1/2/4, creativity 0–8, overlap 0.25; one-step tiled pipeline on MPS/CPU, emits tiled `denoise` progress (`vae_encoder` → tiles → `vae`), and writes `output.png` with dimensions input × factor. Uses the vendored MIT-licensed `workers/kandinsky_image_sr/` pipeline (from the repo's 1.1.1 wheel) adapted to run the baked BF16 transformer on MPS/CPU and report per-tile progress.
- `src/bin/localdiff-smoke.rs`: generated Connect client smoke tool that runs `PrepareModel`, `SubmitJob`, `WatchJob`, and downloads/validates the artifact. Supports repeated `--image` (single-image edit stays compatible; multiple become `inputImages`), ACE `--bpm`/`--keyscale`/`--timesignature`/`--language`, plus steps/width/height/frames/lyrics/duration/upscale/creativity/seed/cfg.

On the M3:

```sh
uv sync
uv sync --project workers/bonsai-env --locked
uv sync --project workers/dreamlite-env --locked
just smoke qwen-image     # or: scripts/smoke.sh qwen-image
just smoke qwen-edit      # uses ui/assets/qwen-claymation.webp by default
just m3-smoke qwen-edit --image ui/assets/qwen-claymation.webp --image ui/assets/flux-kyoto.webp
just smoke bonsai --width 512 --height 512
just smoke flux3-image --width 512 --height 512
just smoke flux3-edit --width 512 --height 512  # defaults to ui/assets/icy-bonsai.webp
just smoke flux3-edit --width 512 --height 512 --image ui/assets/icy-bonsai.webp --image ui/assets/porcelain-bonsai.webp
just smoke dreamlite-image --width 512 --height 512
just smoke dreamlite-edit --width 512 --height 512  # defaults to ui/assets/icy-bonsai.webp
just smoke wan            # 81-frame 832x480 MP4; ffprobe validates H.264/yuv420p/frames
just smoke ace-step       # 10 s MP3 with sample lyrics; ffprobe validates stereo 48 kHz MP3 and duration > 0
BPM=120 KEYSCALE="D major" TIMESIGNATURE=3/4 LANGUAGE=es just m3-smoke ace-step
just smoke ace-step --bpm 120 --keyscale "D major" --timesignature 3/4 --language es
just smoke kandinsky      # 2x upscale of ui/assets/flux-kyoto.webp (512→1024); ffprobe checks input×factor dimensions
UPSCALE_FACTOR=1 just smoke kandinsky  # 1x sharpen path, same dimensions
# from another machine over SSH (M3_ALIAS/M3_DIR also work; .envrc exports those):
M3_HOST=<ssh-alias> M3_DIR=<repo-path> just smoke qwen-edit
just m3-smoke qwen-image  # wrapper that checks M3 prerequisites and free disk first
LOCALDIFF_TOKEN=<token> just smoke qwen-image  # when server auth_token is enabled
```

`scripts/m3-smoke.sh <family>` runs `scripts/smoke.sh <family>` over SSH on the M3 after checking `uv`, `ffmpeg`/`ffprobe`, `cargo`, `node`/`npm`, and free disk. `scripts/smoke.sh` and `scripts/m3-smoke.sh` forward all options, including repeated `--image` arguments, `--width`/`--height`, and the ACE env vars `BPM`, `KEYSCALE`, `TIMESIGNATURE`, `LANGUAGE` (the smoke client also accepts `--bpm`, `--keyscale`, `--timesignature`, `--language` directly). The smoke client accepts `--token` or `LOCALDIFF_TOKEN` for Connect auth and downloads the returned signed artifact URL.

`scripts/smoke.sh` starts `target/debug/localdiff` on `127.0.0.1:7564` if no healthy server is already running, and saves outputs under `data/smoke/`. First load downloads into the Hugging Face cache (`HF_HOME`): Qwen ~22.5 GB, Bonsai ~4 GB, FLUX.3 Klein ~32 GB, DreamLite ~5.1 GB, Wan ~29 GB, ACE-Step ~11 GB, and Kandinsky ~4.4 GB. New-family smokes (`bonsai`, `flux3-image`, `flux3-edit`, `dreamlite-image`, `dreamlite-edit`) default to model-appropriate prompts and 1024×1024 unless `--width`/`--height` are supplied, and `scripts/smoke.sh` validates their PNGs with `ffprobe`: positive dimensions, 256–2048 px, multiples of 32, and matching requested dimensions when supplied. FLUX.3 edit accepts repeated `--image` args (up to the 10-reference limit); DreamLite edit uses exactly one reference (2 references are rejected before generation). For a quick short Wan test, pass `EXPECT_FRAMES=17 just smoke wan --frames 17`; default validation expects 81 frames. ACE-Step smoke defaults to a 10 s clip and sample lyrics; override with `DURATION=30`, ACE env vars, or extra `--duration`/`--lyrics`/`--bpm`/`--keyscale`/`--timesignature`/`--language` args. Kandinsky smoke defaults to 2x on `ui/assets/flux-kyoto.webp`; set `IMAGE=...` or pass `--image <path>`, `UPSCALE_FACTOR=1|2|4`, or `CREATIVITY=0..8` to vary it (factor must match the validation setting when using env vars). Use `SMOKE_PROMPT="..."` to override the built-in prompt for image/video/audio smoke tests.

## UI adapter

- `ui/src/adapter.js` wraps the generated `Models` and `Jobs` Connect clients (`check`, `isReady`, `prepare`, `run`, `unload`, `cancel`, `onModel`, `listJobs`, `getJob`, `deleteJob`, `deleteFinishedJobs`, `watchJob`).
- `ui/src/app.js` drives the existing markup/CSS from server metadata: `ListModels` fills the model picker, modes/tasks, parameter bounds, `default_modes`, and `max_input_images`; unsupported modes/models are hidden and model rows show notes/logos (Bonsai prism, FLUX.3 bfl, DreamLite). A saved model is preferred only when it supports the mode; otherwise the configured default for the mode is selected, then the first supporting model. Reference images are resized to ≤2048 px (and kept under the 16 MB upload budget) in the browser before upload; edit accepts multiple numbered references, `max_input_images` caps additions with a toast and disables Generate with a notice when existing references exceed the model limit, and upscale stays at exactly one.
- Generation submits a job (`source: "ui"`), watches `JobEvent`s, and renders server stage/step/fraction plus a denoise-step ETA. Results use `/media/{job_id}/{file}` URLs (signed when `auth_token` is enabled) with server-backed Library, active-job reattach, compare views, favorites, copy image/link, and Reuse.
- The UI has no telemetry, analytics, or external requests: the shell, scripts, styles, and assets are all served by this server. Job history and artifacts live on the server under `data_dir`; browser `localStorage` holds only the auth token (`localdiff:token`), settings, prompt history, favorites (`localdiff:favorites`), and legacy history cleanup. Clear history is available on every view (header button + Library trash button) and removes finished server jobs/artifacts after confirmation.
- Auth: on `UNAUTHENTICATED`, the UI prompts once with `window.prompt`, stores the token in `localStorage` under `localdiff:token`, attaches `Authorization: Bearer <token>` to Connect-Web calls, and sets the `localdiff_token` cookie so `<img>`/`<video>`/`<audio>` media and older history URLs keep working. Media artifact URLs returned by the server include an HMAC-signed expiry; bearer or cookie auth is also accepted on `/media`.

## Configuration

`config/localdiff.toml` holds server settings (bind, data dir, max queue, upload limit, memory budget) and per-model entries (label, modes, runner command, checkpoint, quant, LoRA, estimated size, parameter bounds). All seven configured models are enabled and advertised through `ListModels` and job validation. `default_for` sets per-mode defaults (`Qwen-Image 2.1 Turbo` is the approved default for `image` and `edit` after the keep-all M3 quality gate) exposed as `default_modes`; `max_input_images` caps edit references (`FLUX.3 Klein` 10, `DreamLite Mobile` 1; Qwen remains unrestricted and upscale stays exactly 1). Qwen exposes `steps` (default 2, 1–50), `cfg` (default 4), `width`/`height` (default 512, 256–2048, step 32), `seed`, and `lora_scale` (0–2), and edit accepts repeated `input_images`. Bonsai exposes `width`/`height` (1024×1024 default, 256–2048, step 32) and `seed` only, with fixed 4 steps and no `cfg`/negative controls; `image` only. FLUX.3 exposes `width`/`height` (1024×1024 default, 256–2048, step 32) and `seed`, with fixed 16 steps, automatic prompt upsampling, no `cfg`/negative controls, and `max_input_images = 10`. DreamLite exposes `steps` (4 default, 4–8), `width`/`height` (1024×1024 default, 256–2048, step 32), and `seed`, with no `cfg`/negative controls and `max_input_images = 1`. Wan exposes `steps` (30, 1–50), `frames` (81, 17–81, step 16), `width`/`height` (832×480 default, 256–1280, step 16), `cfg` (5), and `seed`. ACE-Step exposes `steps` (8, 1–20), `duration_s` (120 s default, 10–240), and `seed`; lyrics come from the job spec, and optional `bpm` (30–300), `keyscale` (24 major/minor keys from C major through B minor), `timesignature` (`2/4`, `3/4`, `4/4`, `6/8`), and `vocal_language` (19 original codes: en, es, fr, de, it, pt, zh, ja, ko, hi, bn, ar, tr, th, vi, sv, nl, pl, he) stay auto when unset. Kandinsky exposes `upscale_factor` (2 default; only exact 1, 2, or 4 accepted) and `creativity` (4 default, 0–8); overlap is fixed at 0.25 in the worker. Setting `auth_token` (under `[server]`, commented in the checked-in config) enables auth for Connect, `/mcp`, and `/media`: Connect/MCP require `Authorization: Bearer <token>` or a `localdiff_token` cookie (`UNAUTHENTICATED`/401 otherwise); `/media` accepts bearer, cookie, or `?token=<expires>.<hmac>` signed URLs generated in job artifacts with a 15-minute expiry; token comparison is constant-time and signatures are HMAC-SHA256 bound to the job/file path and expiry. `/healthz` and the embedded UI assets stay open so the browser can load and prompt for the token. A non-loopback `bind` without a non-empty `auth_token` is rejected at startup; leave auth unset only for loopback-only local use.

## Model licenses and weight policy

localdiff's own code and worker adapters are MIT-licensed. Model weights are downloaded from Hugging Face into the local cache and are not bundled; all outputs are local and are not published by the project. Model weights and generated outputs must not be committed or redistributed.

- **Bonsai Image 4B** (`prism-ml/bonsai-image-ternary-4B-mlx-2bit`): Apache-2.0. Pinned upstream runtime packages in `workers/bonsai-env`: `prism-image-studio` Apache-2.0, `mflux-prism` MIT, stock MLX MIT.
- **FLUX.3 Klein** (`unsloth/flux-3-image-klein-GGUF` / `black-forest-labs/flux-3-image-klein`): FLUX Kommunity License (non-commercial; accepted for local private personal use). Prompt upsampler `black-forest-labs/flux-3-image-klein-pup`: Apache-2.0.
- **DreamLite Mobile** (`carlofkl/DreamLite-mobile`): CC BY-NC 4.0 (non-commercial; accepted for local private personal use).
- **Qwen-Image 2.1 Turbo**: upstream Qwen license (`qwen-research` / model card `other`); baseline, unchanged. Wan 2.1, ACE-Step 1.5 XL Turbo, and Kandinsky ImageSR 2.0 remain under their upstream repository licenses.
- MiniMax H3, `iris.c`, selectable variants, and LoRA exploration remain out of scope/deferred; no model weights or generated outputs are committed to the public repo.

## Deployment

### Prerequisites on the Mac/M3

- Apple Silicon Mac with Metal/MPS; Rust/cargo, Node/npm, `uv`, `ffmpeg` + `ffprobe`, and optionally `just` on PATH.
- Hugging Face access for the first load; model cache needs ~108 GB with all seven models (`HF_HOME`, default `~/.cache/huggingface`). Outputs/logs live under `data/` (default ~a few MB per job plus artifacts).
- Bonsai and DreamLite isolated environments are not built by `just deploy`; sync them on the M3 with `uv sync --project workers/bonsai-env --locked` and `uv sync --project workers/dreamlite-env --locked` (or let the first `uv run --project` sync them).
- `memory_budget_gb = 60` in `config/localdiff.toml` evicts idle models in LRU order using the configured `estimated_gb` values (FLUX.3 ~32 GB including the prompt upsampler, Bonsai 4 GB, DreamLite 5.1 GB, etc.); the M3 Ultra has enough RAM to hold several families at once.

### Deploy to the M3

Create a gitignored `.envrc` on the laptop (or export the variables):

```sh
export M3_ALIAS=rhcr
export M3_DIR="/Volumes/4tbnvme/localdiff"
```

```sh
just deploy                 # push main → build UI/bins on M3 → restart daemon
# first time on the M3 (via just m3-shell or SSH):
uv sync --project workers/bonsai-env --locked
uv sync --project workers/dreamlite-env --locked
just m3-status              # running PID / paths
just m3-logs 100            # tail localdiff.log
just m3-smoke qwen-image    # SSH prerequisite checks + smoke on M3
scripts/m3-smoke.sh wan     # same wrapper, family argument
```

`scripts/m3-smoke.sh` checks the remote repo directory, `uv`, `ffmpeg`/`ffprobe`, `cargo`, `node`/`npm`, and free disk (`M3_MIN_FREE_GB`, default 10 GiB) before invoking `scripts/smoke.sh`. Smoke outputs are written under `data/smoke/`. The full matrix is `qwen-image`, `qwen-edit` (including repeated `--image`), `bonsai`, `flux3-image`, `flux3-edit` (1–10 references), `dreamlite-image`, `dreamlite-edit` (1 reference; 2 rejected), `wan`, `ace-step` (including explicit ACE options), and `kandinsky` (plus `UPSCALE_FACTOR=1` for Kandinsky's 1× path).

### Run and expose over Tailscale

```sh
# foreground (good for a quick test; keep the Mac awake with caffeinate)
tailscale serve --bg 7564
caffeinate -i ./target/release/localdiff serve --config config/localdiff.toml

# or background daemon
just build
just start
tailscale serve --bg 7564
caffeinate -i -w "$(cat data/localdiff.pid)" &
```

`tailscale serve --bg 7564` publishes the local server at `https://<machine>.<tailnet>.ts.net/` to your tailnet; no CORS is enabled because the UI and API share the origin. Bind remains `127.0.0.1:7564` by default, so only Tailscale/localhost can reach it; configure `auth_token` before exposing over Tailscale Serve (non-loopback binds refuse to start without it).

### Verify remote access

```sh
export LOCALDIFF_URL="https://<machine>.<tailnet>.ts.net"
export LOCALDIFF_TOKEN="replace-with-a-long-random-token"

curl -fsS "$LOCALDIFF_URL/healthz"
curl -sS "$LOCALDIFF_URL/localdiff.v1.Models/ListModels" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" -d '{}'
curl -sS -X POST "$LOCALDIFF_URL/mcp" \
  -H "Authorization: Bearer $LOCALDIFF_TOKEN" \
  -H "Content-Type: application/json" \
  -H "Accept: application/json, text/event-stream" \
  -d '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2025-06-18","capabilities":{},"clientInfo":{"name":"curl","version":"1"}}}'
```

Unauthenticated Connect, `/mcp`, and `/media` requests should be rejected; `/healthz` and the embedded UI stay open. Confirm per-family smoke outputs and worker logs on the M3 (`data/smoke/`, `data/logs/`).

### Logs and debugging

- `data/logs/localdiff.log` — daemon stdout/stderr; tracing spans include `job_id` and `model_key`.
- `data/logs/<family>.log` — runner stderr (model load/runtime errors).
- `data/jobs/<job_id>/events.jsonl` — job snapshots, progress, and finished events; artifacts and stored input images live beside it and survive daemon restarts.

## Repository layout

| Path | Purpose |
|---|---|
| `ui/` | Frontend shell (`index.html`, `style.css`, `assets/`), `src/app.js` UI, `src/adapter.js` Connect adapter, `src/song-examples.js`, and generated client in `src/client/`; `npm run build` assembles `ui/dist/` (embedded by the binary, gitignored) |
| `src/` | Rust server, Connect services, auth middleware (`src/api/auth.rs`), MCP handler (`src/api/mcp.rs`), actors, daemon lifecycle (`src/daemon.rs`), runner protocol |
| `proto/localdiff/v1/` | Connect RPC schema (`models.proto`, `jobs.proto`) |
| `workers/` | Python runner adapters (`common.py`, `qwen_image.py`, `bonsai.py`, `flux3.py`, `dreamlite.py`, `wan.py`, `ace_step.py`, `kandinsky.py`), isolated env projects (`bonsai-env/`, `dreamlite-env/`), and vendored `kandinsky_image_sr/` ImageSR pipeline (MIT) |
| `pyproject.toml`, `uv.lock` | Pinned Python 3.12 shared worker environment; isolated envs have their own `pyproject.toml`/`uv.lock` under `workers/bonsai-env/` and `workers/dreamlite-env/` |
| `config/` | Server and model configuration |
| `scripts/` | Smoke tests (`smoke.sh`), M3 helper (`m3.sh`), and M3 smoke wrapper (`m3-smoke.sh`) |
| `src/bin/localdiff-smoke.rs` | Connect smoke client (prepare/submit/watch/download, repeated image and ACE flags) |
| `justfile` | Task runner recipes (`just --list`) |
| `tests/` | Rust integration tests with the fake runner (`auth.rs`, `jobs.rs`, `daemon.rs`, `mcp.rs`, …) |

## Credits

UI and showcase assets are adapted from Hugging Face `diffusers.js`. `workers/kandinsky_image_sr/` is adapted from the MIT-licensed `kandinsky-image-sr` 1.1.1 wheel published in `kandinskylab/Kandinsky-ImageSR-2.0-GGUF` (license included in that directory). Model weights and licenses belong to their upstream repositories.
