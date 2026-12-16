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

target="${M3_HOST:-${M3_ALIAS:-}}"
if [ -z "$target" ]; then
  echo "M3_HOST or M3_ALIAS is not set (export it or add it to .envrc)" >&2
  exit 2
fi
remote_dir="${M3_DIR:-/Volumes/4tbnvme/localdiff}"

action="${1:-}"
if [ -z "$action" ]; then
  echo "Usage: scripts/m3.sh <build|start|stop|restart|status|logs|shell|tunnel> [args]" >&2
  exit 2
fi
shift

run_remote() {
  local cmd
  printf -v cmd 'cd %q && PATH=/opt/homebrew/bin:\\$HOME/.cargo/bin:\\$HOME/.local/bin:\\$PATH' "$remote_dir"
  local arg quoted
  for arg in "$@"; do
    printf -v quoted ' %q' "$arg"
    cmd+="$quoted"
  done
  exec ssh "$target" "$cmd"
}

case "$action" in
  build)
    run_remote just build
    ;;
  start)
    run_remote ./target/debug/localdiff start --config config/localdiff.toml
    ;;
  stop)
    run_remote ./target/debug/localdiff stop --config config/localdiff.toml
    ;;
  restart)
    run_remote ./target/debug/localdiff restart --config config/localdiff.toml
    ;;
  status)
    run_remote ./target/debug/localdiff status --config config/localdiff.toml
    ;;
  logs)
    run_remote ./target/debug/localdiff logs --config config/localdiff.toml "$@"
    ;;
  shell)
    printf -v dir_quoted '%q' "$remote_dir"
    exec ssh -t "$target" "cd $dir_quoted && exec /bin/zsh -l"
    ;;
  tunnel)
    port="${1:-7564}"
    echo "Tunneling http://127.0.0.1:${port} -> ${target}:127.0.0.1:${port} (Ctrl-C to stop)" >&2
    exec ssh -N -L "${port}:127.0.0.1:${port}" "$target"
    ;;
  *)
    echo "unknown m3 action: $action" >&2
    echo "Usage: scripts/m3.sh <build|start|stop|restart|status|logs|shell|tunnel> [args]" >&2
    exit 2
    ;;
esac
