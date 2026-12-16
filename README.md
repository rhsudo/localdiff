# localdiff

A single-binary Rust server that serves the diffusers.js interface and runs image, image-edit, video, and music generation locally on Apple Silicon. The browser is a thin client; the Mac owns model weights, memory, and GPU work.

**Status:** actor + job engine (PR 1–4): the Rust server serves the embedded UI shell, `/healthz`, and Connect RPCs through actix on `127.0.0.1:7564`; an OTP-style `ractor` tree manages supervised model processes and the FIFO job queue against the JSONL fake runner. Python workers and the UI adapter are the next milestones.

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
   ├─ /diffusers.v1/* reverse proxy → internal connectrpc server
   ├─ ractor supervision tree
   │    ├─ ModelSupervisor → ModelProcess actors (one per resident model)
   │    └─ JobSupervisor (FIFO queue, one active job, event broadcasters)
   └─ Python/uv runner children (newline-delimited JSON over stdio)
```

- **Server:** Rust, `actix-web`, `connectrpc`, `ractor`, `rust-embed`
- **UI:** existing diffusers.js frontend, engine adapter swapped to Connect-Web
- **Runners:** Python 3.12 via `uv` (diffusers/MLX), one process per loaded model, killed to unload
- **Defaults:** bind `127.0.0.1:7564`, queue depth 16, upload limit 16 MB, `memory_budget_gb = 60`, one generation at a time

## Requirements

- Apple Silicon Mac with Metal/MPS (target: M3 Ultra)
- Rust, Node/npm (UI build), `uv`, `ffmpeg`
- ~60–75 GB free disk for the four model families; ~15–30 GB resident while generating
- Modern browser with streaming `fetch` (Connect-Web)

## Getting started

The embedded UI lives in `ui/dist/`, which is gitignored. Build it before `cargo build` or `cargo test`; `build.rs` fails with instructions if it is missing.

```sh
# build the embedded UI
npm --prefix ui install
npm --prefix ui run build

# test, then run
cargo test
cargo run -- --config config/localdiff.toml
# → http://127.0.0.1:7564
```

Pass `--ui-dir ui/dist` to serve the assembled UI files from disk during development.

Proto changes: `npm --prefix ui run gen` regenerates the TypeScript Connect client in `ui/src/client/`; Rust codegen runs automatically in `build.rs`.

## Testing

`cargo test` runs the Rust unit, HTTP, Connect proxy, actor, and job tests against the checked-in fake runner (`src/bin/fake_runner.rs`); no GPU, Python, or models are needed. Fake runner scenarios live in its `--scenario` flag: `normal`, `slow`, `crash`, `crash-once`, `loadfail`, `hang`, `error`, `evil`.

## Configuration (planned)

`config/localdiff.toml` holds server settings (bind, data dir, max queue, upload limit, memory budget) and per-model entries (label, modes, runner command, checkpoint, quant, LoRA, estimated size, parameter bounds). Setting `auth_token` turns on bearer-token auth for Connect calls and media URLs; leave it unset for localhost/Tailscale-only use.

## Deployment

Expose the Mac to your tailnet:

```sh
tailscale serve --bg 7564
caffeinate -i ./target/release/localdiff --config config/localdiff.toml
```

## Repository layout

| Path | Purpose |
|---|---|
| `ui/` | Existing frontend (`index.html`, `style.css`, `assets/`, legacy `src/main.js`), placeholder `src/app.js`, and generated Connect client in `src/client/`; `npm run build` assembles `ui/dist/` (embedded by the binary, gitignored) |
| `src/` | Rust server, Connect services, actors, runner protocol |
| `proto/diffusers/v1/` | Connect RPC schema |
| `workers/` | Python runner adapters |
| `config/` | Server and model configuration |
| `scripts/` | Smoke tests and M3 wrappers |
| `tests/` | Rust integration tests with the fake runner |

## Credits

UI and showcase assets are adapted from Hugging Face `diffusers.js`. Model weights and licenses belong to their upstream repositories.
