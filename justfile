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

# Show daemon status (exits 1 when stopped).
status config="config/localdiff.toml":
    cargo run --bin localdiff -- status --config {{config}}

# Show daemon logs (default last 50 lines; use `localdiff logs -f` to follow).
logs lines="50" config="config/localdiff.toml":
    cargo run --bin localdiff -- logs --lines {{lines}} --config {{config}}

# Create/update the Python worker environment (torch, diffusers, ...).
uv-sync:
    uv sync

# Refresh uv.lock without installing packages.
uv-lock:
    uv lock

# Compile-check the Python workers without importing heavy dependencies.
py-check:
    python3 -m py_compile workers/common.py workers/qwen_image.py

# Smoke-test a model family against a running server (or start one): just smoke qwen-image
smoke family="qwen-image" *args:
    scripts/smoke.sh "$@"

# Remove Rust build artifacts.
clean:
    cargo clean
