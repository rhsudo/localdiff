#!/usr/bin/env python3
"""Bonsai Image 4B ternary 2-bit MLX worker for localdiff.

Loads prism-ml/bonsai-image-ternary-4B-mlx-2bit (packed 2-bit Klein-fast
transformer, 4-bit Qwen3 text encoder, VAE) from the HF cache through the
pinned prism-image-studio/mflux-prism MLX pipeline and writes a PNG.
"""

from __future__ import annotations

import atexit
import gc
import io
import os
import random
import time
from pathlib import Path
from typing import Any

try:  # pragma: no cover - import style differs between script and module use
    from .common import (
        Worker,
        download_file,
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        spec_get,
        write_png,
    )
except ImportError:  # uv run --project workers/bonsai-env python workers/bonsai.py
    from common import (  # type: ignore[no-redef]
        Worker,
        download_file,
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        spec_get,
        write_png,
    )

DEFAULT_REPO = "prism-ml/bonsai-image-ternary-4B-mlx-2bit"
SMALL_DECODER_REPO = "black-forest-labs/FLUX.2-small-decoder"
SMALL_DECODER_FILE = "diffusion_pytorch_model.safetensors"

ALIGNMENT = 32
MIN_DIM = 256
MAX_DIM = 2048
FIXED_STEPS = 4
GUIDANCE = 1.0

SMALL_FILES = (
    "model_index.json",
    "scheduler/scheduler_config.json",
    "text_encoder-mlx-4bit/config.json",
    "tokenizer/added_tokens.json",
    "tokenizer/chat_template.jinja",
    "tokenizer/merges.txt",
    "tokenizer/special_tokens_map.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "tokenizer/vocab.json",
    "transformer-packed-mflux/config.json",
    "transformer-packed-mflux/quantization_config.json",
    "vae/config.json",
)

WEIGHT_FILES = (
    ("transformer-packed-mflux/diffusion_pytorch_model.safetensors", "denoiser"),
    ("text_encoder-mlx-4bit/model.safetensors", "text_encoder"),
    ("vae/diffusion_pytorch_model.safetensors", "vae"),
)


