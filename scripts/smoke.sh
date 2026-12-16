#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Load M3 defaults from .envrc when the caller has not exported them.
if [ -f .envrc ] && [ -z "${M3_HOST:-}" ] && [ -z "${M3_ALIAS:-}" ]; then
  set -a
  # shellcheck disable=SC1091
  . ./.envrc
  set +a
fi

# Non-interactive SSH often skips ~/.zprofile, which is where Homebrew sets PATH on macOS.
if [ -d /opt/homebrew/bin ]; then
  case ":$PATH:" in
    *":/opt/homebrew/bin:"*) ;;
    *) export PATH="/opt/homebrew/bin:$PATH" ;;
  esac
fi
for dir in "$HOME/.local/bin" "$HOME/.cargo/bin"; do
  if [ -d "$dir" ]; then
    case ":$PATH:" in
      *":$dir:"*) ;;
      *) export PATH="$dir:$PATH" ;;
    esac
  fi
done

# From the laptop: M3_HOST=<alias> (or M3_ALIAS from .envrc) [M3_DIR=<repo path>] scripts/smoke.sh <family>
m3_target="${M3_HOST:-${M3_ALIAS:-}}"
if [ -n "$m3_target" ] && [ "${LOCALDIFF_REMOTE:-0}" != "1" ]; then
  remote_dir="${M3_DIR:-$ROOT}"
  # Prefix PATH for the remote shell too (ssh non-interactive shells skip ~/.zprofile).
  remote_prefix="LOCALDIFF_REMOTE=1 PATH=/opt/homebrew/bin:\$PATH"
  for name in PROMPT IMAGE OUTPUT LOCALDIFF_URL LOCALDIFF_MODEL EXPECT_FRAMES; do
    if [ "${!name+x}" = "x" ]; then
      printf -v assignment '%s=%q' "$name" "${!name}"
      remote_prefix+=" $assignment"
    fi
  done
  printf -v remote_cmd 'cd %q && %s scripts/smoke.sh' "$remote_dir" "$remote_prefix"
  for arg in "$@"; do
    printf -v quoted_arg ' %q' "$arg"
    remote_cmd+="$quoted_arg"
  done
  exec ssh "$m3_target" "$remote_cmd"
fi

family="${1:-}"
if [ -z "$family" ]; then
  echo "Usage: scripts/smoke.sh <qwen-image|qwen-edit|wan> [localdiff-smoke options]" >&2
  exit 2
fi
shift

case "$family" in
  qwen-image)
    model="qwen-image-2.1-turbo"
    mode="image"
    prompt="${PROMPT:-a red apple on a wooden table, natural light}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/qwen-image.png}"
    ;;
  qwen-edit)
    model="qwen-image-2.1-turbo"
    mode="edit"
    prompt="${PROMPT:-Turn this picture into a soft watercolor painting}"
    image="${IMAGE:-ui/assets/qwen-claymation.webp}"
    out="${OUTPUT:-data/smoke/qwen-edit.png}"
    ;;
  wan)
    model="wan-2.1-1.3b"
    mode="video"
    prompt="${PROMPT:-A tabby and white cat walks through grass toward the camera, realistic}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/wan.mp4}"
    ;;
  *)
    echo "unknown smoke family: $family (supported: qwen-image, qwen-edit, wan)" >&2
    exit 2
    ;;
esac

if [ -n "$image" ] && [ ! -f "$image" ]; then
  echo "missing reference image: $image" >&2
  exit 1
fi

mkdir -p "$(dirname "$out")" data/logs

if [ ! -f ui/dist/index.html ]; then
  npm --prefix ui install
  npm --prefix ui run build
fi

cargo build --quiet --bin localdiff --bin localdiff-smoke

url="${LOCALDIFF_URL:-http://127.0.0.1:7564}"
server_pid=""
cleanup() {
  if [ -n "$server_pid" ]; then
    kill "$server_pid" 2>/dev/null || true
    wait "$server_pid" 2>/dev/null || true
  fi
}
trap cleanup EXIT

if ! curl -fsS -m 2 "$url/healthz" >/dev/null 2>&1; then
  log="data/logs/smoke-server.log"
  ./target/debug/localdiff --config config/localdiff.toml >"$log" 2>&1 &
  server_pid=$!
  ready=0
  for _ in $(seq 1 100); do
    if curl -fsS -m 2 "$url/healthz" >/dev/null 2>&1; then
      ready=1
      break
    fi
    if ! kill -0 "$server_pid" 2>/dev/null; then
      echo "server exited before becoming ready; log:" >&2
      tail -n 30 "$log" >&2 || true
      exit 1
    fi
    sleep 0.1
  done
  if [ "$ready" != 1 ]; then
    echo "server did not become ready at $url; log:" >&2
    tail -n 30 "$log" >&2 || true
    exit 1
  fi
fi

args=(
  --url "$url"
  --model "$model"
  --mode "$mode"
  --prompt "$prompt"
  --output "$out"
)
if [ -n "$image" ]; then
  args+=(--image "$image")
fi

set +e
./target/debug/localdiff-smoke "${args[@]}" "$@"
status=$?
set -e
if [ "$status" -ne 0 ]; then
  if [ -n "$server_pid" ] && [ -f data/logs/smoke-server.log ]; then
    echo "--- server log tail ---" >&2
    tail -n 40 data/logs/smoke-server.log >&2 || true
  fi
  exit "$status"
fi

if [ ! -s "$out" ]; then
  echo "smoke output missing: $out" >&2
  exit 1
fi
if [ "$family" = "wan" ]; then
  if ! command -v ffprobe >/dev/null 2>&1; then
    echo "ffprobe is required to verify wan smoke output" >&2
    exit 1
  fi
  probe="$(ffprobe -v error -select_streams v:0 -count_frames \
    -show_entries stream=codec_name,pix_fmt,width,height,nb_read_frames \
    -of default=nw=1 "$out")"
  echo "$probe"
  echo "$probe" | grep -qx 'codec_name=h264' || { echo "expected H.264 video" >&2; exit 1; }
  echo "$probe" | grep -qx 'pix_fmt=yuv420p' || { echo "expected yuv420p pixel format" >&2; exit 1; }
  width="$(printf '%s\n' "$probe" | sed -n 's/^width=//p')"
  height="$(printf '%s\n' "$probe" | sed -n 's/^height=//p')"
  if [ -z "$width" ] || [ -z "$height" ] || [ "$width" -lt 480 ] || [ "$height" -lt 480 ]; then
    echo "expected 480p-class dimensions, got ${width}x${height}" >&2
    exit 1
  fi
  expected_frames="${EXPECT_FRAMES:-81}"
  echo "$probe" | grep -qx "nb_read_frames=${expected_frames}" || {
    echo "expected ${expected_frames} frames" >&2
    exit 1
  }
fi
echo "smoke $family wrote $out"
