#!/usr/bin/env python3
"""DreamLite Mobile worker for localdiff.

Loads carlofkl/DreamLite-mobile (Qwen3-VL text encoder, DreamLite UNet and
AutoencoderTiny VAE) from the HF cache in the pinned diffusers 0.39 /
transformers 4.57.3 environment. Supports text-to-image and single-reference
instruction editing, 4-8 steps (default 4), no CFG, 32-pixel aligned sizes.
"""

from __future__ import annotations

import atexit
import gc
import os
import random
import resource
import sys
import time
from pathlib import Path
from typing import Any

try:  # pragma: no cover - import style differs between script and module use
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
except ImportError:  # uv run --project workers/dreamlite-env python -u workers/dreamlite.py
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

DEFAULT_REPO = "carlofkl/DreamLite-mobile"

ALIGNMENT = 32
MIN_DIM = 256
MAX_DIM = 2048
MIN_STEPS = 4
MAX_STEPS = 8
DEFAULT_STEPS = 4

SMALL_FILES = (
    "model_index.json",
    "scheduler/scheduler_config.json",
    "text_encoder/config.json",
    "text_encoder/generation_config.json",
    "unet/config.json",
    "vae/config.json",
    "processor/added_tokens.json",
    "processor/chat_template.jinja",
    "processor/merges.txt",
    "processor/preprocessor_config.json",
    "processor/special_tokens_map.json",
    "processor/tokenizer.json",
    "processor/tokenizer_config.json",
    "processor/video_preprocessor_config.json",
    "processor/vocab.json",
    "tokenizer/added_tokens.json",
    "tokenizer/chat_template.jinja",
    "tokenizer/merges.txt",
    "tokenizer/special_tokens_map.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "tokenizer/vocab.json",
)