def align_dimension(value: Any, fallback: int = 1024) -> int:
    """Clamp to 256..2048 and round to the nearest multiple of 32."""
    try:
        raw = int(value)
    except (TypeError, ValueError):
        raw = fallback
    clamped = max(MIN_DIM, min(MAX_DIM, raw))
    aligned = ((clamped + ALIGNMENT // 2) // ALIGNMENT) * ALIGNMENT
    return max(MIN_DIM, min(MAX_DIM, aligned))


class BonsaiWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.snapshot_root: Path | None = None
        atexit.register(self.cleanup)

    def _clear_mlx_cache(self) -> None:
        try:
            import mlx.core as mx
        except Exception:
            return
        if hasattr(mx, "clear_cache"):
            try:
                mx.clear_cache()
            except Exception:
                pass

    def load(self) -> None:
        logger = log()
        started = time.monotonic()
        cfg = self.config or model_config()
        repo = str(cfg.get("checkpoint") or DEFAULT_REPO)
        token = os.environ.get("HF_TOKEN") or None
        logger.info("Bonsai repo: %s", repo)

        for filename in SMALL_FILES:
            download_small_file(repo, filename, token=token)
        download_weight_files(repo, list(WEIGHT_FILES), token=token)

        # The pinned image-studio pipeline configures the slim Klein-fast path
        # with vae_variant="small", which loads black-forest-labs/FLUX.2-small-decoder
        # internally on first generation. Warm that cache during load so the first
        # image does not pay a hidden download.
        download_file(
            SMALL_DECODER_REPO,
            SMALL_DECODER_FILE,
            "small_decoder",
            token=token,
        )

        from huggingface_hub import snapshot_download

        snapshot_root = Path(
            snapshot_download(repo_id=repo, local_files_only=True, token=token)
        )

        import mlx.core as mx
        from backend.pipeline import FluxPipeline, PipelineConfig

        try:
            mx.reset_peak_memory()
        except Exception:
            pass

        pipe = FluxPipeline(
            PipelineConfig(
                backend="bonsai-ternary-mlx",
                baked_model_path=str(snapshot_root),
                te_4bit=True,
                evict_text_encoder=True,
            )
        )
        peak_mb = getattr(pipe, "last_peak_memory_mb", None)
        if peak_mb is None:
            try:
                peak_mb = float(mx.get_peak_memory()) / (1024 * 1024)
            except Exception:
                peak_mb = None
        self.pipe = pipe
        self.snapshot_root = snapshot_root
        logger.info(
            "Bonsai Image 4B ready on %s in %.1fs (swap %.2fs, peak %.1f MB)",
            getattr(pipe, "backend", "bonsai-ternary-mlx"),
            time.monotonic() - started,
            float(getattr(pipe, "last_swap_seconds", 0.0) or 0.0),
            float(peak_mb) if peak_mb is not None else 0.0,
        )

    def generate(
        self,
        job_id: str,
        spec: dict[str, Any],
        output_dir: Path,
        input_image_paths: list[str],
    ) -> dict[str, Any]:
        if self.pipe is None:
            raise RuntimeError("model is not loaded")

        logger = log()
        started = time.monotonic()
        cfg = self.config or {}

        mode = str(spec_get(spec, "mode", default="IMAGE")).lower()
        if mode != "image":
            raise ValueError(f"unsupported mode for bonsai: {mode}")
        prompt = str(spec.get("prompt") or "").strip()
        if not prompt:
            raise ValueError("prompt is required")

        default_width = int(param_default(cfg, "width", 1024.0))
        default_height = int(param_default(cfg, "height", 1024.0))
        width = align_dimension(spec.get("width") or default_width, default_width)
        height = align_dimension(spec.get("height") or default_height, default_height)

        seed = spec.get("seed")
        if seed is None:
            seed = random.randint(0, 2**32 - 1)
        seed = int(seed) & 0xFFFFFFFF

        logger.info(
            "bonsai generate job=%s mode=%s size=%dx%d seed=%d steps=%d guidance=%.1f",
            job_id,
            mode,
            width,
            height,
            seed,
            FIXED_STEPS,
            GUIDANCE,
        )
        progress(job_id, "text_encoder", detail="Reading the prompt")
        progress(
            job_id,
            "denoise",
            step=0,
            total_steps=FIXED_STEPS,
            detail=f"Diffusing {FIXED_STEPS} steps",
        )
        try:
            png_bytes = self.pipe.generate_png(
                prompt=prompt,
                seed=seed,
                steps=FIXED_STEPS,
                height=height,
                width=width,
                guidance=GUIDANCE,
            )
            progress(
                job_id,
                "denoise",
                step=FIXED_STEPS,
                total_steps=FIXED_STEPS,
                detail="Diffusion complete",
                fraction=1.0,
            )
            progress(job_id, "vae", detail="Writing PNG", fraction=1.0)
            from PIL import Image

            with Image.open(io.BytesIO(png_bytes)) as image:
                if image.width != width or image.height != height:
                    raise RuntimeError(
                        f"unexpected output size {image.width}x{image.height}; "
                        f"expected {width}x{height}"
                    )
                artifact = write_png(image, output_dir, "output.png")
        except Exception:
            self._clear_mlx_cache()
            raise

        peak_mb = getattr(self.pipe, "last_peak_memory_mb", None)
        logger.info(
            "bonsai done job=%s %dx%d in %.1fs (last_peak_memory_mb=%s)",
            job_id,
            artifact["width"],
            artifact["height"],
            time.monotonic() - started,
            f"{float(peak_mb):.1f}" if peak_mb is not None else "unknown",
        )
        return artifact

    def cleanup(self) -> None:
        self.pipe = None
        self.snapshot_root = None
        gc.collect()
        self._clear_mlx_cache()


if __name__ == "__main__":
    BonsaiWorker().run()
