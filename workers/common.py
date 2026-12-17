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


def make_hf_tqdm(
    part: str,
    *,
    loaded_offset: int = 0,
    total_override: int | None = None,
) -> type:
    """Build a tqdm subclass that forwards download progress as load_progress events.

    When a part spans several files, pass a cumulative loaded_offset and the
    aggregate total_override so events report one monotonic 0-100% bar.
    """
    from tqdm.auto import tqdm

    class HubProgress(tqdm):  # type: ignore[misc, valid-type]
        def __init__(self, *args: Any, **kwargs: Any) -> None:
            self._last_emitted = -1
            super().__init__(*args, **kwargs)
            self._emit(force=True)

        def _emit(self, force: bool = False) -> None:
            file_total = int(self.total or 0)
            if file_total <= 0:
                return
            file_loaded = max(0, min(int(self.n or 0), file_total))
            if force or file_loaded != self._last_emitted:
                self._last_emitted = file_loaded
                total = int(total_override) if total_override is not None else file_total
                load_progress(part, int(loaded_offset) + file_loaded, total)

        def update(self, n: int = 1) -> Any:
            result = super().update(n)
            self._emit()
            return result

        # Hugging Face's Xet downloader creates two bars (network transfer and file
        # reconstruction) unless the tqdm class exposes update_transfer. Exposing it
        # keeps one aggregated bar so progress events stay monotonic for a file.
        def update_transfer(self, n: int = 1) -> None:
            pass

        def set_transfer_postfix_str(self, postfix: str, refresh: bool = False) -> None:
            pass

        def close(self) -> None:
            super().close()
            self._emit(force=True)

    return HubProgress


