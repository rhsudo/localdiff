#!/usr/bin/env python3
"""ACE-Step 1.5 XL Turbo music worker for localdiff.

Loads ACE-Music/acestep-v15-xl-turbo-diffusers (ACE-Step 5B turbo DiT, Qwen3 text
encoder, condition encoder with baked-in silence latent, 48 kHz stereo VAE) from
the HF cache and generates MP3 music from prompt, lyrics, and duration.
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
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        run_step_progress,
        spec_get,
        write_mp3,
    )
except ImportError:  # uv run workers/ace_step.py
    from common import (  # type: ignore[no-redef]
        Worker,
        download_small_file,
        download_weight_files,
        log,
        model_config,
        param_default,
        progress,
        run_step_progress,
        spec_get,
        write_mp3,
    )

DEFAULT_REPO = "ACE-Music/acestep-v15-xl-turbo-diffusers"
DEFAULT_SAMPLE_RATE = 48000
MIN_DURATION = 10.0
MAX_DURATION = 240.0

SMALL_FILES = (
    "model_index.json",
    "scheduler/scheduler_config.json",
    "condition_encoder/config.json",
    "text_encoder/config.json",
    "tokenizer/added_tokens.json",
    "tokenizer/chat_template.jinja",
    "tokenizer/merges.txt",
    "tokenizer/special_tokens_map.json",
    "tokenizer/tokenizer.json",
    "tokenizer/tokenizer_config.json",
    "tokenizer/vocab.json",
    "transformer/config.json",
    "transformer/diffusion_pytorch_model.safetensors.index.json",
    "vae/config.json",
)

WEIGHT_FILES = (
    ("condition_encoder/diffusion_pytorch_model.safetensors", "condition_encoder"),
    ("text_encoder/model.safetensors", "text_encoder"),
    ("transformer/diffusion_pytorch_model-00001-of-00002.safetensors", "denoiser"),
    ("transformer/diffusion_pytorch_model-00002-of-00002.safetensors", "denoiser"),
    ("vae/diffusion_pytorch_model.safetensors", "vae"),
)


def clamp_duration(value: Any, fallback: float = 120.0) -> float:
    try:
        numeric = float(value)
    except (TypeError, ValueError):
        numeric = fallback
    return max(MIN_DURATION, min(MAX_DURATION, numeric))


class AceStepWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.device = "cpu"
        self.dtype: Any = None
        self.sample_rate = DEFAULT_SAMPLE_RATE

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
        logger.info("ACE-Step repo: %s", repo)

        for filename in SMALL_FILES:
            download_small_file(repo, filename, token=token)
        download_weight_files(repo, list(WEIGHT_FILES), token=token)

        import torch
        from diffusers import AceStepPipeline

        dtype = self._pick_dtype()
        device = "mps" if torch.backends.mps.is_available() else "cpu"
        logger.info("loading ACE-Step pipeline on %s with %s", device, dtype)
        pipe = AceStepPipeline.from_pretrained(
            repo,
            dtype=dtype,
            local_files_only=True,
            token=token,
        )
        pipe.set_progress_bar_config(disable=True)
        if hasattr(pipe, "vae") and hasattr(pipe.vae, "enable_tiling"):
            pipe.vae.enable_tiling()
        pipe.to(device)

        self.pipe = pipe
        self.device = device
        self.dtype = dtype
        self.sample_rate = int(getattr(pipe, "sample_rate", DEFAULT_SAMPLE_RATE))
        logger.info(
            "ACE-Step 1.5 XL Turbo ready on %s (%s, %d Hz)",
            device,
            dtype,
            self.sample_rate,
        )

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
        cfg = self.config or {}
        mode = str(spec_get(spec, "mode", default="AUDIO")).lower()
        if mode != "audio":
            raise ValueError(f"unsupported mode for ace-step: {mode}")

        prompt = str(spec.get("prompt") or "").strip()
        if not prompt:
            raise ValueError("prompt is required")
        lyrics = str(spec_get(spec, "lyrics", default="") or "").strip()
        if not lyrics:
            lyrics = "[Instrumental]"
        language = str(
            spec_get(spec, "vocalLanguage", "vocal_language")
            or spec_get(spec, "language")
            or "en"
        )

        default_steps = int(param_default(cfg, "steps", 8.0))
        step_value = spec.get("steps")
        steps = max(1, min(20, int(step_value) if step_value is not None else default_steps))

        default_duration = float(param_default(cfg, "duration_s", 120.0))
        duration_value = spec_get(spec, "durationS", "duration_s")
        duration = clamp_duration(
            duration_value if duration_value is not None else default_duration,
            default_duration,
        )

        seed = spec.get("seed")
        if seed is None:
            seed = random.randint(0, 2**32 - 1)
        seed = int(seed) & 0xFFFFFFFF

        logger.info(
            "ace-step generate job=%s steps=%d duration=%.1fs seed=%d language=%s lyrics=%d chars",
            job_id,
            steps,
            duration,
            seed,
            language,
            len(lyrics),
        )
        progress(job_id, "condition_encoder", detail="Reading the lyrics")
        progress(job_id, "text_encoder", detail="Reading the prompt")
        generator = torch.Generator(device="cpu").manual_seed(seed)
        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "lyrics": lyrics,
            "audio_duration": duration,
            "vocal_language": language,
            "num_inference_steps": steps,
            "guidance_scale": 1.0,
            "shift": 3.0,
            "generator": generator,
            "output_type": "np",
            "callback_on_step_end": run_step_progress(job_id, steps),
            "callback_on_step_end_tensor_inputs": ["latents"],
            "task_type": "text2music",
        }
        bpm = spec_get(spec, "bpm")
        keyscale = spec_get(spec, "keyscale")
        timesignature = spec_get(spec, "timesignature")
        if bpm is not None:
            kwargs["bpm"] = int(bpm)
        if keyscale:
            kwargs["keyscale"] = str(keyscale)
        if timesignature:
            kwargs["timesignature"] = str(timesignature)

        try:
            with torch.no_grad():
                result = self.pipe(**kwargs)
            audio = result.audios[0]
            progress(job_id, "vae", detail="Encoding MP3", fraction=1.0)
            artifact = write_mp3(
                audio,
                output_dir,
                sample_rate=self.sample_rate,
                filename="output.mp3",
            )
        except Exception:
            if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
                try:
                    torch.mps.empty_cache()
                except Exception:
                    pass
            raise
        logger.info(
            "ace-step done job=%s %s in %.1fs",
            job_id,
            artifact,
            time.monotonic() - started,
        )
        return artifact


if __name__ == "__main__":
    AceStepWorker().run()
