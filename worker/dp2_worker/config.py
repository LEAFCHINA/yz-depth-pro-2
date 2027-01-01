"""Configuration constants, platform paths, and model tier registry."""

from __future__ import annotations

import os
import sys
from dataclasses import dataclass
from pathlib import Path

PROTOCOL_VERSION = 1
MAX_MESSAGE_BYTES = 16 * 1024 * 1024  # 16 MiB
DEFAULT_IDLE_TIMEOUT_S = 1800  # 30 minutes
MAX_CAUSAL_SESSIONS = 4
MIN_CACHE_SIZE = 2
MAX_CACHE_SIZE = 16
MAX_IMAGE_DIM = 8192

MUTEX_NAME = r"Local\BAE_DepthPro2_Daemon_v1"
CHECKPOINT_ROOT = "https://ml-site.cdn-apple.com/models/depth-pro-2"

WORKER_DIR = Path(__file__).resolve().parent.parent
THIRD_PARTY_SRC = WORKER_DIR / "third_party" / "ml-depth-pro-2" / "src"


@dataclass(frozen=True)
class TierSpec:
    tier: str
    preset: str
    filename: str
    url: str
    approx_bytes: int


TIER_SPECS: dict[str, TierSpec] = {
    "S": TierSpec(
        tier="S",
        preset="depthpro2-s",
        filename="depthpro2-s-bgcc6f8bg3.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-s-bgcc6f8bg3.pt",
        approx_bytes=97_312_859,
    ),
    "B": TierSpec(
        tier="B",
        preset="depthpro2-b",
        filename="depthpro2-b-xb7m9egktw.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-b-xb7m9egktw.pt",
        approx_bytes=386_124_571,
    ),
    "L": TierSpec(
        tier="L",
        preset="depthpro2-l",
        filename="depthpro2-l-tegstu7fim.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-l-tegstu7fim.pt",
        approx_bytes=1_335_953_363,
    ),
    "H+": TierSpec(
        tier="H+",
        preset="depthpro2-h",
        filename="depthpro2-h-eivtm5w7m5.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-h-eivtm5w7m5.pt",
        approx_bytes=3_488_607_459,
    ),
}

AVAILABLE_TIERS: tuple[str, ...] = ("S", "B", "L", "H+")

FOV_FILENAME = "depthpro2-fov-ew55zg4kq7.pt"
FOV_URL = f"{CHECKPOINT_ROOT}/{FOV_FILENAME}"
FOV_APPROX_BYTES = 93_884_773


def _bae_root_dir() -> Path:
    if sys.platform == "win32":
        local_app_data = os.environ.get("LOCALAPPDATA")
        if local_app_data:
            return Path(local_app_data) / "BAE"
        return Path.home() / "AppData" / "Local" / "BAE"
    if sys.platform == "darwin":
        return Path.home() / "Library" / "Application Support" / "BAE"
    xdg_data = os.environ.get("XDG_DATA_HOME")
    if xdg_data:
        return Path(xdg_data) / "BAE"
    return Path.home() / ".local" / "share" / "BAE"


def _is_populated_data_dir(path: Path) -> bool:
    return path.is_dir() and any(
        (path / marker).exists() for marker in ("config.json", "models", "daemon.json")
    )


def default_base_dir() -> Path:
    for env_key in ("YZ_DP2_DATA_DIR", "DEPTHPRO2_DATA_DIR"):
        override = os.environ.get(env_key, "").strip()
        if override:
            return Path(override)
    bae_root = _bae_root_dir()
    new_dir = bae_root / "YZDepthPro2"
    legacy_dir = bae_root / "DepthPro2"
    if _is_populated_data_dir(new_dir):
        return new_dir
    if _is_populated_data_dir(legacy_dir):
        return legacy_dir
    return new_dir


def default_state_file() -> Path:
    return default_base_dir() / "daemon.json"


def default_lock_file() -> Path:
    return default_base_dir() / "daemon.lock"


def default_log_file() -> Path:
    return default_base_dir() / "worker.log"


def default_models_dir() -> Path:
    override = os.environ.get("DEPTHPRO2_MODEL_DIR")
    if override:
        return Path(override)
    return default_base_dir() / "models"


def downloaded_tiers(models_dir: Path) -> list[str]:
    return [t for t in AVAILABLE_TIERS if (models_dir / TIER_SPECS[t].filename).is_file()]


def is_fov_downloaded(models_dir: Path) -> bool:
    return (models_dir / FOV_FILENAME).is_file()
