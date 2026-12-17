# localdiff

A single-binary Rust server for localdiff that serves its embedded UI and runs image, image-edit, video, and music generation locally on Apple Silicon. The browser is a thin client; the Mac owns model weights, memory, and GPU work. The current UI starts from diffusers.js and will be replaced by a dedicated localdiff UI in a later goal.

**Status:** M4 complete (PR 10): the Rust server serves the embedded UI shell, `/healthz`, and Connect RPCs through actix on `127.0.0.1:7564`; the `ractor` tree manages supervised model processes and the FIFO job queue; all four model families run through their workers — Qwen-Image 2.1 Turbo (`workers/qwen_image.py`), Wan 2.1 T2V-1.3B (`workers/wan.py`), ACE-Step 1.5 XL Turbo (`workers/ace_step.py`), and Kandinsky ImageSR 2.0 (`workers/kandinsky.py`); optional bearer/cookie auth protects Connect and `/media` with HMAC-signed short-lived media URLs; and the browser adapter uses the generated Connect client for models, preparation, jobs, progress, and artifacts. The UI layout still starts from diffusers.js and will be replaced by a dedicated localdiff UI in a later goal.

## Features

- Image generation and edit — Qwen-Image 2.1 Turbo (GGUF + DMD2 Lightning LoRA)
- Video — Wan 2.1 T2V 1.3B (480p, 81 frames)
- Audio — ACE-Step 1.5 XL Turbo
- Upscale — Kandinsky ImageSR 2.0 (1×, 2×, 4×)
- Job queue with streamed progress, cancel, and reconnect after a browser disconnect
- Optional bearer-token auth; localhost/Tailscale-friendly binding

## Architecture

```
Browser (embedded UI + Connect-Web)
   │  Connect RPC over HTTPS/Tailscale; artifacts from /media/{job_id}/{file}
   ▼
localdiff (Rust, actix-web)
   ├─ embedded UI assets (rust-embed)
   ├─ /localdiff.v1/* reverse proxy → internal connectrpc server
   ├─ ractor supervision tree
   │    ├─ ModelSupervisor → ModelProcess actors (one per resident model)
   │    └─ JobSupervisor (FIFO queue, one active job, event broadcasters)
   └─ Python/uv runner children (newline-delimited JSON over stdio)
```

- **Server:** Rust, `actix-web`, `connectrpc`, `ractor`, `rust-embed`
- **UI:** starting from the diffusers.js frontend (kept for structure, engine adapter swapped to Connect-Web); dedicated localdiff UI planned later
- **Runners:** Python 3.12 via `uv` (diffusers/MLX), one process per loaded model, killed to unload
- **Defaults:** bind `127.0.0.1:7564`, queue depth 16, upload limit 16 MB, `memory_budget_gb = 60`, one generation at a time

## Requirements

- Apple Silicon Mac with Metal/MPS (target: M3 Ultra)
- Rust/cargo, Node/npm (UI build), `uv`, `ffmpeg`/`ffprobe`, `just` (optional task runner), `protoc`/`buf` only when regenerating proto clients
- ~67 GB free disk in the Hugging Face cache for the four model families (Qwen ~22.5 GB, Wan ~29 GB, ACE-Step ~11 GB, Kandinsky ~4.4 GB) plus generated artifacts; resident models are bounded by `memory_budget_gb` (default 60 GB estimated)
- Modern browser with streaming `fetch` (Connect-Web)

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
- Tracing spans carry `job_id` and `model_key`; `events.jsonl` records every snapshot/progress/finished event for debugging.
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

## Testing

`cargo test` (or `just test`) runs the Rust unit, HTTP, Connect proxy, auth, actor, and job tests against the checked-in fake runner (`src/bin/fake_runner.rs`); no GPU, Python, or models are needed. Fake runner scenarios live in its `--scenario` flag: `normal`, `slow`, `crash`, `crash-once`, `loadfail`, `hang`, `error`, `evil`. `tests/auth.rs` covers unauthenticated/bad-token rejection, bearer/cookie auth, signed media URLs, tampering, and expiry.

## Python workers

Workers live in `workers/` and are managed by the repo-level `pyproject.toml` + `uv.lock` (Python 3.12). All runner commands in `config/localdiff.toml` use `uv run workers/<family>.py`.