def _legacy_progress_context(
    part: str,
    loaded_offset: int,
    part_total: int | None,
    **kwargs: Any,
) -> Any:
    """Context-manager progress bar for huggingface_hub < 1.0.

    Older hub releases do not accept `tqdm_class` in `hf_hub_download`, but call
    `file_download._get_progress_bar_context(..., total=..., initial=...)` for
    HTTP and Xet downloads. Returning this lightweight bar from that hook keeps
    load_progress events working without the newer tqdm hook.
    """
    from contextlib import nullcontext

    _tqdm_bar = kwargs.get("_tqdm_bar")
    if _tqdm_bar is not None:
        return nullcontext(_tqdm_bar)
    file_total = int(kwargs.get("total") or 0)
    initial = int(kwargs.get("initial") or 0)

    class LegacyProgress:
        def __init__(self) -> None:
            self.file_total = file_total
            self.n = initial
            self._last_emitted = -1
            self._emit(force=True)

        def _emit(self, force: bool = False) -> None:
            if self.file_total <= 0:
                return
            file_loaded = max(0, min(int(self.n), self.file_total))
            total = int(part_total) if part_total is not None else self.file_total
            if not force and file_loaded != self.file_total:
                step = max(1, self.file_total // 200)
                if (
                    self._last_emitted >= 0
                    and file_loaded - self._last_emitted < step
                ):
                    return
            if file_loaded == self._last_emitted and not force:
                return
            self._last_emitted = file_loaded
            load_progress(part, int(loaded_offset) + file_loaded, total)

        def update(self, n: int = 1) -> None:
            try:
                self.n += int(n)
            except (TypeError, ValueError):
                self.n += 1
            self._emit()

        def close(self) -> None:
            if self.file_total > 0 and self.n >= self.file_total:
                self.n = self.file_total
                self._emit(force=True)
            else:
                self._emit()

        def __enter__(self) -> "LegacyProgress":
            return self

        def __exit__(self, exc_type: Any, exc: Any, tb: Any) -> bool:
            if exc_type is None:
                self.close()
            return False

    return LegacyProgress()


def download_file(
    repo_id: str,
    filename: str,
    part: str,
    *,
    token: str | None = None,
    loaded_offset: int = 0,
    part_total: int | None = None,
) -> Path:
    """Download one file from the HF cache with load_progress events.

    For a multi-file part, pass the cumulative loaded_offset and aggregate
    part_total; each shard's progress then advances the same part bar.
    """
    import inspect

    from huggingface_hub import hf_hub_download

    if "tqdm_class" in inspect.signature(hf_hub_download).parameters:
        path = hf_hub_download(
            repo_id=repo_id,
            filename=filename,
            token=token,
            tqdm_class=make_hf_tqdm(
                part,
                loaded_offset=loaded_offset,
                total_override=part_total,
            ),
        )
    else:
        import huggingface_hub.file_download as file_download

        original_context = file_download._get_progress_bar_context

        def patched_context(**kwargs: Any) -> Any:
            return _legacy_progress_context(
                part,
                loaded_offset,
                part_total,
                **kwargs,
            )

        file_download._get_progress_bar_context = patched_context
        try:
            path = hf_hub_download(
                repo_id=repo_id,
                filename=filename,
                token=token,
            )
        finally:
            file_download._get_progress_bar_context = original_context
    resolved = Path(path)
    size = resolved.stat().st_size
    if size > 0:
        total = int(part_total) if part_total is not None else size
        load_progress(part, int(loaded_offset) + size, total)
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


def fetch_hf_file_sizes(repo_id: str, token: str | None = None) -> dict[str, int]:
    """Fetch remote file sizes once so sharded parts can report aggregate progress."""
    from huggingface_hub import HfApi

    try:
        info = HfApi().model_info(repo_id=repo_id, files_metadata=True, token=token)
    except Exception as exc:  # fall back to per-file progress if metadata is unavailable
        log().warning("could not fetch file sizes for %s: %s", repo_id, exc)
        return {}
    sizes: dict[str, int] = {}
    for sibling in getattr(info, "siblings", None) or []:
        name = getattr(sibling, "rfilename", None) or getattr(sibling, "path", None)
        size = getattr(sibling, "size", None)
        if name and size:
            try:
                sizes[str(name)] = int(size)
            except (TypeError, ValueError):
                continue
    return sizes


def download_weight_files(
    repo_id: str,
    weight_files: list[tuple[str, str]],
    *,
    token: str | None = None,
) -> dict[str, Path]:
    """Download weight files, aggregating load progress across shards of a part."""
    sizes = fetch_hf_file_sizes(repo_id, token)
    shards_by_part: dict[str, list[str]] = {}
    for filename, part in weight_files:
        shards_by_part.setdefault(part, []).append(filename)
    part_totals: dict[str, int] = {}
    for part, filenames in shards_by_part.items():
        if all(sizes.get(filename, 0) > 0 for filename in filenames):
            part_totals[part] = sum(sizes[filename] for filename in filenames)
    offsets: dict[str, int] = {}
    paths: dict[str, Path] = {}
    logger = log()
    for filename, part in weight_files:
        logger.info("downloading %s (%s)", filename, part)
        part_total = part_totals.get(part)
        offset = offsets.get(part, 0) if part_total is not None else 0
        resolved = download_file(
            repo_id,
            filename,
            part,
            token=token,
            loaded_offset=offset,
            part_total=part_total,
        )
        if part_total is not None:
            offsets[part] = offset + resolved.stat().st_size
        paths[filename] = resolved
    return paths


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
        input_image_paths: list[str],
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
                input_image_paths: list[str] = []
                raw_paths = command.get("input_image_paths")
                if isinstance(raw_paths, list):
                    input_image_paths = [
                        str(path) for path in raw_paths if isinstance(path, str) and path
                    ]
                if not input_image_paths:
                    legacy_input = command.get("input_image_path")
                    if legacy_input:
                        input_image_paths = [str(legacy_input)]
                try:
                    self.logger.info(
                        "generate start job=%s mode=%s",
                        job_id,
                        spec_get(spec, "mode", default="IMAGE"),
                    )
                    artifact = self.generate(job_id, spec, output_dir, input_image_paths)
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


def write_mp4(
    frames: Any,
    output_dir: Path,
    filename: str = "output.mp4",
    fps: int = 16,
) -> dict[str, Any]:
    """Encode a sequence of frames as H.264/yuv420p MP4 inside output_dir."""
    import imageio
    import numpy as np

    output_dir.mkdir(parents=True, exist_ok=True)
    path = output_dir / Path(filename).name
    normalized: list[Any] = []
    for frame in frames:
        if hasattr(frame, "convert"):
            array = np.asarray(frame.convert("RGB"))
        else:
            array = np.asarray(frame)
            if array.dtype != np.uint8:
                finite = array[np.isfinite(array)] if array.size else array
                if finite.size and float(finite.max()) <= 1.0:
                    array = (np.clip(array, 0.0, 1.0) * 255.0).round().astype(np.uint8)
                else:
                    array = np.clip(array, 0.0, 255.0).astype(np.uint8)
        if array.ndim == 2:
            array = np.stack([array] * 3, axis=-1)
        if array.ndim == 3 and array.shape[0] in (3, 4) and array.shape[-1] not in (3, 4):
            array = array.transpose(1, 2, 0)
        if array.ndim == 3 and array.shape[-1] == 4:
            array = array[:, :, :3]
        if array.ndim != 3 or array.shape[-1] != 3:
            raise ValueError(f"unsupported frame shape: {array.shape}")
        normalized.append(array)
    if not normalized:
        raise ValueError("no video frames to encode")
    height, width = normalized[0].shape[:2]
    for frame in normalized[1:]:
        if frame.shape[:2] != (height, width):
            raise ValueError("all video frames must have matching dimensions")
    writer = imageio.get_writer(
        str(path),
        fps=int(fps),
        codec="libx264",
        pixelformat="yuv420p",
        quality=8,
        macro_block_size=16,
    )
    try:
        for frame in normalized:
            writer.append_data(frame)
    finally:
        writer.close()
    return {
        "file": path.name,
        "mime": "video/mp4",
        "width": int(width),
        "height": int(height),
        "duration_s": len(normalized) / float(fps),
    }


def write_mp3(
    audio: Any,
    output_dir: Path,
    sample_rate: int = 48000,
    filename: str = "output.mp3",
) -> dict[str, Any]:
    """Encode decoded audio (channels, samples) as 192 kbps stereo MP3 via ffmpeg."""
    import subprocess

    import imageio_ffmpeg
    import numpy as np

    if hasattr(audio, "detach"):
        audio = audio.detach().cpu().float().numpy()
    array = np.asarray(audio, dtype=np.float32)
    if array.ndim == 1:
        array = array.reshape(1, -1)
    if array.ndim != 2:
        raise ValueError(f"unsupported audio shape: {array.shape}")
    if array.shape[0] not in (1, 2) and array.shape[1] in (1, 2):
        array = array.T
    channels, samples = array.shape
    if channels not in (1, 2) or samples <= 0:
        raise ValueError(f"unsupported audio shape: {array.shape}")
    pcm = (np.clip(array, -1.0, 1.0) * 32767.0).round().astype("<i2")

    output_dir.mkdir(parents=True, exist_ok=True)
    path = output_dir / Path(filename).name
    command = [
        imageio_ffmpeg.get_ffmpeg_exe(),
        "-hide_banner",
        "-loglevel",
        "error",
        "-y",
        "-f",
        "s16le",
        "-ar",
        str(int(sample_rate)),
        "-ac",
        str(int(channels)),
        "-i",
        "pipe:0",
        "-codec:a",
        "libmp3lame",
        "-b:a",
        "192k",
        str(path),
    ]
    result = subprocess.run(
        command,
        input=pcm.T.tobytes(),
        stdout=subprocess.PIPE,
        stderr=subprocess.PIPE,
        check=False,
    )
    if result.returncode != 0:
        detail = result.stderr.decode(errors="replace").strip()
        raise RuntimeError(f"ffmpeg MP3 encoding failed: {detail}")
    if not path.is_file() or path.stat().st_size == 0:
        raise RuntimeError("ffmpeg produced no MP3 output")
    return {
        "file": path.name,
        "mime": "audio/mpeg",
        "width": 0,
        "height": 0,
        "duration_s": samples / float(sample_rate),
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
