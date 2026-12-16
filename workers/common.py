"""Shared JSONL runner loop for localdiff Python workers.

The protocol is newline-delimited JSON over stdin/stdout:

  Rust -> runner: load, generate, shutdown commands
  runner -> Rust: load_progress, ready, progress, result events

stdout is protocol-only. Every log line goes to stderr.
"""

from __future__ import annotations

import json
import logging
import os
import sys
import threading
from pathlib import Path
from typing import Any, Callable

_write_lock = threading.Lock()


class BrokenPipeExit(Exception):
    """Raised when the parent process closed the protocol pipe."""


def emit(event: dict[str, Any]) -> None:
    """Write one protocol event to stdout as a single JSON line."""
    line = json.dumps(event, ensure_ascii=False, separators=(",", ":"))
    with _write_lock:
        try:
            sys.stdout.write(line + "\n")
            sys.stdout.flush()
        except BrokenPipeError as exc:
            raise BrokenPipeExit() from exc


def setup_logging() -> None:
    logging.basicConfig(
        stream=sys.stderr,
        level=os.environ.get("LOCALDIFF_LOG_LEVEL", "INFO").upper(),
        format="%(asctime)s %(levelname)s %(name)s: %(message)s",
    )


def log() -> logging.Logger:
    return logging.getLogger("localdiff.worker")


def load_progress(part: str, loaded: int, total: int) -> None:
    total = max(0, int(total))
    loaded = max(0, int(loaded))
    if total > 0:
        loaded = min(loaded, total)
    emit(
        {
            "type": "load_progress",
            "part": str(part),
            "loaded": loaded,
            "total": total,
        }
    )


def progress(
    job_id: str,
    stage: str,
    *,
    step: int = 0,
    total_steps: int = 0,
    detail: str | None = None,
    fraction: float | None = None,
) -> None:
    event: dict[str, Any] = {
        "type": "progress",
        "job_id": job_id,
        "stage": stage,
        "step": int(step),
        "total_steps": int(total_steps),
    }
    if detail is not None:
        event["detail"] = detail
    if fraction is not None:
        event["fraction"] = max(0.0, min(1.0, float(fraction)))
    emit(event)


def model_config() -> dict[str, Any]:
    raw = os.environ.get("LOCALDIFF_MODEL_CONFIG", "")
    if not raw:
        return {}
    try:
        value = json.loads(raw)
    except json.JSONDecodeError:
        log().warning("LOCALDIFF_MODEL_CONFIG is not valid JSON")
        return {}
    return value if isinstance(value, dict) else {}


def spec_get(spec: dict[str, Any], camel: str, snake: str | None = None, default: Any = None) -> Any:
    """Read a JobSpec field from either camelCase (Rust JSON) or snake_case."""
    if camel in spec and spec[camel] is not None:
        return spec[camel]
    if snake and snake in spec and spec[snake] is not None:
        return spec[snake]
    return default


def param_default(config: dict[str, Any], name: str, fallback: float) -> float:
    params = config.get("params")
    if isinstance(params, dict):
        entry = params.get(name)
        if isinstance(entry, dict):
            try:
                return float(entry.get("default", fallback))
            except (TypeError, ValueError):
                pass
    return fallback


def make_hf_tqdm(part: str) -> type:
    """Build a tqdm subclass that forwards download progress as load_progress events."""
    from tqdm.auto import tqdm

    class HubProgress(tqdm):  # type: ignore[misc, valid-type]
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            self._last_emitted = -1
            super().__init__(*args, **kwargs)
            self._emit(force=True)

        def _emit(self, force: bool = False) -> None:
            total = int(self.total or 0)
            if total <= 0:
                return
            loaded = max(0, min(int(self.n or 0), total))
            if force or loaded != self._last_emitted:
                self._last_emitted = loaded
                load_progress(part, loaded, total)

        def update(self, n: int = 1) -> Any:
            result = super().update(n)
            self._emit()
            return result

        def close(self) -> None:
            super().close()
            self._emit(force=True)

    return HubProgress


def download_file(
    repo_id: str,
    filename: str,
    part: str,
    *,
    token: str | None = None,
) -> Path:
    """Download one file from the HF cache with load_progress events."""
    from huggingface_hub import hf_hub_download

    path = hf_hub_download(
        repo_id=repo_id,
        filename=filename,
        token=token,
        tqdm_class=make_hf_tqdm(part),
    )
    resolved = Path(path)
    size = resolved.stat().st_size
    if size > 0:
        load_progress(part, size, size)
    return resolved


