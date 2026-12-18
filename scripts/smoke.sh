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
  for name in SMOKE_PROMPT IMAGE OUTPUT LYRICS DURATION BPM KEYSCALE TIMESIGNATURE LANGUAGE UPSCALE_FACTOR CREATIVITY LOCALDIFF_URL LOCALDIFF_MODEL LOCALDIFF_TOKEN EXPECT_FRAMES; do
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
  echo "Usage: scripts/smoke.sh <qwen-image|qwen-edit|wan|ace-step|kandinsky|bonsai|flux3-image|flux3-edit|dreamlite-image|dreamlite-edit> [localdiff-smoke options]" >&2
  exit 2
fi
shift

lyrics=""
duration=""
bpm=""
keyscale=""
timesignature=""
language=""
upscale_factor=""
creativity=""
case "$family" in
  qwen-image)
    model="qwen-image-2.1-turbo"
    mode="image"
    prompt="${SMOKE_PROMPT:-a red apple on a wooden table, natural light}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/qwen-image.png}"
    ;;
  qwen-edit)
    model="qwen-image-2.1-turbo"
    mode="edit"
    prompt="${SMOKE_PROMPT:-Turn this picture into a soft watercolor painting}"
    image="${IMAGE:-ui/assets/qwen-claymation.webp}"
    out="${OUTPUT:-data/smoke/qwen-edit.png}"
    ;;
  wan)
    model="wan-2.1-1.3b"
    mode="video"
    prompt="${SMOKE_PROMPT:-A tabby and white cat walks through grass toward the camera, realistic}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/wan.mp4}"
    ;;
  ace-step)
    model="ace-step-1.5-xl-turbo"
    mode="audio"
    prompt="${SMOKE_PROMPT:-Warm indie folk ballad with fingerpicked acoustic guitar and soft vocals}"
    lyrics="${LYRICS:-$'[Verse]\nMorning light falls on the quiet street\n[Chorus]\nWe sing along'}"
    image="${IMAGE:-}"
    duration="${DURATION:-10}"
    bpm="${BPM:-}"
    keyscale="${KEYSCALE:-}"
    timesignature="${TIMESIGNATURE:-}"
    language="${LANGUAGE:-}"
    out="${OUTPUT:-data/smoke/ace-step.mp3}"
    ;;
  kandinsky)
    model="kandinsky-imagesr-2.0"
    mode="upscale"
    prompt="${SMOKE_PROMPT:-}"
    image="${IMAGE:-ui/assets/flux-kyoto.webp}"
    upscale_factor="${UPSCALE_FACTOR:-2}"
    creativity="${CREATIVITY:-4}"
    out="${OUTPUT:-data/smoke/kandinsky.png}"
    ;;
  bonsai)
    model="bonsai-image-4b"
    mode="image"
    prompt="${SMOKE_PROMPT:-a red apple on a wooden table, natural light}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/bonsai.png}"
    ;;
  flux3-image)
    model="flux-3-image-klein"
    mode="image"
    prompt="${SMOKE_PROMPT:-a red apple on a wooden table, natural light}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/flux3-image.png}"
    ;;
  flux3-edit)
    model="flux-3-image-klein"
    mode="edit"
    prompt="${SMOKE_PROMPT:-Turn this picture into a soft watercolor painting}"
    image="${IMAGE:-ui/assets/icy-bonsai.webp}"
    out="${OUTPUT:-data/smoke/flux3-edit.png}"
    ;;
  dreamlite-image)
    model="dreamlite-mobile"
    mode="image"
    prompt="${SMOKE_PROMPT:-a red fox in fresh snow, watercolor}"
    image="${IMAGE:-}"
    out="${OUTPUT:-data/smoke/dreamlite-image.png}"
    ;;
  dreamlite-edit)
    model="dreamlite-mobile"
    mode="edit"
    prompt="${SMOKE_PROMPT:-Turn this picture into a soft watercolor painting}"
    image="${IMAGE:-ui/assets/icy-bonsai.webp}"
    out="${OUTPUT:-data/smoke/dreamlite-edit.png}"
    ;;
  *)
    echo "unknown smoke family: $family (supported: qwen-image, qwen-edit, wan, ace-step, kandinsky, bonsai, flux3-image, flux3-edit, dreamlite-image, dreamlite-edit)" >&2
    exit 2
    ;;
esac

extra_images=()
requested_width=""
requested_height=""
argv=("$@")
arg_index=0
while [ "$arg_index" -lt "${#argv[@]}" ]; do
  if [ "${argv[$arg_index]}" = "--image" ] && [ $((arg_index + 1)) -lt "${#argv[@]}" ]; then
    extra_images+=("${argv[$((arg_index + 1))]}")
    arg_index=$((arg_index + 2))
  elif [ "${argv[$arg_index]}" = "--width" ] && [ $((arg_index + 1)) -lt "${#argv[@]}" ]; then
    requested_width="${argv[$((arg_index + 1))]}"
    arg_index=$((arg_index + 2))
  elif [ "${argv[$arg_index]}" = "--height" ] && [ $((arg_index + 1)) -lt "${#argv[@]}" ]; then
    requested_height="${argv[$((arg_index + 1))]}"
    arg_index=$((arg_index + 2))
  else
    arg_index=$((arg_index + 1))
  fi
