#!/usr/bin/env python3
"""Qwen-Image 2.1 Turbo worker for localdiff.

Loads the Turbo GGUF denoiser + base Qwen-Image 2.1 Turbo text encoder/VAE/processor
from the HF cache, applies the DMD2 Lightning v1.5 LoRA, and runs image generation
or image-conditioned editing. Defaults match the UI (2 steps, 512x512, alignment 32).
"""

from __future__ import annotations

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
        log,
        model_config,
        param_default,
        progress,
        run_step_progress,
        spec_get,
        write_png,
    )
except ImportError:  # uv run workers/qwen_image.py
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
        write_png,
    )

BASE_REPO = os.environ.get("LOCALDIFF_QWEN_BASE_REPO", "Qwen/Qwen-Image-2.1-Turbo")
DEFAULT_GGUF_REPO = "unsloth/Qwen-Image-2.1-Turbo-GGUF"
DEFAULT_QUANT = "Q4_K_M"
DEFAULT_LORA = "linoyts/Qwen-Image-2.1-DMD2-2steps|pytorch_lora_weights_v1_5.safetensors"
LORA_ADAPTER_NAME = "dmd2"

ALIGNMENT = 32
MIN_DIM = 256
MAX_DIM = 2048

# Files from the base diffusers repo needed to build the pipeline. Transformer
# weights are deliberately excluded: the GGUF denoiser is loaded separately.
BASE_REPO_FILES = (
    "model_index.json",
    "scheduler/scheduler_config.json",
    "transformer/config.json",
    "processor/chat_template.jinja",
    "processor/processor_config.json",
    "processor/tokenizer.json",
    "processor/tokenizer_config.json",
    "text_encoder/config.json",
    "text_encoder/generation_config.json",
    "vae/config.json",
)


