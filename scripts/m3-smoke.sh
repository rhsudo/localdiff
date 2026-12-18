#!/usr/bin/env bash
set -euo pipefail

ROOT="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT"

# Load the repo's M3_ALIAS / M3_DIR defaults when the caller has not exported them.
if [ -f .envrc ] && [ -z "${M3_HOST:-}" ] && [ -z "${M3_ALIAS:-}" ]; then
  set -a
  # shellcheck disable=SC1091
  . ./.envrc
  set +a
fi

m3_target="${M3_HOST:-${M3_ALIAS:-}}"
if [ -z "$m3_target" ]; then
  echo "M3_HOST or M3_ALIAS is not set (export it or add it to .envrc)" >&2
  exit 2
fi
remote_dir="${M3_DIR:-/Volumes/4tbnvme/localdiff}"
min_free_gb="${M3_MIN_FREE_GB:-10}"

family="${1:-}"
if [ -z "$family" ]; then
  echo "Usage: scripts/m3-smoke.sh <qwen-image|qwen-edit|wan|ace-step|kandinsky|bonsai|flux3-image|flux3-edit|dreamlite-image|dreamlite-edit> [smoke options]" >&2
  exit 2
fi
shift

env_prefix=""
for name in SMOKE_PROMPT IMAGE OUTPUT LYRICS DURATION BPM KEYSCALE TIMESIGNATURE LANGUAGE UPSCALE_FACTOR CREATIVITY LOCALDIFF_URL LOCALDIFF_MODEL LOCALDIFF_TOKEN EXPECT_FRAMES; do
  if [ "${!name+x}" = "x" ]; then
    printf -v assignment '%s=%q' "$name" "${!name}"
    env_prefix+=" $assignment"
  fi
done

printf -v remote_cmd 'bash -s -- %q %q %q' "$remote_dir" "$min_free_gb" "$family"
for arg in "$@"; do
  printf -v quoted_arg ' %q' "$arg"
  remote_cmd+="$quoted_arg"
done
if [ -n "$env_prefix" ]; then
  remote_cmd="env$env_prefix $remote_cmd"
fi

ssh "$m3_target" "$remote_cmd" <<'REMOTE'
set -euo pipefail
remote_dir=$1
min_free_gb=$2
family=$3
shift 3

export PATH="/opt/homebrew/bin:$HOME/.cargo/bin:$HOME/.local/bin:$PATH"
export LOCALDIFF_REMOTE=1

if [ ! -d "$remote_dir" ]; then
  echo "M3 repo directory not found: $remote_dir" >&2
  exit 1
fi
cd "$remote_dir"

missing=()
for cmd in uv ffmpeg ffprobe cargo node npm; do
  if ! command -v "$cmd" >/dev/null 2>&1; then
    missing+=("$cmd")
  fi
done
if [ "${#missing[@]}" -gt 0 ]; then
  echo "M3 prerequisite check failed; missing commands: ${missing[*]}" >&2
  echo "Install them (for example: brew install uv ffmpeg node rust just) or fix PATH." >&2
  exit 127
fi

avail_kb="$(df -k . | awk 'NR==2 {print $4}')"
need_kb=$((min_free_gb * 1024 * 1024))
if [ -z "$avail_kb" ] || [ "$avail_kb" -lt "$need_kb" ]; then
  echo "M3 free disk check failed in $remote_dir: ${avail_kb:-unknown} KiB available, need at least ${need_kb} KiB (${min_free_gb} GiB)." >&2
  echo "Free space or lower M3_MIN_FREE_GB for this run." >&2
  exit 1
fi

exec scripts/smoke.sh "$family" "$@"
REMOTE
