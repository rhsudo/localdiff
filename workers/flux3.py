#!/usr/bin/env python3
"""FLUX.3 Image Klein worker for localdiff.

Loads the distilled FLUX.3 Image Klein GGUF denoiser from
unsloth/flux-3-image-klein-GGUF, the Qwen3-VL-4B text encoder and VAE from
unsloth/flux-3-image-klein, and the official prompt upsampler from
black-forest-labs/flux-3-image-klein-pup. Supports text-to-image and
single/multi-reference editing (up to 10 references), fixed 16 steps, and
32-pixel aligned sizes.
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
except ImportError:  # uv run workers/flux3.py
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

GGUF_REPO = "unsloth/flux-3-image-klein-GGUF"
BASE_REPO = "unsloth/flux-3-image-klein"
PUP_REPO = "black-forest-labs/flux-3-image-klein-pup"
DEFAULT_QUANT = "UD-Q4_K_XL"

ALIGNMENT = 32
MIN_DIM = 256
MAX_DIM = 2048
FIXED_STEPS = 16
MAX_REFERENCES = 10
MIN_REFERENCE_SIDE = 16

# Small config/tokenizer files from the base diffusers mirror. Transformer
# weights are deliberately excluded: the GGUF denoiser is loaded separately.
BASE_REPO_FILES = (
    "modular_model_index.json",
    "config.json",
    "transformer/config.json",
    "text_encoder/config.json",
    "text_encoder/generation_config.json",
    "text_encoder/preprocessor_config.json",
    "text_encoder/tokenizer.json",
    "text_encoder/tokenizer_config.json",
    "text_encoder/merges.txt",
    "text_encoder/vocab.json",
    "text_encoder/chat_template.json",
    "text_encoder/video_preprocessor_config.json",
    "text_encoder/model.safetensors.index.json",
    "vae/config.json",
)

PUP_REPO_FILES = (
    "config.json",
    "generation_config.json",
    "chat_template.jinja",
    "preprocessor_config.json",
    "processor_config.json",
    "tokenizer.json",
    "tokenizer_config.json",
    "video_preprocessor_config.json",
)

BASE_WEIGHT_FILES = (
    ("text_encoder/model-00001-of-00002.safetensors", "text_encoder"),
    ("text_encoder/model-00002-of-00002.safetensors", "text_encoder"),
    ("vae/diffusion_pytorch_model.safetensors", "vae"),
)

PUP_WEIGHT_FILES = (("model.safetensors", "prompt_upsampler"),)


def align_dimension(value: Any, fallback: int = 1024) -> int:
    """Clamp to 256..2048 and round to the nearest multiple of 32."""
    try:
        raw = int(value)
    except (TypeError, ValueError):
        raw = fallback
    clamped = max(MIN_DIM, min(MAX_DIM, raw))
    aligned = ((clamped + ALIGNMENT // 2) // ALIGNMENT) * ALIGNMENT
    return max(MIN_DIM, min(MAX_DIM, aligned))


def resolve_gguf(checkpoint: str, quant: str) -> tuple[str, str]:
    """Return (repo_id, filename) for the GGUF transformer checkpoint."""
    if "|" in checkpoint:
        repo, _, filename = checkpoint.partition("|")
        return repo, filename
    if checkpoint.endswith(".gguf"):
        return GGUF_REPO, checkpoint
    return checkpoint, f"flux-3-image-klein-{quant}.gguf"


def dequantize_non_linear_gguf_parameters(transformer: Any, dtype: Any) -> int:
    """Materialize GGUF parameters outside GGUFLinear (e.g. RMSNorm weights) in compute dtype.

    Diffusers' GGUF loader stores BF16 GGUF tensors as raw-byte GGUFParameters and only
    replaces nn.Linear modules with GGUFLinear, which dequantize on forward. Non-linear
    parameters such as norm weights would otherwise stay raw uint8 bytes and fail shape
    checks in the forward pass.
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


def disable_block_progress(block: Any) -> None:
    """Disable tqdm bars on a pipeline block and its nested sub-blocks."""
    setter = getattr(block, "set_progress_bar_config", None)
    if setter is not None:
        setter(disable=True)
    sub_blocks = getattr(block, "sub_blocks", None)
    if isinstance(sub_blocks, dict):
        for sub_block in sub_blocks.values():
            disable_block_progress(sub_block)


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


