#!/usr/bin/env python3
"""Kandinsky ImageSR 2.0 worker for localdiff.

Loads the Q8_0 GGUF ImageSR transformer (kandinskylab/Kandinsky-ImageSR-2.0-GGUF)
against the repo's FLUX VAE and one-step tiled pipeline, runs on MPS/CPU, and
writes a PNG with output dimensions equal to input x upscale_factor.
"""

from __future__ import annotations

import os
import time
from pathlib import Path
from typing import Any

try:  # pragma: no cover - script vs module import
    from .common import (
        Worker,
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        spec_get,
        write_png,
    )
    from .kandinsky_image_sr.image_processor import to_srgb
    from .kandinsky_image_sr.quantization import load_quantized_pipeline
except ImportError:  # uv run workers/kandinsky.py
    from common import (  # type: ignore[no-redef]
        Worker,
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        spec_get,
        write_png,
    )
    from kandinsky_image_sr.image_processor import to_srgb  # type: ignore[no-redef]
    from kandinsky_image_sr.quantization import load_quantized_pipeline  # type: ignore[no-redef]

DEFAULT_REPO = "kandinskylab/Kandinsky-ImageSR-2.0-GGUF"
DEFAULT_QUANT = "Q8_0"
DEFAULT_OVERLAP = 0.25
ALLOWED_FACTORS = (1, 2, 4)

SMALL_FILES = (
    "model_index.json",
    "transformer/config.json",
    "vae/config.json",
)


class KandinskyWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.device = "cpu"

    def load(self) -> None:
        logger = log()
        cfg = self.config or model_config()
        repo = str(cfg.get("checkpoint") or DEFAULT_REPO)
        quant = str(cfg.get("quant") or DEFAULT_QUANT)
        token = os.environ.get("HF_TOKEN") or None
        gguf_file = f"Kandinsky-ImageSR-2.0-x1-{quant}.gguf"
        logger.info("Kandinsky ImageSR repo: %s (%s)", repo, quant)

        for filename in SMALL_FILES:
            download_small_file(repo, filename, token=token)
        weights = download_weight_files(
            repo,
            [
                (gguf_file, "denoiser"),
                ("vae/diffusion_pytorch_model.safetensors", "vae"),
            ],
            token=token,
        )

        import torch

        device = "mps" if torch.backends.mps.is_available() else "cpu"
        logger.info("loading Kandinsky ImageSR pipeline on %s", device)
        pipe = load_quantized_pipeline(repo, weights[gguf_file], device)
        self.pipe = pipe
        self.device = device
        logger.info("Kandinsky ImageSR 2.0 ready on %s", device)

    def _load_input_image(self, output_dir: Path, input_image_path: str | None) -> Any:
        if not input_image_path:
            raise ValueError("upscale mode requires an input image")
        from PIL import Image

        base = output_dir.resolve()
        candidate = (base / Path(input_image_path).name).resolve()
        if base not in candidate.parents and candidate != base:
            raise ValueError("input_image_path escapes output_dir")
        if not candidate.is_file():
            raise FileNotFoundError(f"input image not found: {candidate}")
        with Image.open(candidate) as image:
            # Match the vendored pipeline: apply EXIF orientation and ICC conversion
            # before computing expected output dimensions.
            return to_srgb(image)

    def generate(
        self,
        job_id: str,
        spec: dict[str, Any],
        output_dir: Path,
        input_image_paths: list[str],
    ) -> dict[str, Any]:
        if self.pipe is None:
            raise RuntimeError("model is not loaded")
        import torch

        logger = log()
        started = time.monotonic()
        cfg = self.config or {}
        mode = str(spec_get(spec, "mode", default="UPSCALE")).lower()
        if mode != "upscale":
            raise ValueError(f"unsupported mode for kandinsky: {mode}")

        default_factor = int(param_default(cfg, "upscale_factor", 2.0))
        factor_value = spec_get(spec, "upscaleFactor", "upscale_factor")
        raw_factor = default_factor if factor_value is None else factor_value
        try:
            numeric_factor = float(raw_factor)
        except (TypeError, ValueError) as exc:
            raise ValueError(f"upscale_factor must be one of {ALLOWED_FACTORS}, got {raw_factor!r}") from exc
        if not numeric_factor.is_integer() or int(numeric_factor) not in ALLOWED_FACTORS:
            raise ValueError(f"upscale_factor must be one of {ALLOWED_FACTORS}, got {raw_factor!r}")
        factor = int(numeric_factor)

        default_creativity = int(param_default(cfg, "creativity", 4.0))
        creativity_value = spec.get("creativity")
        creativity = int(creativity_value) if creativity_value is not None else default_creativity
        if not 0 <= creativity <= 8:
            raise ValueError(f"creativity must be between 0 and 8, got {creativity}")

        overlap_value = spec_get(spec, "overlap")
        overlap = (
            float(overlap_value)
            if overlap_value is not None
            else float(param_default(cfg, "overlap", DEFAULT_OVERLAP))
        )
        if not 0.0 <= overlap < 1.0:
            raise ValueError(f"overlap must be in [0, 1), got {overlap}")

        if len(input_image_paths) != 1:
            raise ValueError("upscale mode requires exactly one input image")
        image = self._load_input_image(output_dir, input_image_paths[0])
        logger.info(
            "kandinsky generate job=%s factor=%d creativity=%d overlap=%.2f input=%dx%d",
            job_id,
            factor,
            creativity,
            overlap,
            image.width,
            image.height,
        )

        progress(job_id, "vae_encoder", detail="Encoding the picture")

        def on_tile(completed: int, total: int) -> None:
            total = max(total, 1)
            progress(
                job_id,
                "denoise",
                step=completed,
                total_steps=total,
                detail=f"Tile {completed} of {total}",
                fraction=completed / total,
            )

        try:
            with torch.no_grad():
                result = self.pipe(
                    image=image,
                    upscale_factor=factor,
                    creativity=creativity,
                    overlap=overlap,
                    output_type="pil",
                    progress_callback=on_tile,
                )
            output = result.images[0]
            expected_w = image.width * factor
            expected_h = image.height * factor
            if output.width != expected_w or output.height != expected_h:
                raise RuntimeError(
                    f"unexpected output size {output.width}x{output.height}; "
                    f"expected {expected_w}x{expected_h}"
                )
            progress(job_id, "vae", detail="Writing PNG", fraction=1.0)
            artifact = write_png(output, output_dir, "output.png")
        except Exception:
            if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
                try:
                    torch.mps.empty_cache()
                except Exception:
                    pass
            raise

        logger.info(
            "kandinsky done job=%s %dx%d in %.1fs",
            job_id,
            artifact["width"],
            artifact["height"],
            time.monotonic() - started,
        )
        return artifact


if __name__ == "__main__":
    KandinskyWorker().run()
