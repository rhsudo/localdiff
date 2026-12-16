#!/usr/bin/env python3
"""Wan 2.1 T2V-1.3B worker for localdiff.

Loads Wan-AI/Wan2.1-T2V-1.3B-Diffusers (UMT5 text encoder, 1.3B video DiT, Wan VAE)
from the HF cache, runs text-to-video on MPS, and writes a 16 fps H.264/yuv420p MP4.
"""

from __future__ import annotations

import os
import random
import time
from pathlib import Path
from typing import Any

try:  # pragma: no cover - script vs module import
    from .common import (
        Worker,
        download_file,
        download_small_file,
        log,
        model_config,
        param_default,
        progress,
        run_step_progress,
        spec_get,
        write_mp4,
    )
except ImportError:  # uv run workers/wan.py
    from common import (  # type: ignore[no-redef]
        Worker,
        download_file,
        download_small_file,
        log,
        model_config,
        param_default,
        progress,
        run_step_progress,
        spec_get,
        write_mp4,
    )

DEFAULT_REPO = "Wan-AI/Wan2.1-T2V-1.3B-Diffusers"
VIDEO_FPS = 16
MIN_DIM = 256
MAX_DIM = 1280
DIM_ALIGNMENT = 16

SMALL_FILES = (
    "model_index.json",
    "scheduler/scheduler_config.json",
    "text_encoder/config.json",
    "text_encoder/model.safetensors.index.json",
    "tokenizer/special_tokens_map.json",
    "tokenizer/spiece.model",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "transformer/config.json",
    "transformer/diffusion_pytorch_model.safetensors.index.json",
    "vae/config.json",
)

WEIGHT_FILES = (
    ("transformer/diffusion_pytorch_model-00001-of-00002.safetensors", "denoiser"),
    ("transformer/diffusion_pytorch_model-00002-of-00002.safetensors", "denoiser"),
    ("text_encoder/model-00001-of-00005.safetensors", "text_encoder"),
    ("text_encoder/model-00002-of-00005.safetensors", "text_encoder"),
    ("text_encoder/model-00003-of-00005.safetensors", "text_encoder"),
    ("text_encoder/model-00004-of-00005.safetensors", "text_encoder"),
    ("text_encoder/model-00005-of-00005.safetensors", "text_encoder"),
    ("vae/diffusion_pytorch_model.safetensors", "vae"),
)


def _weight_file_sizes(repo: str, token: str | None) -> dict[str, int]:
    """Fetch remote file sizes so sharded parts report one aggregate progress bar."""
    from huggingface_hub import HfApi

    try:
        info = HfApi().model_info(repo_id=repo, files_metadata=True, token=token)
    except Exception as exc:  # fall back to per-file progress if metadata is unavailable
        log().warning("could not fetch Wan weight sizes for aggregate progress: %s", exc)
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


