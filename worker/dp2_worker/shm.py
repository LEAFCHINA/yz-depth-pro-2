"""Cross-platform shared memory helper (Windows named mapping, POSIX file-backed mmap)."""

from __future__ import annotations

import mmap
import os
import stat
import sys
from contextlib import contextmanager
from typing import Iterator

import numpy as np

from .config import MAX_IMAGE_DIM


def validate_shm_layout(
    shm_name: str,
    shm_size: int,
    width: int,
    height: int,
    in_offset: int,
    out_offset: int,
) -> tuple[int, int]:
    """Validate SHM parameters and return ``(in_bytes, out_bytes)``."""
    if not shm_name or not isinstance(shm_name, str):
        raise ValueError("shm_name must be a non-empty string.")
    if sys.platform != "win32" and not os.path.isabs(shm_name):
        raise ValueError(f"On POSIX, shm_name must be an absolute file path, got {shm_name!r}.")
    if not (1 <= width <= MAX_IMAGE_DIM and 1 <= height <= MAX_IMAGE_DIM):
        raise ValueError(f"Dimensions {width}x{height} out of bounds [1, {MAX_IMAGE_DIM}].")
    if shm_size <= 0:
        raise ValueError("shm_size must be positive.")
    if in_offset < 0 or in_offset % 4 != 0:
        raise ValueError(f"in_offset ({in_offset}) must be non-negative and 4-byte aligned.")
    if out_offset < 0 or out_offset % 64 != 0:
        raise ValueError(f"out_offset ({out_offset}) must be non-negative and 64-byte aligned.")

    in_bytes = width * height * 3 * 4
    out_bytes = width * height * 4
    in_end = in_offset + in_bytes
    out_end = out_offset + out_bytes
    if in_end > shm_size:
        raise ValueError(f"Input range [{in_offset}, {in_end}) exceeds shm_size {shm_size}.")
    if out_end > shm_size:
        raise ValueError(f"Output range [{out_offset}, {out_end}) exceeds shm_size {shm_size}.")
    if not (in_end <= out_offset or out_end <= in_offset):
        raise ValueError(
            f"Input [{in_offset}, {in_end}) and output [{out_offset}, {out_end}) overlap."
        )
    return in_bytes, out_bytes


@contextmanager
def open_shared_memory(shm_name: str, shm_size: int) -> Iterator[mmap.mmap]:
    """Open an existing shared memory region (Windows named mapping or POSIX 0600 file mmap)."""
    if sys.platform == "win32":
        mm = mmap.mmap(-1, shm_size, tagname=shm_name, access=mmap.ACCESS_WRITE)
        try:
            yield mm
        finally:
            mm.close()
        return

    if not os.path.isabs(shm_name):
        raise ValueError(f"POSIX shm_name must be an absolute path: {shm_name!r}.")
    if os.path.islink(shm_name):
        raise PermissionError(f"Refusing to open symlink shared memory path: {shm_name!r}.")

    flags = os.O_RDWR | getattr(os, "O_NOFOLLOW", 0)
    fd = os.open(shm_name, flags)
    try:
        st = os.fstat(fd)
        if not stat.S_ISREG(st.st_mode):
            raise PermissionError(f"Shared memory path is not a regular file: {shm_name!r}.")
        if hasattr(os, "getuid") and st.st_uid != os.getuid():
            raise PermissionError(f"Shared memory file is not owned by current user: {shm_name!r}.")
        if st.st_size < shm_size:
            raise ValueError(
                f"Shared memory file size ({st.st_size}) is smaller than shm_size ({shm_size})."
            )
    except BaseException:
        os.close(fd)
        raise

    with os.fdopen(fd, "r+b", closefd=True) as fh:
        mm = mmap.mmap(fh.fileno(), shm_size, access=mmap.ACCESS_WRITE)
        try:
            yield mm
        finally:
            mm.close()


def read_rgb_f32(mm: mmap.mmap, width: int, height: int, in_offset: int) -> np.ndarray:
    """Read contiguous float32 RGB ``(H, W, 3)`` from SHM into an owned array."""
    count = width * height * 3
    view = np.frombuffer(mm, dtype="<f4", count=count, offset=in_offset)
    # Copy before releasing the view so mm.close() never hits BufferError.
    arr = np.array(view, dtype=np.float32, copy=True).reshape(height, width, 3)
    del view
    return arr


def write_inv_depth_f32(mm: mmap.mmap, inv_depth: np.ndarray, out_offset: int) -> None:
    """Write contiguous float32 inverse depth ``(H, W)`` into SHM at ``out_offset``."""
    flat = np.ascontiguousarray(inv_depth, dtype="<f4").ravel()
    view = np.frombuffer(mm, dtype="<f4", count=flat.size, offset=out_offset)
    view[:] = flat
    del view