def download_small_file(
    repo_id: str,
    filename: str,
    *,
    token: str | None = None,
) -> Path:
    """Download a config/tokenizer file without emitting progress events."""
    from huggingface_hub import hf_hub_download

    return Path(hf_hub_download(repo_id=repo_id, filename=filename, token=token))


class Worker:
    """Base class for one-process JSONL model workers."""

    def __init__(self) -> None:
        self.config = model_config()
        self.logger = log()

    def load(self) -> None:
        raise NotImplementedError

    def generate(
        self,
        job_id: str,
        spec: dict[str, Any],
        output_dir: Path,
        input_image_path: str | None,
    ) -> dict[str, Any]:
        raise NotImplementedError

    def cleanup(self) -> None:
        pass

    def run(self) -> None:
        setup_logging()
        for raw_line in sys.stdin:
            line = raw_line.strip()
            if not line:
                continue
            try:
                command = json.loads(line)
            except json.JSONDecodeError as exc:
                self.logger.error("invalid JSON command: %s", exc)
                continue
            if not isinstance(command, dict):
                self.logger.error("command must be a JSON object")
                continue

            name = command.get("cmd")
            if name == "load":
                try:
                    self.logger.info(
                        "loading model key=%s",
                        os.environ.get("LOCALDIFF_MODEL_KEY", "?"),
                    )
                    self.load()
                except BrokenPipeExit:
                    return
                except Exception:
                    self.logger.exception("model load failed")
                    sys.exit(1)
                try:
                    emit({"type": "ready"})
                except BrokenPipeExit:
                    return
                self.logger.info("model ready")
            elif name == "generate":
                job_id = str(command.get("job_id") or "")
                spec = command.get("spec")
                if not isinstance(spec, dict):
                    spec = {}
                output_dir = Path(str(command.get("output_dir") or "."))
                input_image = command.get("input_image_path")
                input_image_path = str(input_image) if input_image else None
                try:
                    self.logger.info(
                        "generate start job=%s mode=%s",
                        job_id,
                        spec_get(spec, "mode", default="IMAGE"),
                    )
                    artifact = self.generate(job_id, spec, output_dir, input_image_path)
                    emit(
                        {
                            "type": "result",
                            "job_id": job_id,
                            "ok": True,
                            "artifact": artifact,
                        }
                    )
                    self.logger.info("generate done job=%s", job_id)
                except BrokenPipeExit:
                    return
                except Exception as exc:
                    self.logger.exception("generate failed job=%s", job_id)
                    try:
                        emit(
                            {
                                "type": "result",
                                "job_id": job_id,
                                "ok": False,
                                "error": f"{type(exc).__name__}: {exc}",
                            }
                        )
                    except BrokenPipeExit:
                        return
            elif name == "shutdown":
                self.logger.info("shutdown requested")
                try:
                    self.cleanup()
                except Exception:
                    self.logger.exception("cleanup failed")
                return
            else:
                self.logger.warning("unknown command: %r", name)
        self.logger.info("stdin closed; worker exiting")


def write_png(image: Any, output_dir: Path, filename: str = "output.png") -> dict[str, Any]:
    """Save a PIL image as PNG inside output_dir and return the artifact descriptor."""
    output_dir.mkdir(parents=True, exist_ok=True)
    path = output_dir / Path(filename).name
    image.save(path, format="PNG")
    return {
        "file": path.name,
        "mime": "image/png",
        "width": int(image.width),
        "height": int(image.height),
    }


def run_step_progress(
    job_id: str,
    total_steps: int,
    stage: str = "denoise",
) -> Callable[[Any, int, Any, dict[str, Any]], dict[str, Any]]:
    """Create a diffusers callback_on_step_end that reports progress events."""

    def callback(
        pipe: Any,
        step_index: int,
        timestep: Any,
        callback_kwargs: dict[str, Any],
    ) -> dict[str, Any]:
        step = min(int(step_index) + 1, max(total_steps, 1))
        denominator = max(int(total_steps), 1)
        progress(
            job_id,
            stage,
            step=step,
            total_steps=denominator,
            detail=f"Step {step} of {denominator}",
            fraction=step / denominator,
        )
        return callback_kwargs

    return callback
