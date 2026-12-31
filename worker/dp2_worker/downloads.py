"""Atomic checkpoint downloader with throttled enriched progress callbacks."""

from __future__ import annotations

import logging
import os
import time
import urllib.request
from pathlib import Path
from typing import Any, Callable

LOGGER = logging.getLogger("dp2_worker.downloads")

# Callback signature: (stage, pct, message, extra_fields_dict_or_none)
ProgressFn = Callable[..., None]

CHUNK_BYTES = 64 * 1024  # 64 KiB for responsive ~0.25s progress & cancellation
PROGRESS_INTERVAL_S = 0.25
EMA_ALPHA = 0.35


class DownloadCancelledError(Exception):
    """Raised when the IPC client disconnects mid-download."""


def ensure_checkpoint(
    models_dir: Path,
    filename: str,
    url: str,
    label: str,
    approx_bytes: int,
    *,
    tier: str = "",
    on_progress: ProgressFn | None = None,
) -> Path:
    """Return local path to ``filename``, atomically downloading if missing."""
    models_dir.mkdir(parents=True, exist_ok=True)
    dest = models_dir / filename
    if dest.is_file() and dest.stat().st_size > 0:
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

    req = urllib.request.Request(url, headers={"User-Agent": "BAE-DepthPro2-Worker/0.1"})
    try:
        with urllib.request.urlopen(req, timeout=60) as resp:
            content_len = resp.headers.get("Content-Length")
            total = int(content_len) if content_len and content_len.isdigit() else 0
            est_total = total if total > 0 else int(approx_bytes or 0)
            emit(0, f"Downloading {label}...", 0, total, 0.0)
            last_emit = time.monotonic()

            with open(tmp, "wb") as out:
                while True:
                    chunk = resp.read(CHUNK_BYTES)
                    if not chunk:
                        break
                    out.write(chunk)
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
        os.replace(tmp, dest)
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
        LOGGER.info("Finished downloading %s (%d bytes in %.2fs)", label, downloaded, elapsed)
        return dest
    except BaseException:
        if tmp.exists():
            try:
                tmp.unlink()
            except OSError as exc:
                LOGGER.warning("Failed to remove partial file %s: %s", tmp, exc)
        raise
