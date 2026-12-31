"""Atomic checkpoint downloader with SHA-256 verification and ~0.25s progress callbacks."""

from __future__ import annotations

import hashlib
import logging
import os
import threading
import time
import urllib.request
from dataclasses import dataclass
from pathlib import Path
from typing import Any, Callable

LOGGER = logging.getLogger("dp2_worker.downloads")

# Callback signature: (stage, pct, message, extra_fields_dict_or_none)
ProgressFn = Callable[..., None]

CHECKPOINT_ROOT = "https://ml-site.cdn-apple.com/models/depth-pro-2"
CHUNK_BYTES = 64 * 1024  # 64 KiB for responsive ~0.25s progress & cancellation
HASH_CHUNK_BYTES = 1024 * 1024  # 1 MiB for fast local SHA-256 verification
PROGRESS_INTERVAL_S = 0.25
EMA_ALPHA = 0.35


@dataclass(frozen=True)
class CheckpointSpec:
    tier: str
    filename: str
    url: str
    expected_bytes: int
    sha256: str


# Ground-truth byte sizes and SHA-256 digests verified against official Apple CDN `.pt` weights.
CHECKPOINT_SPECS: dict[str, CheckpointSpec] = {
    "S": CheckpointSpec(
        tier="S",
        filename="depthpro2-s-bgcc6f8bg3.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-s-bgcc6f8bg3.pt",
        expected_bytes=97_312_859,
        sha256="23ce46c7b39678e2e9d6983fbcfa2366e0f691ffedc300f6cb3efa082f2fc590",
    ),
    "B": CheckpointSpec(
        tier="B",
        filename="depthpro2-b-xb7m9egktw.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-b-xb7m9egktw.pt",
        expected_bytes=386_124_571,
        sha256="172a7bf6c3e2078a31b56f47148f861e25961f5bb0247b999fd7bad9f1036aae",
    ),
    "L": CheckpointSpec(
        tier="L",
        filename="depthpro2-l-tegstu7fim.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-l-tegstu7fim.pt",
        expected_bytes=1_335_953_363,
        sha256="24d717ae51d75a14e3c4c15699c5453129d4e8907cdc53dd756d0d5265f3e769",
    ),
    "H+": CheckpointSpec(
        tier="H+",
        filename="depthpro2-h-eivtm5w7m5.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-h-eivtm5w7m5.pt",
        expected_bytes=3_488_607_459,
        sha256="ae39cfb7b08539f84db4a1e550761716adffb570d5c9ac3aa43a84a818340a2a",
    ),
    "FoV": CheckpointSpec(
        tier="FoV",
        filename="depthpro2-fov-ew55zg4kq7.pt",
        url=f"{CHECKPOINT_ROOT}/depthpro2-fov-ew55zg4kq7.pt",
        expected_bytes=93_884_773,
        sha256="37fd480f30883879bfed412716fc26e6f5fdd1dbc22fe7a3e37fa659a0a817c4",
    ),
}

_verified_lock = threading.Lock()
_verified_cache: dict[tuple[str, int, int], str] = {}


class DownloadCancelledError(Exception):
    """Raised when the IPC client disconnects mid-download."""


class ChecksumMismatchError(RuntimeError):
    """Raised when a downloaded or existing checkpoint fails size/SHA-256 verification."""


class DownloadRequiredError(Exception):
    """Raised when required weights are missing and allow_download is False."""

    def __init__(self, missing: list[dict[str, Any]], models_dir: str):
        self.missing = missing
        self.models_dir = models_dir
        super().__init__(
            "Model weights are not downloaded yet; user confirmation is required before "
            "downloading (Apple LICENSE_MODEL: non-commercial research only)."
        )


def clear_verified_cache() -> None:
    """Clear the in-process local checkpoint SHA-256 cache (primarily for tests)."""
    with _verified_lock:
        _verified_cache.clear()


def missing_checkpoints(
    models_dir: Path,
    tier: str,
    fov_mode: str = "auto",
    *,
    include_tier: bool = True,
    include_fov: bool = True,
) -> list[dict[str, Any]]:
    """Return metadata dicts for required checkpoints not present (or empty) in ``models_dir``."""
    keys: list[str] = []
    if include_tier:
        if tier not in CHECKPOINT_SPECS or tier == "FoV":
            raise ValueError(f"Unsupported tier {tier!r}.")
        keys.append(tier)
    if include_fov and fov_mode == "auto":
        keys.append("FoV")

    missing: list[dict[str, Any]] = []
    for key in keys:
        spec = CHECKPOINT_SPECS[key]
        dest = models_dir / spec.filename
        if not (dest.is_file() and dest.stat().st_size > 0):
            missing.append(
                {
                    "tier": spec.tier,
                    "filename": spec.filename,
                    "expected_bytes": spec.expected_bytes,
                    "url": spec.url,
                    "sha256": spec.sha256,
                }
            )
    return missing


def verify_file_sha256(path: Path, expected_sha256: str, expected_bytes: int = 0) -> str:
    """Verify an existing file's size and SHA-256 digest without deleting it on failure."""
    expected = expected_sha256.strip().lower()
    st = path.stat()
    cache_key = (str(path.resolve()), int(st.st_size), int(st.st_mtime_ns))

    with _verified_lock:
        if _verified_cache.get(cache_key) == expected:
            return expected

    if expected_bytes > 0 and st.st_size != expected_bytes:
        raise ChecksumMismatchError(
            f"Local checkpoint {path.name} failed SHA-256 verification "
            f"(size {st.st_size} != expected {expected_bytes} bytes). "
            "Delete the corrupted file and re-download it."
        )

    hasher = hashlib.sha256()
    with open(path, "rb") as fh:
        while True:
            chunk = fh.read(HASH_CHUNK_BYTES)
            if not chunk:
                break
            hasher.update(chunk)
    actual = hasher.hexdigest().lower()

    if actual != expected:
        raise ChecksumMismatchError(
            f"Local checkpoint {path.name} failed SHA-256 verification "
            f"(expected {expected[:12]}..., got {actual[:12]}...). "
            "Delete the corrupted file and re-download it."
        )

    with _verified_lock:
        _verified_cache[cache_key] = actual
    return actual


