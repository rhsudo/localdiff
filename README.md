# localdiff

A single-binary Rust server for localdiff that serves its embedded UI and runs image, image-edit, video, and music generation locally on Apple Silicon. The browser is a thin client; the Mac owns model weights, memory, and GPU work. The current UI starts from diffusers.js and will be replaced by a dedicated localdiff UI in a later goal.

**Status:** M3 complete (PR 9): the Rust server serves the embedded UI shell, `/healthz`, and Connect RPCs through actix on `127.0.0.1:7564`; the `ractor` tree manages supervised model processes and the FIFO job queue; all four model families run through their workers — Qwen-Image 2.1 Turbo (`workers/qwen_image.py`), Wan 2.1 T2V-1.3B (`workers/wan.py`), ACE-Step 1.5 XL Turbo (`workers/ace_step.py`), and Kandinsky ImageSR 2.0 (`workers/kandinsky.py`); and the browser adapter uses the generated Connect client for models, preparation, jobs, progress, and artifacts. M4 hardening (auth, logging, deployment docs) is next. The UI layout still starts from diffusers.js and will be replaced by a dedicated localdiff UI in a later goal.

## Features (planned)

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
- Rust, Node/npm (UI build), `uv`, `ffmpeg`, `just` (optional task runner)
- ~60–75 GB free disk for the four model families; ~15–30 GB resident while generating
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
- Log file: `<data_dir>/logs/localdiff.log`.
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
```

`scripts/m3.sh` loads `.envrc` when `M3_HOST`/`M3_ALIAS` is unset and prepends Homebrew/cargo/local PATH on the remote side. Set `LOCALDIFF_REMOTE=1` to force `just smoke` to run locally despite `.envrc`.

Proto changes: `npm --prefix ui run gen` regenerates the TypeScript Connect client in `ui/src/client/`; Rust codegen runs automatically in `build.rs`.

## Testing

`cargo test` (or `just test`) runs the Rust unit, HTTP, Connect proxy, actor, and job tests against the checked-in fake runner (`src/bin/fake_runner.rs`); no GPU, Python, or models are needed. Fake runner scenarios live in its `--scenario` flag: `normal`, `slow`, `crash`, `crash-once`, `loadfail`, `hang`, `error`, `evil`.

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
```

`scripts/smoke.sh` starts `target/debug/localdiff` on `127.0.0.1:7564` if no healthy server is already running, and saves outputs under `data/smoke/`. First load downloads ~22.5 GB (Qwen), ~29 GB (Wan), ~11 GB (ACE-Step), or ~4.4 GB (Kandinsky) into the Hugging Face cache (`HF_HOME`). For a quick short Wan test, pass `EXPECT_FRAMES=17 just smoke wan --frames 17`; default validation expects 81 frames. ACE-Step smoke defaults to a 10 s clip and sample lyrics; override with `DURATION=30` / `LYRICS=...` or extra `--duration`/`--lyrics` args. Kandinsky smoke defaults to 2x on `ui/assets/flux-kyoto.webp`; set `IMAGE=...`, `UPSCALE_FACTOR=1|2|4`, or `CREATIVITY=0..8` to vary it (factor must match the validation setting when using env vars).

## UI adapter

- `ui/src/adapter.js` wraps the generated `Models` and `Jobs` Connect clients (`check`, `isReady`, `prepare`, `run`, `unload`, `cancel`, `onModel`).
- `ui/src/app.js` drives the existing markup/CSS from server metadata: `ListModels` fills the model picker, modes/tasks, and parameter bounds; unsupported modes/models are hidden.
- Model preparation streams `PrepareModel` progress; generation submits a job, watches `JobEvent`s, and renders server stage/step/fraction plus a denoise-step ETA. Reference images are resized to ≤2048 px (and kept under the 16 MB upload budget) in the browser before upload.
- Results use `/media/{job_id}/{file}` URLs, with gallery/history and prompt history persisted in `localStorage`. The browser engine, IndexedDB weight cache/download screen, and WebCodecs MP4 muxer are gone.

## Configuration

`config/localdiff.toml` holds server settings (bind, data dir, max queue, upload limit, memory budget) and per-model entries (label, modes, runner command, checkpoint, quant, LoRA, estimated size, parameter bounds). All four model families are enabled and advertised through `ListModels` and job validation. Qwen exposes `steps` (default 2, 1–50), `cfg` (default 4), `width`/`height` (default 512, 256–2048, step 32), `seed`, and `lora_scale` (0–2). Wan exposes `steps` (30, 1–50), `frames` (81, 17–81, step 16), `width`/`height` (832×480 default, 256–1280, step 16), `cfg` (5), and `seed`. ACE-Step exposes `steps` (8, 1–20), `duration_s` (120 s default, 10–240), and `seed`; lyrics come from the job spec. Kandinsky exposes `upscale_factor` (2 default; only exact 1, 2, or 4 accepted) and `creativity` (4 default, 0–8); overlap is fixed at 0.25 in the worker. Setting `auth_token` turns on bearer-token auth for Connect calls and media URLs; leave it unset for localhost/Tailscale-only use.

## Deployment

Expose the Mac to your tailnet:

```sh
tailscale serve --bg 7564
caffeinate -i ./target/release/localdiff --config config/localdiff.toml
```

## Repository layout

| Path | Purpose |
|---|---|
| `ui/` | Frontend shell (`index.html`, `style.css`, `assets/`), `src/app.js` UI, `src/adapter.js` Connect adapter, and generated client in `src/client/`; `npm run build` assembles `ui/dist/` (embedded by the binary, gitignored) |
| `src/` | Rust server, Connect services, actors, daemon lifecycle (`src/daemon.rs`), runner protocol |
| `proto/localdiff/v1/` | Connect RPC schema |
| `workers/` | Python runner adapters (`common.py`, `qwen_image.py`, `wan.py`, `ace_step.py`, `kandinsky.py`) and vendored `kandinsky_image_sr/` ImageSR pipeline (MIT) |
| `pyproject.toml`, `uv.lock` | Pinned Python 3.12 worker environment |
| `config/` | Server and model configuration |
| `scripts/` | Smoke tests (`smoke.sh`) and M3 helper (`m3.sh`) |
| `src/bin/localdiff-smoke.rs` | Connect smoke client (prepare/submit/watch/download) |
| `justfile` | Task runner recipes (`just --list`) |
| `tests/` | Rust integration tests with the fake runner |

## Credits

UI and showcase assets are adapted from Hugging Face `diffusers.js`. `workers/kandinsky_image_sr/` is adapted from the MIT-licensed `kandinsky-image-sr` 1.1.1 wheel published in `kandinskylab/Kandinsky-ImageSR-2.0-GGUF` (license included in that directory). Model weights and licenses belong to their upstream repositories.
