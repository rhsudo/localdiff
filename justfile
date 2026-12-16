set shell := ["bash", "-euo", "pipefail", "-c"]
set positional-arguments

default:
    @just --list

# Install UI npm dependencies if missing.
ui-deps:
    @test -d ui/node_modules || npm --prefix ui install

# Build the embedded UI bundle into ui/dist.
ui: ui-deps
    npm --prefix ui run build

# Build the server, fake runner, and smoke client.
build: ui
    cargo build --bins

# Run the Rust test suite (fake runner; no GPU or Python needed).
test: ui
    cargo test

# Format Rust sources.
fmt:
    cargo fmt

# Check formatting, lint Rust, and lint protobuf.
lint: ui
    cargo fmt --check
    cargo clippy --all-targets
    ./ui/node_modules/.bin/buf lint

# Regenerate the TypeScript Connect client from proto/.
gen: ui-deps
    npm --prefix ui run gen

# Run the server with the real model config: just run [config]
run config="config/localdiff.toml": ui
    cargo run --bin localdiff -- --config {{config}}

# Run the server with the fake runner config.
fake: ui
    cargo run --bin localdiff -- --config config/fake.toml

# Start the background daemon (PID file under data/).
start config="config/localdiff.toml": ui
    cargo run --bin localdiff -- start --config {{config}}

# Stop the background daemon.
stop config="config/localdiff.toml":
    cargo run --bin localdiff -- stop --config {{config}}

# Restart the background daemon.
restart config="config/localdiff.toml": ui
    cargo run --bin localdiff -- restart --config {{config}}

# Show daemon status (prints running/stopped; exits 1 when stopped).
status config="config/localdiff.toml":
    @cargo run --quiet --bin localdiff -- status --config {{config}} || true

# Show daemon logs (default last 50 lines).
logs lines="50" config="config/localdiff.toml":
    cargo run --bin localdiff -- logs --lines {{lines}} --config {{config}}

# Follow daemon logs until Ctrl-C.
logs-follow config="config/localdiff.toml":
    cargo run --bin localdiff -- logs --follow --config {{config}}

# Push main to the M3 bare repo; post-receive checks out M3_DIR.
push:
    git push rhcr main

# Push, build on the M3, and restart the running daemon.
deploy:
    git push rhcr main
    scripts/m3.sh build
    scripts/m3.sh restart

# Build UI + binaries on the M3 checkout.
m3-build:
    scripts/m3.sh build

# Daemon lifecycle on the M3 (uses M3_HOST/M3_ALIAS + M3_DIR, or .envrc).
m3-start:
    scripts/m3.sh start

m3-stop:
    scripts/m3.sh stop

m3-restart:
    scripts/m3.sh restart

m3-status:
    @scripts/m3.sh status || true

m3-logs lines="50":
    scripts/m3.sh logs --lines {{lines}}

m3-logs-follow:
    scripts/m3.sh logs --follow

# Interactive login shell on the M3 checkout.
m3-shell:
    scripts/m3.sh shell

# Forward local port 7564 to the M3 daemon: just tunnel [port]
tunnel port="7564":
    scripts/m3.sh tunnel {{port}}

# Create/update the Python worker environment (torch, diffusers, ...).
uv-sync:
    uv sync

# Refresh uv.lock without installing packages.
uv-lock:
    uv lock

# Compile-check the Python workers without importing heavy dependencies.
py-check:
    python3 -m py_compile workers/*.py workers/kandinsky_image_sr/*.py

# Smoke-test a model family against a running server (or start one): just smoke qwen-image
smoke family="qwen-image" *args:
    scripts/smoke.sh "$@"

# Run a smoke test on the M3 with prerequisite checks: just m3-smoke qwen-image
m3-smoke family="qwen-image" *args:
    scripts/m3-smoke.sh "$@"

# Remove Rust build artifacts.
clean:
    cargo clean
