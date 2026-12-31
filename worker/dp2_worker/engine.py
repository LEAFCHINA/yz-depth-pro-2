"""Depth Pro 2 GPU/MPS/CPU inference engine with single-tier residency and causal KV cache."""

from __future__ import annotations

import gc
import logging
import sys
import time
from collections import OrderedDict
from dataclasses import dataclass
from pathlib import Path
from typing import Any

from .config import (
    MAX_CACHE_SIZE,
    MAX_CAUSAL_SESSIONS,
    MIN_CACHE_SIZE,
    THIRD_PARTY_SRC,
    TIER_SPECS,
)
from .downloads import (
    CHECKPOINT_SPECS,
    DownloadRequiredError,
    ProgressFn,
    ensure_checkpoint,
    missing_checkpoints,
)

LOGGER = logging.getLogger("dp2_worker.engine")

# Ensure unmodified Apple ml-depth-pro-2 source is importable.
if str(THIRD_PARTY_SRC) not in sys.path:
    sys.path.insert(0, str(THIRD_PARTY_SRC))

import numpy as np  # noqa: E402
import torch  # noqa: E402
from torch.nn import functional as F  # noqa: E402

from depth_pro_2.model import IMAGENET_MEAN, IMAGENET_STD, PRESETS, DepthPro2  # noqa: E402
from depth_pro_2.network.encoder import KVCache  # noqa: E402
from depth_pro_2.network.fov import FOVEstimator  # noqa: E402


def _load_state_dict(path: Path) -> dict[str, torch.Tensor]:
    try:
        return torch.load(path, map_location="cpu", weights_only=True, mmap=True)
    except RuntimeError:
        return torch.load(path, map_location="cpu", weights_only=True)


def _mps_available() -> bool:
    return bool(hasattr(torch.backends, "mps") and torch.backends.mps.is_available())


def _select_device(requested: str | None) -> torch.device:
    if requested is None or requested == "auto":
        if torch.cuda.is_available():
            return torch.device("cuda")
        if _mps_available():
            return torch.device("mps")
        return torch.device("cpu")
    if requested == "cuda":
        if not torch.cuda.is_available():
            raise RuntimeError("CUDA device requested, but torch.cuda.is_available() is False.")
        return torch.device("cuda")
    if requested == "mps":
        if not _mps_available():
            raise RuntimeError("MPS device requested, but torch.backends.mps.is_available() is False.")
        return torch.device("mps")
    if requested == "cpu":
        return torch.device("cpu")
    raise ValueError(f"Unsupported device {requested!r}; choose auto, cuda, mps, or cpu.")


def _select_precision(device: torch.device) -> torch.dtype:
    if device.type == "cuda":
        return torch.bfloat16
    if device.type == "mps":
        try:
            a = torch.ones((4, 4), device=device, dtype=torch.bfloat16)
            b = a @ a
            if hasattr(torch, "mps"):
                torch.mps.synchronize()
            if torch.isfinite(b).all():
                return torch.bfloat16
        except Exception as exc:  # noqa: BLE001
            LOGGER.warning("MPS bfloat16 probe failed (%s); falling back to float16.", exc)
        return torch.float16
    return torch.float32


@dataclass
class CausalSession:
    cache: KVCache
    last_frame: int
    tier: str
    infer_hw: tuple[int, int]
    cache_size: int
    auto_focal_px: float | None = None


@dataclass(frozen=True)
class InferResult:
    inv_depth: np.ndarray  # contiguous float32 (H, W)
    focal_length_px: float
    inv_depth_min: float
    inv_depth_max: float
    infer_ms: float
    cache_reset: bool
    tier: str
    infer_width: int
    infer_height: int