WEIGHT_FILES = (
    ("text_encoder/model.safetensors", "text_encoder"),
    ("unet/diffusion_pytorch_model.safetensors", "denoiser"),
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


def peak_rss_mb() -> float | None:
    try:
        raw = float(resource.getrusage(resource.RUSAGE_SELF).ru_maxrss)
        if sys.platform != "darwin":
            raw *= 1024.0
        return raw / (1024.0 * 1024.0)
    except Exception:
        return None


def mps_allocated_mb() -> float | None:
    try:
        import torch

        if hasattr(torch, "mps") and hasattr(torch.mps, "driver_allocated_memory"):
            return float(torch.mps.driver_allocated_memory()) / (1024.0 * 1024.0)
    except Exception:
        return None
    return None


def fmt_mb(value: float | None) -> str:
    return f"{value:.1f}" if value is not None else "unknown"


def to_rgb(image: Any) -> Any:
    """Flatten transparency over white and return an RGB PIL image."""
    from PIL import Image, ImageOps

    image = ImageOps.exif_transpose(image)
    if image.mode in ("RGBA", "LA", "PA") or (
        image.mode == "P" and "transparency" in image.info
    ):
        rgba = image.convert("RGBA")
        image = Image.alpha_composite(
            Image.new("RGBA", rgba.size, (255, 255, 255, 255)), rgba
        )
    return image.convert("RGB").copy()


class DreamLiteWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.device: str = "cpu"
        self.snapshot_root: Path | None = None
        atexit.register(self.cleanup)

    def _clear_mps_cache(self) -> None:
        try:
            import torch

            if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
                torch.mps.empty_cache()
        except Exception:
            pass

    def load(self) -> None:
        logger = log()
        started = time.monotonic()
        cfg = self.config or model_config()
        repo = str(cfg.get("checkpoint") or DEFAULT_REPO)
        token = os.environ.get("HF_TOKEN") or None

        logger.info("DreamLite repo: %s", repo)
        for filename in SMALL_FILES:
            download_small_file(repo, filename, token=token)
        download_weight_files(repo, list(WEIGHT_FILES), token=token)

        from huggingface_hub import snapshot_download

        snapshot_root = Path(
            snapshot_download(repo_id=repo, local_files_only=True, token=token)
        )
        logger.info(
            "DreamLite weights ready in %.1fs (%s)",
            time.monotonic() - started,
            snapshot_root,
        )

        import torch

        # model_index.json names the UNet as a custom module from the original
        # DreamLite package. Diffusers 0.39 ships the same class under its own
        # module path, so alias it before loading the pipeline.
        import diffusers.models.unets.unet_dreamlite as unet_dreamlite

        sys.modules.setdefault(
            "dreamlite.models.unets.unet_2d_condition_mobile",
            unet_dreamlite,
        )

        from diffusers import DreamLiteMobilePipeline

        dtype = torch.bfloat16
        device = "mps" if torch.backends.mps.is_available() else "cpu"
        logger.info("loading DreamLite Mobile pipeline from %s", snapshot_root)
        pipe = DreamLiteMobilePipeline.from_pretrained(
            str(snapshot_root),
            torch_dtype=dtype,
            local_files_only=True,
            token=token,
        )
        pipe.set_progress_bar_config(disable=True)
        pipe.to(device)

        self.pipe = pipe
        self.device = device
        self.snapshot_root = snapshot_root
        logger.info(
            "DreamLite Mobile ready on %s (%s) in %.1fs "
            "(peak_rss_mb=%.1f, mps_allocated_mb=%s)",
            device,
            dtype,
            time.monotonic() - started,
            peak_rss_mb() or 0.0,
            fmt_mb(mps_allocated_mb()),
        )

    def _load_input_image(self, output_dir: Path, input_image_path: str) -> Any:
        from PIL import Image

        base = output_dir.resolve()
        candidate = (base / Path(input_image_path).name).resolve()
        if base not in candidate.parents and candidate != base:
            raise ValueError("input_image_path escapes output_dir")
        if not candidate.is_file():
            raise FileNotFoundError(f"input image not found: {candidate}")
        with Image.open(candidate) as image:
            return to_rgb(image)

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

        mode = str(spec_get(spec, "mode", default="IMAGE")).lower()
        if mode not in ("image", "edit"):
            raise ValueError(f"unsupported mode for dreamlite: {mode}")
        prompt = str(spec.get("prompt") or "").strip()
        if not prompt:
            raise ValueError("prompt is required")

        default_width = int(param_default(cfg, "width", 1024.0))
        default_height = int(param_default(cfg, "height", 1024.0))
        width = align_dimension(spec.get("width") or default_width, default_width)
        height = align_dimension(spec.get("height") or default_height, default_height)

        default_steps = int(param_default(cfg, "steps", float(DEFAULT_STEPS)))
        default_steps = max(MIN_STEPS, min(MAX_STEPS, default_steps))
        requested_steps = spec.get("steps")
        if requested_steps is None:
            steps = default_steps
        else:
            steps = max(MIN_STEPS, min(MAX_STEPS, int(requested_steps)))

        seed = spec.get("seed")
        if seed is None:
            seed = random.randint(0, 2**32 - 1)
        seed = int(seed) & 0xFFFFFFFF

        reference = None
        if mode == "edit":
            if len(input_image_paths) != 1:
                raise ValueError(
                    "edit mode requires exactly one input image, "
                    f"got {len(input_image_paths)}"
                )
            reference = self._load_input_image(output_dir, input_image_paths[0])

        logger.info(
            "dreamlite generate job=%s mode=%s size=%dx%d seed=%d steps=%d edit=%d",
            job_id,
            mode,
            width,
            height,
            seed,
            steps,
            1 if reference is not None else 0,
        )

        progress(
            job_id,
            "text_encoder",
            detail=(
                "Reading the prompt and picture"
                if reference is not None
                else "Reading the prompt"
            ),
        )
        progress(
            job_id,
            "denoise",
            step=0,
            total_steps=steps,
            detail=f"Diffusing {steps} steps",
        )

        generator = torch.Generator(device="cpu").manual_seed(seed)
        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "height": height,
            "width": width,
            "num_inference_steps": steps,
            "num_images_per_prompt": 1,
            "generator": generator,
            "output_type": "pil",
        }
        if reference is not None:
            kwargs["image"] = reference

        step_count = 0

        def on_unet_step(module: Any, args: Any, output: Any) -> None:
            nonlocal step_count
            step_count += 1
            step = min(step_count, steps)
            progress(
                job_id,
                "denoise",
                step=step,
                total_steps=steps,
                detail=f"Step {step} of {steps}",
                fraction=step / steps,
            )

        hook = self.pipe.unet.register_forward_hook(on_unet_step)
        try:
            with torch.no_grad():
                result = self.pipe(**kwargs)
            images = getattr(result, "images", None)
            if not images:
                raise RuntimeError("DreamLite pipeline returned no images")
            image = images[0]
            progress(job_id, "vae", detail="Writing PNG", fraction=1.0)
            if image.width != width or image.height != height:
                raise RuntimeError(
                    f"unexpected output size {image.width}x{image.height}; "
                    f"expected {width}x{height}"
                )
            artifact = write_png(image, output_dir, "output.png")
        except Exception:
            self._clear_mps_cache()
            raise
        finally:
            hook.remove()

        if step_count != steps:
            logger.warning(
                "dreamlite job=%s ran %d UNet steps, expected %d",
                job_id,
                step_count,
                steps,
            )
        logger.info(
            "dreamlite done job=%s %dx%d in %.1fs steps=%d "
            "(peak_rss_mb=%.1f, mps_allocated_mb=%s)",
            job_id,
            artifact["width"],
            artifact["height"],
            time.monotonic() - started,
            step_count,
            peak_rss_mb() or 0.0,
            fmt_mb(mps_allocated_mb()),
        )
        return artifact

    def cleanup(self) -> None:
        self.pipe = None
        self.snapshot_root = None
        gc.collect()
        self._clear_mps_cache()


if __name__ == "__main__":
    DreamLiteWorker().run()