def align_dimension(value: Any, fallback: int = 512) -> int:
    """Port of main.js G(e, 32): clamp 256..2048, round to 16, floor to 32."""
    try:
        raw = int(value)
    except (TypeError, ValueError):
        raw = fallback
    rounded = ((max(MIN_DIM, min(MAX_DIM, raw)) + 8) // 16) * 16
    rounded = max(MIN_DIM, min(MAX_DIM, rounded))
    return max(ALIGNMENT, (rounded // ALIGNMENT) * ALIGNMENT)


def parse_lora(spec: str) -> tuple[str, str]:
    repo, _, filename = spec.partition("|")
    if not filename:
        filename = "pytorch_lora_weights_v1_5.safetensors"
    return repo, filename


def resolve_gguf(checkpoint: str, quant: str) -> tuple[str, str]:
    if checkpoint.endswith(".gguf") and "|" in checkpoint:
        repo, _, filename = checkpoint.partition("|")
        return repo, filename
    return checkpoint, f"qwen-image-2.1-turbo-{quant}.gguf"


def dequantize_non_linear_gguf_parameters(transformer: Any, dtype: Any) -> int:
    """Materialize GGUF parameters outside GGUFLinear (e.g. RMSNorm weights) in compute dtype.

    Diffusers' GGUF loader stores BF16 GGUF tensors as raw-byte GGUFParameters and only
    replaces nn.Linear modules with GGUFLinear, which dequantize on forward. Non-linear
    parameters such as txt_in.text_norm.weight would otherwise stay raw uint8 bytes and
    fail shape checks in the forward pass.
    """
    import torch
    from diffusers.quantizers.gguf.utils import (
        GGUFLinear,
        GGUFParameter,
        dequantize_gguf_tensor,
    )

    converted = 0
    for module in transformer.modules():
        if isinstance(module, GGUFLinear):
            continue
        for name, param in list(module._parameters.items()):
            if isinstance(param, GGUFParameter):
                dense = dequantize_gguf_tensor(param).to(dtype)
                module._parameters[name] = torch.nn.Parameter(dense, requires_grad=False)
                converted += 1
    return converted


class QwenImageWorker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.device: str = "cpu"
        self.dtype: Any = None
        self.config_defaults = self.config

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
        checkpoint = str(cfg.get("checkpoint") or DEFAULT_GGUF_REPO)
        quant = str(cfg.get("quant") or DEFAULT_QUANT)
        lora_repo, lora_weight = parse_lora(str(cfg.get("lora") or DEFAULT_LORA))
        gguf_repo, gguf_file = resolve_gguf(checkpoint, quant)
        base_repo = BASE_REPO
        token = os.environ.get("HF_TOKEN") or None

        logger.info("base repo: %s", base_repo)
        logger.info("GGUF denoiser: %s/%s", gguf_repo, gguf_file)
        logger.info("LoRA: %s/%s", lora_repo, lora_weight)

        for filename in BASE_REPO_FILES:
            download_small_file(base_repo, filename, token=token)

        gguf_path = download_file(gguf_repo, gguf_file, "denoiser", token=token)
        download_file(base_repo, "text_encoder/model.safetensors", "text_encoder", token=token)
        download_file(base_repo, "vae/diffusion_pytorch_model.safetensors", "vae", token=token)
        download_file(lora_repo, lora_weight, "lora", token=token)

        import torch
        from diffusers import (
            FlowMatchEulerDiscreteScheduler,
            GGUFQuantizationConfig,
            QwenImage21Pipeline,
            QwenImage21Transformer2DModel,
        )

        dtype = self._pick_dtype()
        device = "mps" if torch.backends.mps.is_available() else "cpu"
        logger.info("loading GGUF transformer on %s with %s", device, dtype)

        transformer = QwenImage21Transformer2DModel.from_single_file(
            str(gguf_path),
            quantization_config=GGUFQuantizationConfig(compute_dtype=dtype),
            config=base_repo,
            subfolder="transformer",
            dtype=dtype,
            local_files_only=True,
            token=token,
        )
        converted = dequantize_non_linear_gguf_parameters(transformer, dtype)
        logger.info("dequantized %d non-linear GGUF parameters", converted)

        logger.info("loading pipeline components from %s", base_repo)
        pipe = QwenImage21Pipeline.from_pretrained(
            base_repo,
            transformer=transformer,
            dtype=dtype,
            local_files_only=True,
            token=token,
        )

        logger.info("loading DMD2 Lightning LoRA %s", lora_weight)
        pipe.load_lora_weights(
            lora_repo,
            weight_name=lora_weight,
            adapter_name=LORA_ADAPTER_NAME,
            local_files_only=True,
            token=token,
        )
        pipe.scheduler = FlowMatchEulerDiscreteScheduler.from_config(
            pipe.scheduler.config,
            use_dynamic_shifting=False,
            shift=1.0,
            shift_terminal=None,
        )
        pipe.set_progress_bar_config(disable=True)
        pipe.to(device)

        self.pipe = pipe
        self.device = device
        self.dtype = dtype
        logger.info("Qwen-Image 2.1 Turbo ready on %s (%s)", device, dtype)

    def _load_input_image(self, output_dir: Path, input_image_path: str | None) -> Any | None:
        if not input_image_path:
            return None
        from PIL import Image

        base = output_dir.resolve()
        candidate = (base / Path(input_image_path).name).resolve()
        if base not in candidate.parents and candidate != base:
            raise ValueError("input_image_path escapes output_dir")
        if not candidate.is_file():
            raise FileNotFoundError(f"input image not found: {candidate}")
        with Image.open(candidate) as image:
            return image.convert("RGBA")

    def _load_input_images(
        self, output_dir: Path, input_image_paths: list[str]
    ) -> list[Any]:
        images: list[Any] = []
        for input_image_path in input_image_paths:
            image = self._load_input_image(output_dir, input_image_path)
            if image is not None:
                images.append(image)
        return images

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
        start = time.monotonic()
        cfg_defaults = self.config_defaults

        mode = str(spec_get(spec, "mode", default="IMAGE")).lower()
        if mode not in ("image", "edit"):
            raise ValueError(f"unsupported mode for qwen: {mode}")
        prompt = str(spec.get("prompt") or "").strip()
        if not prompt:
            raise ValueError("prompt is required")
        negative_prompt = str(
            spec_get(spec, "negativePrompt", "negative_prompt", "") or ""
        ).strip()

        default_steps = int(param_default(cfg_defaults, "steps", 2.0))
        steps = spec.get("steps")
        steps = max(1, min(50, int(steps) if steps is not None else default_steps))

        default_width = int(param_default(cfg_defaults, "width", 512.0))
        default_height = int(param_default(cfg_defaults, "height", 512.0))
        width = align_dimension(spec.get("width") or default_width, default_width)
        height = align_dimension(spec.get("height") or default_height, default_height)

        default_cfg = float(param_default(cfg_defaults, "cfg", 4.0))
        cfg_value = spec.get("cfg")
        cfg_value = float(cfg_value) if cfg_value is not None else default_cfg
        # DMD2 bakes guidance into the LoRA: only run CFG when a negative prompt is given.
        true_cfg_scale = cfg_value if negative_prompt else 1.0

        lora_scale = spec_get(spec, "loraScale", "lora_scale")
        if lora_scale is None:
            lora_scale = param_default(cfg_defaults, "lora_scale", 1.0)
        lora_scale = max(0.0, min(2.0, float(lora_scale)))

        seed = spec.get("seed")
        if seed is None:
            seed = random.randint(0, 2**32 - 1)
        seed = int(seed) & 0xFFFFFFFF

        condition_images = self._load_input_images(output_dir, input_image_paths)
        if mode == "edit" and not condition_images:
            raise ValueError("edit mode requires an input image")

        logger.info(
            "qwen generate job=%s mode=%s steps=%d size=%dx%d seed=%d cfg=%.2f(scale=%.2f) edit=%d",
            job_id,
            mode,
            steps,
            width,
            height,
            seed,
            cfg_value,
            true_cfg_scale,
            len(condition_images),
        )

        progress(job_id, "text_encoder", detail="Reading the prompt")
        if condition_images:
            progress(
                job_id,
                "vision_encoder",
                detail=(
                    "Reading the picture"
                    if len(condition_images) == 1
                    else f"Reading {len(condition_images)} pictures"
                ),
            )

        # DMD2 Lightning v1.5 uses fixed sigmas [1.0, 0.5] at 2 steps. For other
        # user-chosen step counts, spread the same schedule endpoints linearly.
        sigmas = [1.0 - index / steps for index in range(steps)]
        generator = torch.Generator(device="cpu").manual_seed(seed)

        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "height": height,
            "width": width,
            "num_inference_steps": steps,
            "sigmas": sigmas,
            "true_cfg_scale": true_cfg_scale,
            "generator": generator,
            "callback_on_step_end": run_step_progress(job_id, steps),
            "callback_on_step_end_tensor_inputs": ["latents"],
            "output_type": "pil",
            "output_resolution": max(width, height),
            "use_kv_cache": True,
        }
        if negative_prompt:
            kwargs["negative_prompt"] = negative_prompt
        if condition_images:
            kwargs["image"] = condition_images

        self.pipe.set_adapters([LORA_ADAPTER_NAME], adapter_weights=[lora_scale])
        try:
            with torch.no_grad():
                result = self.pipe(**kwargs)
            image = result.images[0]
            progress(job_id, "vae", detail="Writing PNG", fraction=1.0)
            artifact = write_png(image, output_dir, "output.png")
        except Exception:
            if hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
                try:
                    torch.mps.empty_cache()
                except Exception:
                    pass
            raise

        logger.info(
            "qwen done job=%s %dx%d in %.1fs",
            job_id,
            artifact["width"],
            artifact["height"],
            time.monotonic() - start,
        )
        return artifact


if __name__ == "__main__":
    QwenImageWorker().run()