- `workers/common.py`: JSONL loop (`load` -> `ready`, `generate` -> `progress`/`result`, `shutdown`), HF download progress as `load_progress` events, stderr logging.
- `workers/qwen_image.py`: Qwen-Image 2.1 Turbo GGUF (`Q4_K_M`) + base Qwen3-VL text encoder/VAE + DMD2 Lightning v1.5 LoRA; `image` and `edit` modes; 2-step default with sigmas `[1.0, 0.5]`; 512x512 default, 32 px alignment; writes `output.png`.
- `workers/wan.py`: Wan 2.1 T2V-1.3B (`Wan-AI/Wan2.1-T2V-1.3B-Diffusers`, UMT5-XXL + 1.3B DiT + Wan VAE); `video` mode; 81 frames at 16 fps default, 832x480 (480p flow shift 3.0), 30 steps and CFG 5 defaults; writes H.264/yuv420p `output.mp4` via `imageio`/ffmpeg. `workers/common.py` adds `write_mp4`.
- `workers/ace_step.py`: ACE-Step 1.5 XL Turbo (`ACE-Music/acestep-v15-xl-turbo-diffusers`, 5B turbo DiT + Qwen3 text encoder + condition encoder + 48 kHz stereo VAE); `audio` mode with prompt, lyrics, and duration; 8 steps (1–20) and 120 s (2 min) defaults, 10–240 s bounds; emits `condition_encoder`, `text_encoder`, `denoise`, and `vae` progress and writes 192 kbps stereo MP3 `output.mp3` via ffmpeg (`common.write_mp3`). Multi-shard downloads share `common.download_weight_files` for aggregate per-part progress.
- `workers/kandinsky.py`: Kandinsky ImageSR 2.0 (`kandinskylab/Kandinsky-ImageSR-2.0-GGUF`, Q8_0 transformer + FLUX VAE); `upscale` mode with factor 1/2/4, creativity 0–8, overlap 0.25; one-step tiled pipeline on MPS/CPU, emits tiled `denoise` progress (`vae_encoder` → tiles → `vae`), and writes `output.png` with dimensions input × factor. Uses the vendored MIT-licensed `workers/kandinsky_image_sr/` pipeline (from the repo's 1.1.1 wheel) adapted to run the baked BF16 transformer on MPS/CPU and report per-tile progress.
- `src/bin/localdiff-smoke.rs`: generated Connect client smoke tool that runs `PrepareModel`, `SubmitJob`, `WatchJob`, and downloads/validates the artifact.

On the M3:

```sh
uv sync
just smoke qwen-image     # or: scripts/smoke.sh qwen-image
just smoke qwen-edit      # uses ui/assets/qwen-claymation.webp by default
just smoke wan            # 81-frame 832x480 MP4; ffprobe validates H.264/yuv420p/frames
just smoke ace-step       # 10 s MP3 with sample lyrics; ffprobe validates stereo 48 kHz MP3 and duration > 0
just smoke kandinsky      # 2x upscale of ui/assets/flux-kyoto.webp (512→1024); ffprobe checks input×factor dimensions
UPSCALE_FACTOR=1 just smoke kandinsky  # 1x sharpen path, same dimensions
# from another machine over SSH (M3_ALIAS/M3_DIR also work; .envrc exports those):
M3_HOST=<ssh-alias> M3_DIR=<repo-path> just smoke qwen-edit
just m3-smoke qwen-image  # wrapper that checks M3 prerequisites and free disk first
LOCALDIFF_TOKEN=<token> just smoke qwen-image  # when server auth_token is enabled
```
`scripts/m3-smoke.sh <family>` runs `scripts/smoke.sh <family>` over SSH on the M3 after checking `uv`, `ffmpeg`/`ffprobe`, `cargo`, `node`/`npm`, and free disk. The smoke client accepts `--token` or `LOCALDIFF_TOKEN` for Connect auth and downloads the returned signed artifact URL.

`scripts/smoke.sh` starts `target/debug/localdiff` on `127.0.0.1:7564` if no healthy server is already running, and saves outputs under `data/smoke/`. First load downloads ~22.5 GB (Qwen), ~29 GB (Wan), ~11 GB (ACE-Step), or ~4.4 GB (Kandinsky) into the Hugging Face cache (`HF_HOME`). For a quick short Wan test, pass `EXPECT_FRAMES=17 just smoke wan --frames 17`; default validation expects 81 frames. ACE-Step smoke defaults to a 10 s clip and sample lyrics; override with `DURATION=30` / `LYRICS=...` or extra `--duration`/`--lyrics` args. Kandinsky smoke defaults to 2x on `ui/assets/flux-kyoto.webp`; set `IMAGE=...`, `UPSCALE_FACTOR=1|2|4`, or `CREATIVITY=0..8` to vary it (factor must match the validation setting when using env vars). Use `SMOKE_PROMPT="..."` to override the built-in prompt for image/video/audio smoke tests.

## UI adapter

- `ui/src/adapter.js` wraps the generated `Models` and `Jobs` Connect clients (`check`, `isReady`, `prepare`, `run`, `unload`, `cancel`, `onModel`).
- `ui/src/app.js` drives the existing markup/CSS from server metadata: `ListModels` fills the model picker, modes/tasks, and parameter bounds; unsupported modes/models are hidden.
- Model preparation streams `PrepareModel` progress; generation submits a job, watches `JobEvent`s, and renders server stage/step/fraction plus a denoise-step ETA. Reference images are resized to ≤2048 px (and kept under the 16 MB upload budget) in the browser before upload.
- Results use `/media/{job_id}/{file}` URLs (signed when `auth_token` is enabled), with gallery/history and prompt history persisted in `localStorage`. The browser engine, IndexedDB weight cache/download screen, and WebCodecs MP4 muxer are gone.
- The UI has no telemetry, analytics, or external requests: the shell, scripts, styles, and assets are all served by this server. Generation history and prompt history stay in browser `localStorage` and can be cleared at any time with the header's **Clear history** button (available on every view) or the Library trash button.
- Auth: on `UNAUTHENTICATED`, the UI prompts once with `window.prompt`, stores the token in `localStorage` under `localdiff:token`, attaches `Authorization: Bearer <token>` to Connect-Web calls, and sets the `localdiff_token` cookie so `<img>`/`<video>`/`<audio>` media and older history URLs keep working. Media artifact URLs returned by the server include an HMAC-signed expiry; bearer or cookie auth is also accepted on `/media`.

## Configuration

`config/localdiff.toml` holds server settings (bind, data dir, max queue, upload limit, memory budget) and per-model entries (label, modes, runner command, checkpoint, quant, LoRA, estimated size, parameter bounds). All four model families are enabled and advertised through `ListModels` and job validation. Qwen exposes `steps` (default 2, 1–50), `cfg` (default 4), `width`/`height` (default 512, 256–2048, step 32), `seed`, and `lora_scale` (0–2). Wan exposes `steps` (30, 1–50), `frames` (81, 17–81, step 16), `width`/`height` (832×480 default, 256–1280, step 16), `cfg` (5), and `seed`. ACE-Step exposes `steps` (8, 1–20), `duration_s` (120 s default, 10–240), and `seed`; lyrics come from the job spec. Kandinsky exposes `upscale_factor` (2 default; only exact 1, 2, or 4 accepted) and `creativity` (4 default, 0–8); overlap is fixed at 0.25 in the worker. Setting `auth_token` (under `[server]`, commented in the checked-in config) enables optional auth: Connect calls require `Authorization: Bearer <token>` or a `localdiff_token` cookie (`UNAUTHENTICATED` otherwise); `/media` accepts bearer, cookie, or `?token=<expires>.<hmac>` signed URLs generated in job artifacts with a 15-minute expiry; token comparison is constant-time and signatures are HMAC-SHA256 bound to the job/file path and expiry. `/healthz` and the embedded UI assets stay open so the browser can load and prompt for the token. Leave `auth_token` unset for open localhost/Tailscale-only use.

## Deployment

### Prerequisites on the Mac/M3

- Apple Silicon Mac with Metal/MPS; Rust/cargo, Node/npm, `uv`, `ffmpeg` + `ffprobe`, and optionally `just` on PATH.
- Hugging Face access for the first load; model cache needs ~67 GB (`HF_HOME`, default `~/.cache/huggingface`). Outputs/logs live under `data/` (default ~a few MB per job plus artifacts).
- `memory_budget_gb = 60` in `config/localdiff.toml` evicts idle models in LRU order as needed; the M3 Ultra has enough RAM to hold several families at once.

### Run and expose over Tailscale

```sh
# foreground (good for a quick test; keep the Mac awake with caffeinate)
tailscale serve --bg 7564
caffeinate -i ./target/release/localdiff serve --config config/localdiff.toml

# or background daemon
just build
just start
tailscale serve --bg 7564
# keep the Mac awake while the daemon runs (PID file under data/)
caffeinate -i -w "$(cat data/localdiff.pid)" &
```

`tailscale serve --bg 7564` publishes the local server at `https://<machine>.<tailnet>.ts.net/` to your tailnet; no CORS is enabled because the UI and API share the origin. Bind remains `127.0.0.1:7564` by default, so only Tailscale/localhost can reach it.

### Optional auth token

Auth is off by default for localhost/Tailscale use. To require it, set under `[server]` in `config/localdiff.toml`:

```toml
auth_token = "replace-with-a-long-random-token"
```

Restart the server; the UI prompts once in the browser for the token, stores it in `localStorage` (`localdiff:token`), attaches it as a bearer header to Connect calls, and sets the `localdiff_token` cookie for media elements. Artifact URLs returned by the server are HMAC-signed and expire after 15 minutes; bearer/cookie auth also works on `/media`. For CLI/smoke use:

```sh
LOCALDIFF_TOKEN="replace-with-a-long-random-token" just smoke qwen-image
```

### Deploy to the M3

Create a gitignored `.envrc` on the laptop (or export the variables):

```sh
export M3_ALIAS=rhcr
export M3_DIR="/Volumes/4tbnvme/localdiff"
```

```sh
just deploy                 # push main → build UI/bins on M3 → restart daemon
just m3-status              # running PID / paths
just m3-logs 100            # tail localdiff.log
just m3-smoke qwen-image    # SSH prerequisite checks + smoke on M3
scripts/m3-smoke.sh wan     # same wrapper, family argument
```

`scripts/m3-smoke.sh` checks the remote repo directory, `uv`, `ffmpeg`/`ffprobe`, `cargo`, `node`/`npm`, and free disk (`M3_MIN_FREE_GB`, default 10 GiB) before invoking `scripts/smoke.sh`. Smoke outputs are written under `data/smoke/`. The full matrix is `qwen-image`, `qwen-edit`, `wan`, `ace-step`, `kandinsky` (plus `UPSCALE_FACTOR=1` for Kandinsky's 1× path).

### Logs and debugging

- `data/logs/localdiff.log` — daemon stdout/stderr; tracing spans include `job_id` and `model_key`.
- `data/logs/<family>.log` — runner stderr (model load/runtime errors).
- `data/jobs/<job_id>/events.jsonl` — job snapshots, progress, and finished events; artifacts live beside it and survive daemon restarts.

## Repository layout

| Path | Purpose |
|---|---|
| `ui/` | Frontend shell (`index.html`, `style.css`, `assets/`), `src/app.js` UI, `src/adapter.js` Connect adapter, and generated client in `src/client/`; `npm run build` assembles `ui/dist/` (embedded by the binary, gitignored) |
| `src/` | Rust server, Connect services, auth middleware (`src/api/auth.rs`), actors, daemon lifecycle (`src/daemon.rs`), runner protocol |
| `proto/localdiff/v1/` | Connect RPC schema |
| `workers/` | Python runner adapters (`common.py`, `qwen_image.py`, `wan.py`, `ace_step.py`, `kandinsky.py`) and vendored `kandinsky_image_sr/` ImageSR pipeline (MIT) |
| `pyproject.toml`, `uv.lock` | Pinned Python 3.12 worker environment |
| `config/` | Server and model configuration |
| `scripts/` | Smoke tests (`smoke.sh`), M3 helper (`m3.sh`), and M3 smoke wrapper (`m3-smoke.sh`) |
| `src/bin/localdiff-smoke.rs` | Connect smoke client (prepare/submit/watch/download) |
| `justfile` | Task runner recipes (`just --list`) |
| `tests/` | Rust integration tests with the fake runner (`auth.rs`, `jobs.rs`, `daemon.rs`, …) |

## Credits

UI and showcase assets are adapted from Hugging Face `diffusers.js`. `workers/kandinsky_image_sr/` is adapted from the MIT-licensed `kandinsky-image-sr` 1.1.1 wheel published in `kandinskylab/Kandinsky-ImageSR-2.0-GGUF` (license included in that directory). Model weights and licenses belong to their upstream repositories.