class Flux3Worker(Worker):
    def __init__(self) -> None:
        super().__init__()
        self.pipe: Any = None
        self.transformer: Any = None
        self.device: str = "cpu"
        self.dtype: Any = None
        self.base_root: Path | None = None
        self.pup_root: Path | None = None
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
        checkpoint = str(cfg.get("checkpoint") or GGUF_REPO)
        quant = str(cfg.get("quant") or DEFAULT_QUANT)
        gguf_repo, gguf_file = resolve_gguf(checkpoint, quant)
        token = os.environ.get("HF_TOKEN") or None

        logger.info("FLUX.3 base repo: %s", BASE_REPO)
        logger.info("FLUX.3 GGUF denoiser: %s/%s", gguf_repo, gguf_file)
        logger.info("FLUX.3 prompt upsampler: %s", PUP_REPO)

        for filename in BASE_REPO_FILES:
            download_small_file(BASE_REPO, filename, token=token)
        download_weight_files(BASE_REPO, list(BASE_WEIGHT_FILES), token=token)
        gguf_path = download_file(gguf_repo, gguf_file, "denoiser", token=token)
        for filename in PUP_REPO_FILES:
            download_small_file(PUP_REPO, filename, token=token)
        download_weight_files(PUP_REPO, list(PUP_WEIGHT_FILES), token=token)

        from huggingface_hub import snapshot_download

        base_root = Path(
            snapshot_download(repo_id=BASE_REPO, local_files_only=True, token=token)
        )
        pup_root = Path(
            snapshot_download(repo_id=PUP_REPO, local_files_only=True, token=token)
        )
        logger.info(
            "FLUX.3 weights ready in %.1fs (base=%s, pup=%s)",
            time.monotonic() - started,
            base_root,
            pup_root,
        )

        import torch
        from diffusers import (
            AutoencoderKLFlux2,
            Flux3DistilledModularPipeline,
            Flux3Transformer2DModel,
            GGUFQuantizationConfig,
        )
        from transformers import (
            AutoProcessor,
            Qwen3VLForConditionalGeneration,
            Qwen3_5ForConditionalGeneration,
        )

        dtype = torch.bfloat16
        device = "mps" if torch.backends.mps.is_available() else "cpu"

        logger.info("loading FLUX.3 modular pipeline config from %s", base_root)
        pipe = Flux3DistilledModularPipeline.from_pretrained(
            str(base_root), local_files_only=True, token=token
        )

        logger.info("loading text encoder and tokenizer from %s", base_root)
        text_encoder = Qwen3VLForConditionalGeneration.from_pretrained(
            str(base_root),
            subfolder="text_encoder",
            dtype=dtype,
            local_files_only=True,
            token=token,
        ).eval()
        tokenizer = AutoProcessor.from_pretrained(
            str(base_root),
            subfolder="text_encoder",
            local_files_only=True,
            token=token,
        )

        logger.info("loading VAE from %s", base_root)
        vae = AutoencoderKLFlux2.from_pretrained(
            str(base_root),
            subfolder="vae",
            dtype=dtype,
            local_files_only=True,
            token=token,
        ).eval()

        logger.info("loading prompt upsampler from %s", pup_root)
        prompt_upsampler = Qwen3_5ForConditionalGeneration.from_pretrained(
            str(pup_root),
            dtype=dtype,
            local_files_only=True,
            token=token,
        ).eval()
        prompt_upsampler_processor = AutoProcessor.from_pretrained(
            str(pup_root), local_files_only=True, token=token
        )

        class GgufFlux3Transformer(Flux3Transformer2DModel):
            # GGUFLinear weights are uint8 and Flux3's only unquantized float
            # parameters (norm_q/norm_k) are in _keep_in_fp32_modules, which
            # ModelMixin.dtype skips when inferring the model dtype. Without
            # this override the pipeline casts latents and text embeddings to
            # uint8. GGUFQuantizer knows the real compute dtype.
            @property
            def dtype(self) -> torch.dtype:
                quantizer = getattr(self, "hf_quantizer", None)
                compute_dtype = getattr(quantizer, "compute_dtype", None)
                if compute_dtype is not None:
                    return compute_dtype
                return super().dtype

        logger.info("loading GGUF transformer %s", gguf_path)
        transformer = GgufFlux3Transformer.from_single_file(
            str(gguf_path),
            config=str(base_root),
            subfolder="transformer",
            quantization_config=GGUFQuantizationConfig(compute_dtype=dtype),
            dtype=dtype,
            local_files_only=True,
            token=token,
        )
        converted = dequantize_non_linear_gguf_parameters(transformer, dtype)
        logger.info("dequantized %d non-linear GGUF parameters", converted)

        pipe.update_components(
            transformer=transformer,
            text_encoder=text_encoder,
            tokenizer=tokenizer,
            vae=vae,
            prompt_upsampler=prompt_upsampler,
            prompt_upsampler_processor=prompt_upsampler_processor,
        )
        if pipe.transformer is not transformer:
            raise RuntimeError("failed to register GGUF transformer on FLUX.3 pipeline")
        # ModularPipeline.set_progress_bar_config only reaches top-level
        # blocks; the denoise loop is nested inside the auto core step.
        disable_block_progress(pipe._blocks)
        pipe.to(device)

        self.pipe = pipe
        self.transformer = transformer
        self.device = device
        self.dtype = dtype
        self.base_root = base_root
        self.pup_root = pup_root
        logger.info(
            "FLUX.3 Klein ready on %s (%s) in %.1fs "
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

    def _load_input_images(
        self, output_dir: Path, input_image_paths: list[str]
    ) -> list[Any]:
        images: list[Any] = []
        for input_image_path in input_image_paths:
            images.append(self._load_input_image(output_dir, input_image_path))
        return images

    def generate(
        self,
        job_id: str,
        spec: dict[str, Any],
        output_dir: Path,
        input_image_paths: list[str],
    ) -> dict[str, Any]:
        if self.pipe is None or self.transformer is None:
            raise RuntimeError("model is not loaded")
        import torch

        logger = log()
        started = time.monotonic()
        cfg = self.config or {}

        mode = str(spec_get(spec, "mode", default="IMAGE")).lower()
        if mode not in ("image", "edit"):
            raise ValueError(f"unsupported mode for flux3: {mode}")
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

        images: list[Any] = []
        if mode == "edit":
            if not input_image_paths:
                raise ValueError("edit mode requires an input image")
            if len(input_image_paths) > MAX_REFERENCES:
                raise ValueError(
                    f"edit mode accepts at most {MAX_REFERENCES} reference images, "
                    f"got {len(input_image_paths)}"
                )
            images = self._load_input_images(output_dir, input_image_paths)
            if len(images) > 1:
                for index, image in enumerate(images):
                    if min(image.width, image.height) < MIN_REFERENCE_SIDE:
                        raise ValueError(
                            f"reference image {index + 1} is "
                            f"{image.width}x{image.height}; multi-reference edits "
                            f"require each side to be at least "
                            f"{MIN_REFERENCE_SIDE} px"
                        )

        logger.info(
            "flux3 generate job=%s mode=%s size=%dx%d seed=%d steps=%d edit=%d "
            "prompt_upsampler=auto",
            job_id,
            mode,
            width,
            height,
            seed,
            FIXED_STEPS,
            len(images),
        )

        progress(job_id, "text_encoder", detail="Expanding the prompt")
        if images:
            progress(
                job_id,
                "vision_encoder",
                detail=(
                    "Reading the picture"
                    if len(images) == 1
                    else f"Reading {len(images)} pictures"
                ),
            )
        progress(
            job_id,
            "denoise",
            step=0,
            total_steps=FIXED_STEPS,
            detail=f"Diffusing {FIXED_STEPS} steps",
        )

        generator = torch.Generator(device="cpu").manual_seed(seed)
        kwargs: dict[str, Any] = {
            "prompt": prompt,
            "width": width,
            "height": height,
            "num_inference_steps": FIXED_STEPS,
            "generator": generator,
            "output_type": "pil",
            "output": "images",
        }
        if images:
            kwargs["image"] = images[0] if len(images) == 1 else images

        step_count = 0

        def on_transformer_step(module: Any, args: Any, output: Any) -> None:
            nonlocal step_count
            step_count += 1
            step = min(step_count, FIXED_STEPS)
            progress(
                job_id,
                "denoise",
                step=step,
                total_steps=FIXED_STEPS,
                detail=f"Step {step} of {FIXED_STEPS}",
                fraction=step / FIXED_STEPS,
            )

        hook = self.transformer.register_forward_hook(on_transformer_step)
        try:
            with torch.no_grad():
                result = self.pipe(**kwargs)
            image = result[0]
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

        if step_count != FIXED_STEPS:
            logger.warning(
                "flux3 job=%s ran %d transformer steps, expected %d",
                job_id,
                step_count,
                FIXED_STEPS,
            )
        logger.info(
            "flux3 done job=%s %dx%d in %.1fs steps=%d "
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
        self.transformer = None
        self.base_root = None
        self.pup_root = None
        gc.collect()
        self._clear_mps_cache()


if __name__ == "__main__":
    Flux3Worker().run()