class DepthPro2Engine:
    """Manages Depth Pro 2 model lifecycle, FoV estimator, and causal KV caches."""

    def __init__(self, models_dir: Path, device: str | None = None):
        self.models_dir = models_dir
        self.device = _select_device(device)
        self.precision = _select_precision(self.device)

        self.model: DepthPro2 | None = None
        self.loaded_tier: str | None = None
        self.fov_model: FOVEstimator | None = None
        self._sessions: OrderedDict[str, CausalSession] = OrderedDict()

        self._mean = torch.tensor(IMAGENET_MEAN, device=self.device, dtype=torch.float32).view(
            1, 3, 1, 1
        )
        self._std = torch.tensor(IMAGENET_STD, device=self.device, dtype=torch.float32).view(
            1, 3, 1, 1
        )

        if self.device.type == "cuda":
            props = torch.cuda.get_device_properties(self.device)
            self.gpu_name = props.name
            self.compute_cap = f"{props.major}.{props.minor}"
            self.vram_total_mb = int(props.total_memory // (1024 * 1024))
        elif self.device.type == "mps":
            self.gpu_name = "Apple Silicon (MPS)"
            self.compute_cap = "mps"
            self.vram_total_mb = self._mps_total_mb()
        else:
            self.gpu_name = "CPU"
            self.compute_cap = "n/a"
            self.vram_total_mb = 0

        LOGGER.info(
            "Engine initialized: device=%s gpu=%s sm=%s precision=%s models_dir=%s",
            self.device,
            self.gpu_name,
            self.compute_cap,
            self.precision,
            self.models_dir,
        )

    def _mps_total_mb(self) -> int:
        try:
            if hasattr(torch, "mps") and hasattr(torch.mps, "recommended_max_memory"):
                return int(torch.mps.recommended_max_memory() // (1024 * 1024))
        except Exception:  # noqa: BLE001
            pass
        return 0

    def _sync_device(self) -> None:
        if self.device.type == "cuda":
            torch.cuda.synchronize(self.device)
        elif self.device.type == "mps" and hasattr(torch, "mps"):
            torch.mps.synchronize()

    def _empty_cache(self) -> None:
        if self.device.type == "cuda":
            torch.cuda.empty_cache()
        elif self.device.type == "mps" and hasattr(torch, "mps") and hasattr(torch.mps, "empty_cache"):
            torch.mps.empty_cache()

    def vram_free_mb(self) -> int:
        if self.device.type == "cuda":
            free_b, _ = torch.cuda.mem_get_info(self.device)
            return int(free_b // (1024 * 1024))
        if self.device.type == "mps":
            try:
                if (
                    hasattr(torch, "mps")
                    and hasattr(torch.mps, "recommended_max_memory")
                    and hasattr(torch.mps, "current_allocated_memory")
                ):
                    rec = torch.mps.recommended_max_memory()
                    used = torch.mps.current_allocated_memory()
                    return int(max(0, rec - used) // (1024 * 1024))
            except Exception:  # noqa: BLE001
                pass
        return 0

    def peak_vram_mb(self) -> float:
        if self.device.type != "cuda":
            return 0.0
        return float(torch.cuda.max_memory_allocated(self.device)) / (1024.0 * 1024.0)

    def status(self) -> dict[str, Any]:
        return {
            "gpu": self.gpu_name,
            "device": self.device.type,
            "vram_free_mb": self.vram_free_mb(),
            "vram_total_mb": self.vram_total_mb,
            "loaded_tier": self.loaded_tier,
        }

    def _release_model(self) -> None:
        if self.model is not None:
            LOGGER.info("Unloading tier %s", self.loaded_tier)
            self.model = None
            self.loaded_tier = None
            self._sessions.clear()
            gc.collect()
            self._empty_cache()

    def ensure_model(self, tier: str, on_progress: ProgressFn | None = None) -> DepthPro2:
        if tier not in TIER_SPECS:
            raise ValueError(f"Unsupported tier {tier!r}; choose from {list(TIER_SPECS)}.")
        if self.model is not None and self.loaded_tier == tier:
            return self.model

        spec = TIER_SPECS[tier]
        ckpt = CHECKPOINT_SPECS[tier]
        ckpt_path = ensure_checkpoint(
            self.models_dir,
            ckpt.filename,
            ckpt.url,
            f"depthpro2-{tier.lower()}",
            ckpt.expected_bytes,
            tier=tier,
            expected_sha256=ckpt.sha256,
            on_progress=on_progress,
        )

        self._release_model()
        if on_progress:
            on_progress("loading", 10, f"Loading Depth Pro 2 {tier} on {self.device.type.upper()}...")

        t0 = time.perf_counter()
        cfg = PRESETS[spec.preset]
        with torch.device(self.device):
            model = DepthPro2(
                backbone_preset=cfg.backbone_preset,
                reassembled_blocks=cfg.reassembled_blocks,
                cross_frame_blocks=cfg.cross_frame_blocks,
                dims_reassemble=cfg.dims_reassemble,
                dim_decoder=cfg.dim_decoder,
                fov=False,
                precision=self.precision,
            )
        state = _load_state_dict(ckpt_path)
        model.load_state_dict(state, strict=True)
        del state
        model = model.to(self.device).eval()
        self._sync_device()

        self.model = model
        self.loaded_tier = tier
        dt_ms = (time.perf_counter() - t0) * 1000.0
        LOGGER.info("Loaded tier %s in %.1f ms (free VRAM %d MB)", tier, dt_ms, self.vram_free_mb())
        if on_progress:
            on_progress("loading", 95, f"Loaded Depth Pro 2 {tier} ({dt_ms:.0f} ms).")
        return model

    def ensure_fov_model(self, on_progress: ProgressFn | None = None) -> FOVEstimator:
        if self.fov_model is not None:
            return self.fov_model

        ckpt = CHECKPOINT_SPECS["FoV"]
        ckpt_path = ensure_checkpoint(
            self.models_dir,
            ckpt.filename,
            ckpt.url,
            "depthpro2-fov",
            ckpt.expected_bytes,
            tier="FoV",
            expected_sha256=ckpt.sha256,
            on_progress=on_progress,
        )
        if on_progress:
            on_progress("loading", 15, f"Loading Depth Pro 2 FoV estimator on {self.device.type.upper()}...")

        t0 = time.perf_counter()
        with torch.device(self.device):
            fov_model = FOVEstimator(precision=self.precision)
        state = _load_state_dict(ckpt_path)
        fov_model.load_state_dict(state, strict=True)
        del state
        fov_model = fov_model.to(self.device).eval()
        self._sync_device()

        self.fov_model = fov_model
        LOGGER.info("Loaded FoV estimator in %.1f ms", (time.perf_counter() - t0) * 1000.0)
        return fov_model

    def clear_cache(self, session_id: str | None = None) -> int:
        if session_id is None:
            cleared = len(self._sessions)
            self._sessions.clear()
        else:
            cleared = 1 if self._sessions.pop(session_id, None) is not None else 0
        if cleared:
            self._empty_cache()
        return cleared

    def _get_or_reset_session(
        self,
        session_id: str,
        tier: str,
        infer_hw: tuple[int, int],
        frame_index: int,
        cache_size: int,
    ) -> tuple[CausalSession, bool]:
        existing = self._sessions.get(session_id)
        if (
            existing is not None
            and existing.tier == tier
            and existing.infer_hw == infer_hw
            and existing.cache_size == cache_size
            and frame_index == existing.last_frame + 1
        ):
            self._sessions.move_to_end(session_id)
            return existing, False

        # Evict oldest sessions when exceeding LRU limit.
        if session_id in self._sessions:
            del self._sessions[session_id]
        evicted = False
        while len(self._sessions) >= MAX_CAUSAL_SESSIONS:
            self._sessions.popitem(last=False)
            evicted = True
        if evicted:
            self._empty_cache()

        sess = CausalSession(
            cache=KVCache(window=cache_size),
            last_frame=frame_index - 1,
            tier=tier,
            infer_hw=infer_hw,
            cache_size=cache_size,
            auto_focal_px=None,
        )
        self._sessions[session_id] = sess
        return sess, True

    @torch.no_grad()
    def infer(
        self,
        rgb_hwc: np.ndarray,
        *,
        tier: str,
        max_long_side: int = 1280,
        temporal_mode: str = "single",
        session_id: str = "",
        frame_index: int = 0,
        cache_size: int = 8,
        fov_mode: str = "auto",
        manual_focal_px: float = 0.0,
        allow_download: bool = False,
        on_progress: ProgressFn | None = None,
    ) -> InferResult:
        if tier not in TIER_SPECS:
            raise ValueError(f"Unsupported tier {tier!r}; choose from {list(TIER_SPECS)}.")
        if temporal_mode not in ("single", "causal"):
            raise ValueError(f"Unsupported temporal_mode {temporal_mode!r}.")
        if fov_mode not in ("auto", "manual"):
            raise ValueError(f"Unsupported fov_mode {fov_mode!r}.")
        if fov_mode == "manual" and not (manual_focal_px > 0.0 and np.isfinite(manual_focal_px)):
            raise ValueError("manual_focal_px must be finite and > 0 when fov_mode == 'manual'.")
        if max_long_side < 0:
            raise ValueError("max_long_side must be >= 0.")
        if frame_index < 0:
            raise ValueError("frame_index must be >= 0.")

        cache_size = max(MIN_CACHE_SIZE, min(MAX_CACHE_SIZE, int(cache_size)))
        height, width = int(rgb_hwc.shape[0]), int(rgb_hwc.shape[1])

        # Compute target inference dimensions preserving aspect ratio.
        long_side = max(width, height)
        if max_long_side > 0 and long_side > max_long_side:
            scale = max_long_side / float(long_side)
            infer_h = max(32, int(round(height * scale)))
            infer_w = max(32, int(round(width * scale)))
        else:
            infer_h, infer_w = height, width

        # Enforce allow_download gate BEFORE unloading existing model or touching network.
        need_tier_file = not (self.model is not None and self.loaded_tier == tier)
        existing_sess = self._sessions.get(session_id or "__default__") if temporal_mode == "causal" else None
        sess_keeps_fov = (
            existing_sess is not None
            and existing_sess.tier == tier
            and existing_sess.infer_hw == (infer_h, infer_w)
            and existing_sess.cache_size == cache_size
            and int(frame_index) == existing_sess.last_frame + 1
            and existing_sess.auto_focal_px is not None
        )
        need_fov_file = (fov_mode == "auto") and (self.fov_model is None) and (not sess_keeps_fov)
        missing = missing_checkpoints(
            self.models_dir,
            tier,
            fov_mode,
            include_tier=need_tier_file,
            include_fov=need_fov_file,
        )
        if missing and not allow_download:
            raise DownloadRequiredError(missing, str(self.models_dir))

        model = self.ensure_model(tier, on_progress=on_progress)

        sess: CausalSession | None = None
        cache_reset = False
        if temporal_mode == "causal":
            sid = session_id or "__default__"
            sess, cache_reset = self._get_or_reset_session(
                sid, tier, (infer_h, infer_w), int(frame_index), cache_size
            )

        fov_model = None
        need_fov = fov_mode == "auto" and (sess is None or sess.auto_focal_px is None)
        if need_fov:
            fov_model = self.ensure_fov_model(on_progress=on_progress)

        self._sync_device()
        t0 = time.perf_counter()

        # Sanitize input RGB [0, 1] and move to device as (1, 3, H, W).
        x = torch.from_numpy(rgb_hwc).to(device=self.device, dtype=torch.float32, non_blocking=False)
        x = torch.nan_to_num(x, nan=0.0, posinf=1.0, neginf=0.0).clamp_(0.0, 1.0)
        x = x.permute(2, 0, 1).unsqueeze(0).contiguous()

        if (infer_h, infer_w) != (height, width):
            x = F.interpolate(
                x, size=(infer_h, infer_w), mode="bilinear", align_corners=False, antialias=True
            )

        x = (x - self._mean) / self._std

        # Focal-normalized inverse depth (1, infer_h, infer_w) -> (infer_h, infer_w).
        inv = model.predict_inverse_depth(x, cache=sess.cache if sess is not None else None)[0]

        if fov_mode == "manual":
            focal_px = float(manual_focal_px)
        elif sess is not None and sess.auto_focal_px is not None:
            focal_px = sess.auto_focal_px
        else:
            assert fov_model is not None
            f_infer = float(fov_model.focal_length_px(x).float().item())
            # Scale focal length back to the original input width coordinate space.
            focal_px = f_infer * (float(width) / float(infer_w))
            if not (np.isfinite(focal_px) and focal_px > 0.0):
                focal_px = float(max(width, height))
            if sess is not None:
                sess.auto_focal_px = focal_px

        if sess is not None:
            sess.last_frame = int(frame_index)

        # Resize back to original (H, W) and sanitize.
        inv = inv.float()
        if (infer_h, infer_w) != (height, width):
            inv = F.interpolate(
                inv.unsqueeze(0).unsqueeze(0),
                size=(height, width),
                mode="bilinear",
                align_corners=False,
            )[0, 0]
        inv = torch.nan_to_num(inv, nan=0.0, posinf=0.0, neginf=0.0).clamp_min_(0.0)
        inv_min = float(inv.min().item())
        inv_max = float(inv.max().item())
        inv_np = inv.contiguous().cpu().numpy().astype("<f4", copy=False)

        self._sync_device()
        infer_ms = (time.perf_counter() - t0) * 1000.0

        return InferResult(
            inv_depth=inv_np,
            focal_length_px=focal_px,
            inv_depth_min=inv_min,
            inv_depth_max=inv_max,
            infer_ms=infer_ms,
            cache_reset=cache_reset,
            tier=tier,
            infer_width=infer_w,
            infer_height=infer_h,
        )

    def shutdown(self) -> None:
        self._release_model()
        if self.fov_model is not None:
            self.fov_model = None
            gc.collect()
            self._empty_cache()