def ensure_checkpoint(
    models_dir: Path,
    filename: str,
    url: str,
    label: str,
    approx_bytes: int,
    *,
    tier: str = "",
    expected_sha256: str = "",
    on_progress: ProgressFn | None = None,
) -> Path:
    """Return verified local path to ``filename``, downloading atomically if missing."""
    models_dir.mkdir(parents=True, exist_ok=True)
    dest = models_dir / filename
    expected_hex = expected_sha256.strip().lower()
    if not expected_hex and tier in CHECKPOINT_SPECS:
        expected_hex = CHECKPOINT_SPECS[tier].sha256.lower()
    expected_len = int(approx_bytes or 0)

    if dest.is_file() and dest.stat().st_size > 0:
        if expected_hex:
            verify_file_sha256(dest, expected_hex, expected_len)
        return dest

    tmp = models_dir / f"{filename}.{os.getpid()}.part"
    resolved_dir = str(models_dir)
    LOGGER.info("Downloading %s (%s) from %s -> %s", label, tier or "?", url, dest)

    def emit(pct: int, message: str, downloaded: int, total: int, speed_bps: float) -> None:
        if on_progress is None:
            return
        meta: dict[str, Any] = {
            "downloaded_bytes": int(downloaded),
            "total_bytes": int(total),
            "speed_bps": round(float(speed_bps), 2),
            "tier": tier or label,
            "filename": filename,
            "url": url,
            "models_dir": resolved_dir,
        }
        try:
            on_progress("downloading", int(max(0, min(100, pct))), message, meta)
        except OSError as exc:
            raise DownloadCancelledError(f"Client disconnected during download: {exc}") from exc

    t_start = time.monotonic()
    last_emit = t_start
    last_bytes = 0
    downloaded = 0
    speed_bps = 0.0
    total = 0
    hasher = hashlib.sha256()

    req = urllib.request.Request(url, headers={"User-Agent": "BAE-DepthPro2-Worker/0.1"})
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            content_len = resp.headers.get("Content-Length")
            total = int(content_len) if content_len and content_len.isdigit() else 0
            est_total = total if total > 0 else expected_len
            emit(0, f"Downloading {label}...", 0, total, 0.0)
            last_emit = time.monotonic()

            with open(tmp, "wb") as out:
                while True:
                    chunk = resp.read(CHUNK_BYTES)
                    if not chunk:
                        break
                    out.write(chunk)
                    hasher.update(chunk)
                    downloaded += len(chunk)
                    now = time.monotonic()
                    dt = now - last_emit
                    if dt >= PROGRESS_INTERVAL_S:
                        inst_speed = (downloaded - last_bytes) / dt
                        if speed_bps <= 0.0:
                            speed_bps = inst_speed
                        else:
                            speed_bps = EMA_ALPHA * inst_speed + (1.0 - EMA_ALPHA) * speed_bps
                        pct = min(99, int(downloaded * 100 / est_total)) if est_total > 0 else 0
                        mb_done = downloaded / (1024 * 1024)
                        if total > 0:
                            mb_total = total / (1024 * 1024)
                            msg = f"Downloading {label} ({mb_done:.1f} / {mb_total:.1f} MB)..."
                        else:
                            msg = f"Downloading {label} ({mb_done:.1f} MB)..."
                        emit(pct, msg, downloaded, total, speed_bps)
                        last_emit = now
                        last_bytes = downloaded
                out.flush()
                os.fsync(out.fileno())

        if downloaded == 0:
            raise RuntimeError(f"Empty download for {label} from {url}.")

        if expected_len > 0 and downloaded != expected_len:
            raise ChecksumMismatchError(
                f"Downloaded {filename} failed SHA-256 verification "
                f"(size {downloaded} != expected {expected_len} bytes). Partial file deleted."
            )

        actual_hex = hasher.hexdigest().lower()
        if expected_hex and actual_hex != expected_hex:
            raise ChecksumMismatchError(
                f"Downloaded {filename} failed SHA-256 verification "
                f"(expected {expected_hex[:12]}..., got {actual_hex[:12]}...). "
                "Partial file deleted."
            )

        os.replace(tmp, dest)
        st = dest.stat()
        if expected_hex:
            with _verified_lock:
                _verified_cache[(str(dest.resolve()), int(st.st_size), int(st.st_mtime_ns))] = actual_hex

        elapsed = max(time.monotonic() - t_start, 1e-3)
        final_speed = downloaded / elapsed if speed_bps <= 0.0 else speed_bps
        final_total = total if total > 0 else downloaded
        emit(
            100,
            f"Downloaded {label} ({downloaded / (1024 * 1024):.1f} MB).",
            downloaded,
            final_total,
            final_speed,
        )
        LOGGER.info(
            "Finished downloading %s (%d bytes, sha256=%s..., %.2fs)",
            label,
            downloaded,
            actual_hex[:12],
            elapsed,
        )
        return dest
    except BaseException:
        if tmp.exists():
            try:
                tmp.unlink()
            except OSError as exc:
                LOGGER.warning("Failed to remove partial file %s: %s", tmp, exc)
        raise