def align_dimension(value: Any, fallback: int = 480) -> int:
    try:
        raw = int(value)
    except (TypeError, ValueError):
        raw = fallback
    clamped = max(MIN_DIM, min(MAX_DIM, raw))
    aligned = (clamped // DIM_ALIGNMENT) * DIM_ALIGNMENT
    return max(MIN_DIM, aligned)


def align_frames(value: Any, fallback: int = 81) -> int:
    try:
        raw = int(value)
    except (TypeError, ValueError):
        raw = fallback
    raw = max(1, min(81, raw))
    # Wan VAE temporal factor is 4: valid frame counts are 4k + 1.
    return max(1, ((raw - 1) // 4) * 4 + 1)


class WanWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.device = "cpu"
        self.dtype: Any = None

    def _pick_dtype(self) -> Any:
        import torch

        choice = os.environ.get("LOCALDIFF_DTYPE", "bfloat16").lower()
        mapping = {
            "bfloat16": torch.bfloat16,
            "bf16": torch.bfloat16,
            "float16": torch.float16,
            "fp16": torch.float16,
            "float32": torch.float32,
            "fp32": torch.float32,
        }
        return mapping.get(choice, torch.bfloat16)

    def load(self) -> None:
        logger = log()
        cfg = self.config or model_config()
        repo = str(cfg.get("checkpoint") or DEFAULT_REPO)
        token = os.environ.get("HF_TOKEN") or None
        logger.info("Wan repo: %s", repo)

        for filename in SMALL_FILES:
            download_small_file(repo, filename, token=token)
        sizes = _weight_file_sizes(repo, token)
        shards_by_part: dict[str, list[str]] = {}
        for filename, part in WEIGHT_FILES:
            shards_by_part.setdefault(part, []).append(filename)
        part_totals: dict[str, int] = {}
        for part, filenames in shards_by_part.items():
            if all(sizes.get(filename, 0) > 0 for filename in filenames):
                part_totals[part] = sum(sizes[filename] for filename in filenames)
        offsets: dict[str, int] = {}
        for filename, part in WEIGHT_FILES:
            logger.info("downloading %s (%s)", filename, part)
            part_total = part_totals.get(part)
            offset = offsets.get(part, 0) if part_total is not None else 0
            resolved = download_file(
                repo,
                filename,
                part,
                token=token,
                loaded_offset=offset,
                part_total=part_total,
            )
            if part_total is not None:
                offsets[part] = offset + resolved.stat().st_size

        import torch
        from diffusers import AutoencoderKLWan, UniPCMultistepScheduler, WanPipeline

        dtype = self._pick_dtype()
        device = "mps" if torch.backends.mps.is_available() else "cpu"
        logger.info("loading Wan pipeline on %s with %s", device, dtype)

        vae = AutoencoderKLWan.from_pretrained(
            repo,
            subfolder="vae",
            dtype=torch.float32,
            local_files_only=True,
            token=token,
        )
        pipe = WanPipeline.from_pretrained(
            repo,
            vae=vae,
            dtype=dtype,
            local_files_only=True,
            token=token,
        )
        # 1.3B is trained for 480p; Wan's 480p schedule uses flow shift 3.0.
        pipe.scheduler = UniPCMultistepScheduler.from_config(
            pipe.scheduler.config, flow_shift=3.0
        )
        pipe.set_progress_bar_config(disable=True)
        pipe.to(device)

        self.pipe = pipe
        self.device = device
        self.dtype = dtype
        logger.info("Wan 2.1 T2V-1.3B ready on %s (%s)", device, dtype)

    def generate(
        self,
        job_id: str,
        spec: dict[str, Any],
        output_dir: Path,
        input_image_path: str | None,
    ) -> dict[str, Any]:
        if self.pipe is None:
            raise RuntimeError("model is not loaded")
        import torch

        logger = log()
        started = time.monotonic()
        cfg = self.config
        mode = str(spec_get(spec, "mode", default="VIDEO")).lower()
        if mode != "video":
            raise ValueError(f"unsupported mode for wan: {mode}")

        prompt = str(spec.get("prompt") or "").strip()
        if not prompt:
            raise ValueError("prompt is required")
        negative_prompt = str(
            spec_get(spec, "negativePrompt", "negative_prompt", "") or ""
        ).strip()

        default_steps = int(param_default(cfg, "steps", 30.0))
        step_value = spec.get("steps")
        steps = max(1, min(50, int(step_value) if step_value is not None else default_steps))

        default_width = int(param_default(cfg, "width", 832.0))
        default_height = int(param_default(cfg, "height", 480.0))
        width = align_dimension(spec.get("width") or default_width, default_width)
        height = align_dimension(spec.get("height") or default_height, default_height)

        default_frames = int(param_default(cfg, "frames", 81.0))
        frame_value = spec.get("frames")
        frames = align_frames(frame_value if frame_value is not None else default_frames, default_frames)

        default_cfg = float(param_default(cfg, "cfg", 5.0))
        cfg_value = spec.get("cfg")
        guidance_scale = max(0.0, float(cfg_value) if cfg_value is not None else default_cfg)

        seed = spec.get("seed")
        if seed is None:
            seed = random.randint(0, 2**32 - 1)
        seed = int(seed) & 0xFFFFFFFF

        logger.info(
            "wan generate job=%s steps=%d size=%dx%d frames=%d cfg=%.2f seed=%d negative=%s",
            job_id,
            steps,
            width,
            height,
            frames,
            guidance_scale,
            seed,
            bool(negative_prompt),
        )
        progress(job_id, "text_encoder", detail="Reading the prompt")
        generator = torch.Generator(device="cpu").manual_seed(seed)
        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "height": height,
            "width": width,
            "num_frames": frames,
            "num_inference_steps": steps,
            "guidance_scale": guidance_scale,
            "generator": generator,
            "output_type": "np",
            "callback_on_step_end": run_step_progress(job_id, steps),
            "callback_on_step_end_tensor_inputs": ["latents"],
        }
        if negative_prompt:
            kwargs["negative_prompt"] = negative_prompt
        try:
            with torch.no_grad():
                result = self.pipe(**kwargs)
            frames_output = result.frames[0]
            progress(job_id, "vae", detail="Encoding MP4", fraction=1.0)
            artifact = write_mp4(frames_output, output_dir, "output.mp4", fps=VIDEO_FPS)
        except Exception:
            if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
                try:
                    torch.mps.empty_cache()
                except Exception:
                    pass
            raise
        logger.info(
            "wan done job=%s %s in %.1fs",
            job_id,
            artifact,
            time.monotonic() - started,
        )
        return artifact


if __name__ == "__main__":
    WanWorker().run()