done
validation_image=""
if [ "${#extra_images[@]}" -gt 0 ]; then
  validation_image="${extra_images[0]}"
  for extra_image in "${extra_images[@]}"; do
    if [ ! -f "$extra_image" ]; then
      echo "missing reference image: $extra_image" >&2
      exit 1
    fi
  done
elif [ -n "$image" ]; then
  if [ ! -f "$image" ]; then
    echo "missing reference image: $image" >&2
    exit 1
  fi
  validation_image="$image"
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
if [ "${#extra_images[@]}" -eq 0 ] && [ -n "$image" ]; then
  args+=(--image "$image")
fi
if [ -n "$lyrics" ]; then
  args+=(--lyrics "$lyrics")
fi
if [ -n "$duration" ]; then
  args+=(--duration "$duration")
fi
if [ -n "$bpm" ]; then
  args+=(--bpm "$bpm")
fi
if [ -n "$keyscale" ]; then
  args+=(--keyscale "$keyscale")
fi
if [ -n "$timesignature" ]; then
  args+=(--timesignature "$timesignature")
fi
if [ -n "$language" ]; then
  args+=(--language "$language")
fi
if [ -n "$upscale_factor" ]; then
  args+=(--upscale-factor "$upscale_factor" --creativity "$creativity")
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
if [ "$family" = "kandinsky" ]; then
  if ! command -v ffprobe >/dev/null 2>&1; then
    echo "ffprobe is required to verify kandinsky smoke output" >&2
    exit 1
  fi
  input_dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height \
    -of csv=p=0 "$validation_image" | head -n 1)"
  output_dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height \
    -of csv=p=0 "$out" | head -n 1)"
  IFS=, read -r in_w in_h <<< "$input_dims"
  IFS=, read -r out_w out_h <<< "$output_dims"
  expected_w=$((in_w * upscale_factor))
  expected_h=$((in_h * upscale_factor))
  echo "input=${in_w}x${in_h} factor=${upscale_factor}x output=${out_w}x${out_h}"
  if [ "$out_w" -ne "$expected_w" ] || [ "$out_h" -ne "$expected_h" ]; then
    echo "expected ${expected_w}x${expected_h} output, got ${out_w}x${out_h}" >&2
    exit 1
  fi
fi
if [ "$family" = "ace-step" ]; then
  if ! command -v ffprobe >/dev/null 2>&1; then
    echo "ffprobe is required to verify ace-step smoke output" >&2
    exit 1
  fi
  stream_probe="$(ffprobe -v error -select_streams a:0 \
    -show_entries stream=codec_name,sample_rate,channels \
    -of default=nw=1 "$out")"
  probe_duration="$(ffprobe -v error -show_entries format=duration \
    -of default=nw=1:nk=1 "$out")"
  echo "$stream_probe"
  echo "duration=${probe_duration}"
  echo "$stream_probe" | grep -q '^codec_name=' || { echo "expected an audio stream" >&2; exit 1; }
  echo "$stream_probe" | grep -qx 'codec_name=mp3' || { echo "expected MP3 audio" >&2; exit 1; }
  echo "$stream_probe" | grep -qx 'channels=2' || { echo "expected stereo audio" >&2; exit 1; }
  echo "$stream_probe" | grep -qx 'sample_rate=48000' || { echo "expected 48 kHz audio" >&2; exit 1; }
  awk -v d="$probe_duration" 'BEGIN { exit !(d + 0 > 0) }' || {
    echo "expected positive audio duration, got ${probe_duration}" >&2
    exit 1
  }
fi
case "$family" in
  bonsai|flux3-image|flux3-edit|dreamlite-image|dreamlite-edit)
    if ! command -v ffprobe >/dev/null 2>&1; then
      echo "ffprobe is required to verify $family smoke output" >&2
      exit 1
    fi
    output_dims="$(ffprobe -v error -select_streams v:0 -show_entries stream=width,height \
      -of csv=p=0 "$out" | head -n 1)"
    IFS=, read -r out_w out_h <<< "$output_dims"
    case "$out_w" in ''|*[!0-9]*) out_w="" ;; esac
    case "$out_h" in ''|*[!0-9]*) out_h="" ;; esac
    if [ -z "$out_w" ] || [ -z "$out_h" ]; then
      echo "could not read output dimensions from $out" >&2
      exit 1
    fi
    if [ "$out_w" -le 0 ] || [ "$out_h" -le 0 ]; then
      echo "expected positive ${family} output dimensions, got ${out_w}x${out_h}" >&2
      exit 1
    fi
    if [ "$out_w" -lt 256 ] || [ "$out_h" -lt 256 ] || [ "$out_w" -gt 2048 ] || [ "$out_h" -gt 2048 ]; then
      echo "expected ${family} output dimensions between 256 and 2048, got ${out_w}x${out_h}" >&2
      exit 1
    fi
    if [ $((out_w % 32)) -ne 0 ] || [ $((out_h % 32)) -ne 0 ]; then
      echo "expected ${family} output dimensions to be multiples of 32, got ${out_w}x${out_h}" >&2
      exit 1
    fi
    if [ -n "$requested_width" ] && [ "$out_w" -ne "$requested_width" ]; then
      echo "expected ${requested_width}px width output, got ${out_w}x${out_h}" >&2
      exit 1
    fi
    if [ -n "$requested_height" ] && [ "$out_h" -ne "$requested_height" ]; then
      echo "expected ${requested_height}px height output, got ${out_w}x${out_h}" >&2
      exit 1
    fi
    echo "output=${out_w}x${out_h}"
    ;;
esac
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
