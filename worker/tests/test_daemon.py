"""Integration tests for the BAE Depth Pro 2 persistent Windows/macOS daemon."""

from __future__ import annotations

import ctypes
import json
import mmap
import os
import socket
import subprocess
import sys
import time
import uuid
from contextlib import contextmanager
from pathlib import Path
from typing import Any, Iterator

import numpy as np
import pytest

WORKER_DIR = Path(__file__).resolve().parent.parent
sys.path.insert(0, str(WORKER_DIR))

from dp2_worker.config import default_models_dir  # noqa: E402
from dp2_worker.protocol import recv_message, send_message  # noqa: E402

_INVALID_HANDLE_VALUE = ctypes.c_void_p(-1).value
_PAGE_READWRITE = 0x04
_FILE_MAP_ALL_ACCESS = 0xF001F


@contextmanager
def win_shm(name: str, size: int) -> Iterator[ctypes.c_void_p]:
    """Create a Windows named pagefile-backed mapping exactly like Rust windows-sys."""
    kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
    kernel32.CreateFileMappingW.argtypes = [
        ctypes.c_void_p,
        ctypes.c_void_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_wchar_p,
    ]
    kernel32.CreateFileMappingW.restype = ctypes.c_void_p
    kernel32.MapViewOfFile.argtypes = [
        ctypes.c_void_p,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_uint32,
        ctypes.c_size_t,
    ]
    kernel32.MapViewOfFile.restype = ctypes.c_void_p
    kernel32.UnmapViewOfFile.argtypes = [ctypes.c_void_p]
    kernel32.CloseHandle.argtypes = [ctypes.c_void_p]

    high = (size >> 32) & 0xFFFFFFFF
    low = size & 0xFFFFFFFF
    hmap = kernel32.CreateFileMappingW(
        _INVALID_HANDLE_VALUE, None, _PAGE_READWRITE, high, low, name
    )
    if not hmap:
        raise OSError(f"CreateFileMappingW failed: {ctypes.get_last_error()}")
    ptr = kernel32.MapViewOfFile(hmap, _FILE_MAP_ALL_ACCESS, 0, 0, size)
    if not ptr:
        err = ctypes.get_last_error()
        kernel32.CloseHandle(hmap)
        raise OSError(f"MapViewOfFile failed: {err}")
    try:
        yield ptr
    finally:
        kernel32.UnmapViewOfFile(ptr)
        kernel32.CloseHandle(hmap)


class _ShmRegion:
    def __init__(self, name: str, write_fn, read_fn):
        self.name = name
        self._write_fn = write_fn
        self._read_fn = read_fn

    def write(self, offset: int, data: bytes) -> None:
        self._write_fn(offset, data)

    def read(self, offset: int, size: int) -> bytes:
        return self._read_fn(offset, size)


@contextmanager
def client_shm(tmp_dir: Path, tag: str, size: int) -> Iterator[_ShmRegion]:
    """Create a cross-platform SHM region matching protocol.md v1.1."""
    if sys.platform == "win32":
        name = f"Local\\bae_dp2_{tag}_{os.getpid()}_{uuid.uuid4().hex[:8]}"
        with win_shm(name, size) as ptr:
            base = ptr if isinstance(ptr, int) else int(ptr.value)

            def _w(off: int, data: bytes) -> None:
                ctypes.memmove(base + off, data, len(data))

            def _r(off: int, n: int) -> bytes:
                return ctypes.string_at(base + off, n)

            yield _ShmRegion(name, _w, _r)
        return

    path = tmp_dir / f"bae_dp2_{tag}_{os.getpid()}_{uuid.uuid4().hex[:8]}.shm"
    flags = os.O_CREAT | os.O_EXCL | os.O_RDWR
    fd = os.open(str(path), flags, 0o600)
    try:
        os.ftruncate(fd, size)
        with os.fdopen(fd, "r+b", closefd=True) as fh:
            mm = mmap.mmap(fh.fileno(), size, access=mmap.ACCESS_WRITE)
            try:
                def _w(off: int, data: bytes) -> None:
                    mm[off : off + len(data)] = data

                def _r(off: int, n: int) -> bytes:
                    return bytes(mm[off : off + n])

                yield _ShmRegion(str(path), _w, _r)
            finally:
                mm.close()
    finally:
        path.unlink(missing_ok=True)


def make_synthetic_corridor(height: int, width: int, shift_px: float = 0.0) -> np.ndarray:
    """Create a synthetic perspective corridor + central near box (sky/far top, near bottom)."""
    ys = np.linspace(0.0, 1.0, height, dtype=np.float32)[:, None]
    xs = np.linspace(0.0, 1.0, width, dtype=np.float32)[None, :]
    xs_shifted = xs + shift_px / float(width)

    rgb = np.zeros((height, width, 3), dtype=np.float32)
    # Sky gradient on top third, textured ground plane below.
    sky = ys < 0.40
    rgb[..., 0] = np.where(sky, 0.55 + 0.25 * ys, 0.35 + 0.30 * ys)
    rgb[..., 1] = np.where(sky, 0.72 + 0.15 * ys, 0.33 + 0.25 * ys)
    rgb[..., 2] = np.where(sky, 0.96 - 0.10 * ys, 0.28 + 0.18 * ys)

    # Perspective converging stripes on floor.
    cx, cy = 0.5 + shift_px / float(width), 0.40
    dx = xs_shifted - cx
    dy = np.maximum(ys - cy, 1e-3)
    floor = ~sky
    tile = ((np.floor((dx / dy) * 4.0) + np.floor(0.8 / dy)) % 2 == 0) & floor
    rgb[tile] *= 0.65

    # Foreground dark-red pillar in lower center.
    pillar = (np.abs(xs_shifted - 0.5) < 0.08) & (ys > 0.32) & (ys < 0.90)
    rgb[pillar] = np.array([0.72, 0.22, 0.18], dtype=np.float32)

    # Subtle side walls with horizontal stripes for crisp depth cues.
    left_wall = (xs_shifted < 0.22) & (ys > 0.15) & (ys < 0.85)
    right_wall = (xs_shifted > 0.78) & (ys > 0.15) & (ys < 0.85)
    walls = left_wall | right_wall
    stripe = (np.floor(ys * 18.0) % 2 == 0) & walls
    rgb[walls] = np.array([0.55, 0.52, 0.48], dtype=np.float32)
    rgb[stripe] *= 0.78

    return np.clip(rgb, 0.0, 1.0).astype("<f4")


def align64(n: int) -> int:
    return (n + 63) & ~63


def wait_for_state(state_file: Path, timeout_s: float = 30.0) -> dict[str, Any]:
    deadline = time.monotonic() + timeout_s
    while time.monotonic() < deadline:
        if state_file.is_file():
            try:
                data = json.loads(state_file.read_text(encoding="utf-8"))
                if data.get("version") == 1 and data.get("port"):
                    return data
            except (OSError, json.JSONDecodeError):
                pass
        time.sleep(0.1)
    raise TimeoutError(f"Daemon did not write {state_file} within {timeout_s}s.")


def rpc(state: dict[str, Any], req: dict[str, Any], timeout_s: float = 120.0) -> tuple[list[dict[str, Any]], dict[str, Any]]:
    progress: list[dict[str, Any]] = []
    with socket.create_connection((state["host"], int(state["port"])), timeout=timeout_s) as sock:
        sock.settimeout(timeout_s)
        send_message(sock, req)
        while True:
            msg = recv_message(sock)
            assert msg is not None, "Unexpected EOF before final response."
            if msg.get("status") == "progress":
                progress.append(msg)
                continue
            return progress, msg


def run_infer(
    state: dict[str, Any],
    rgb: np.ndarray,
    *,
    tier: str,
    max_long_side: int = 1280,
    temporal_mode: str = "single",
    session_id: str = "test-session",
    frame_index: int = 0,
    cache_size: int = 8,
    fov_mode: str = "auto",
    manual_focal_px: float = 0.0,
) -> tuple[list[dict[str, Any]], dict[str, Any], np.ndarray]:
    h, w, _ = rgb.shape
    in_bytes = h * w * 3 * 4
    out_offset = align64(in_bytes)
    out_bytes = h * w * 4
    shm_size = out_offset + out_bytes
    shm_name = f"Local\\bae_dp2_test_{os.getpid()}_{uuid.uuid4().hex[:8]}"

    with win_shm(shm_name, shm_size) as ptr:
        ctypes.memmove(ptr, rgb.tobytes(), in_bytes)
        req = {
            "cmd": "infer",
            "token": state["token"],
            "shm_name": shm_name,
            "shm_size": shm_size,
            "width": w,
            "height": h,
            "in_offset": 0,
            "out_offset": out_offset,
            "tier": tier,
            "max_long_side": max_long_side,
            "temporal_mode": temporal_mode,
            "session_id": session_id,
            "frame_index": frame_index,
            "cache_size": cache_size,
            "fov_mode": fov_mode,
            "manual_focal_px": manual_focal_px,
        }
        progress, resp = rpc(state, req)
        out = np.empty((h, w), dtype="<f4")
        if resp.get("ok"):
            base_addr = ptr if isinstance(ptr, int) else int(ptr.value)
            ctypes.memmove(out.ctypes.data, base_addr + out_offset, out_bytes)
    return progress, resp, out


def _assert_valid_depth(out: np.ndarray, resp: dict[str, Any], expected_hw: tuple[int, int]) -> None:
    assert resp["ok"] is True, resp
    assert resp["status"] == "done"
    assert out.shape == expected_hw
    assert np.all(np.isfinite(out)), "Output contains NaN or Inf."
    assert np.all(out >= 0.0), f"Negative inverse depth: {out.min()}"
    assert resp["inv_depth_max"] > 0.01, f"Inverse depth range unexpectedly flat: {resp}"
    assert 50.0 < resp["focal_length_px"] < 20000.0, f"Unexpected focal_length_px: {resp}"
    # Verify near pillar (lower-center) is closer (higher inverse depth) than top sky band.
    h, w = expected_hw
    sky_med = float(np.median(out[: max(1, h // 8), :]))
    near_med = float(np.median(out[int(h * 0.65) : int(h * 0.85), int(w * 0.45) : int(w * 0.55)]))
    assert near_med > sky_med, f"Depth ordering inverted: near={near_med:.4f} <= sky={sky_med:.4f}"


def _has_cuda_and_models() -> bool:
    try:
        import torch

        if not torch.cuda.is_available():
            return False
    except Exception:  # noqa: BLE001
        return False
    mdir = default_models_dir()
    return all(
        (mdir / fn).is_file()
        for fn in (
            "depthpro2-s-bgcc6f8bg3.pt",
            "depthpro2-b-xb7m9egktw.pt",
            "depthpro2-fov-ew55zg4kq7.pt",
        )
    )


@pytest.mark.skipif(
    not _has_cuda_and_models() and os.environ.get("DP2_RUN_CPU_INFER") != "1",
    reason="Requires CUDA GPU + pre-downloaded S/B/FoV checkpoints (or DP2_RUN_CPU_INFER=1).",
)
def test_daemon_end_to_end_gpu_shm(tmp_path: Path) -> None:
    models_dir = default_models_dir()
    state_file = tmp_path / "daemon.json"
    log_file = tmp_path / "worker.log"
    mutex_name = f"Local\\BAE_DepthPro2_Test_{uuid.uuid4().hex[:12]}"

    proc = subprocess.Popen(
        [
            sys.executable,
            str(WORKER_DIR / "start_worker.py"),
            "--state-file",
            str(state_file),
            "--models-dir",
            str(models_dir),
            "--log-file",
            str(log_file),
            "--mutex-name",
            mutex_name,
            "--idle-timeout",
            "120",
        ],
        cwd=str(WORKER_DIR),
    )
    try:
        state = wait_for_state(state_file, timeout_s=30.0)
        assert state["version"] == 1
        assert state["host"] == "127.0.0.1"
        assert len(state["token"]) == 32

        # Single-instance mutex check: second daemon must exit 0 cleanly without changing daemon.json.
        dup = subprocess.run(
            [
                sys.executable,
                str(WORKER_DIR / "start_worker.py"),
                "--state-file",
                str(state_file),
                "--models-dir",
                str(models_dir),
                "--log-file",
                str(tmp_path / "dup.log"),
                "--mutex-name",
                mutex_name,
            ],
            cwd=str(WORKER_DIR),
            timeout=20,
            check=False,
        )
        assert dup.returncode == 0
        assert json.loads(state_file.read_text(encoding="utf-8"))["pid"] == state["pid"]

        # Unauthorized token rejected.
        _, unauth = rpc(state, {"cmd": "ping", "token": "0" * 32})
        assert unauth["ok"] is False and unauth["error"] == "unauthorized"

        # Initial ping.
        _, ping0 = rpc(state, {"cmd": "ping", "token": state["token"]})
        assert ping0["ok"] is True
        assert ping0["device"] == "cuda"
        assert "S" in ping0["downloaded_tiers"] and "B" in ping0["downloaded_tiers"]
        assert ping0["fov_downloaded"] is True
        assert ping0["available_tiers"] == ["S", "B", "L", "H+"]
        print(
            f"\n[PING 0] gpu={ping0['gpu']} free_vram={ping0['vram_free_mb']}MB "
            f"total_vram={ping0['vram_total_mb']}MB downloaded={ping0['downloaded_tiers']}"
        )

        # Tier S: 1280x720 single frame (cold load + warm infer).
        rgb720 = make_synthetic_corridor(720, 1280)
        prog_s0, resp_s0, out_s0 = run_infer(state, rgb720, tier="S", max_long_side=1280)
        _assert_valid_depth(out_s0, resp_s0, (720, 1280))
        _, resp_s1, out_s1 = run_infer(state, rgb720, tier="S", max_long_side=1280)
        _assert_valid_depth(out_s1, resp_s1, (720, 1280))
        _, ping_s = rpc(state, {"cmd": "ping", "token": state["token"]})
        assert ping_s["loaded_tier"] == "S"
        print(
            f"[S single 1280x720] cold={resp_s0['infer_ms']:.1f}ms (prog={len(prog_s0)}) "
            f"warm={resp_s1['infer_ms']:.1f}ms f_px={resp_s1['focal_length_px']:.1f} "
            f"range=[{resp_s1['inv_depth_min']:.4f}, {resp_s1['inv_depth_max']:.4f}] "
            f"vram_free={ping_s['vram_free_mb']}MB"
        )

        # Tier S: downscale check (max_long_side=640, output still 1280x720).
        _, resp_s_ds, out_s_ds = run_infer(state, rgb720, tier="S", max_long_side=640)
        _assert_valid_depth(out_s_ds, resp_s_ds, (720, 1280))
        assert resp_s_ds["infer_width"] == 640 and resp_s_ds["infer_height"] == 360
        print(
            f"[S downscale 1280->640] warm={resp_s_ds['infer_ms']:.1f}ms "
            f"f_px={resp_s_ds['focal_length_px']:.1f}"
        )

        # Manual focal length validation.
        _, resp_man_ok, out_man_ok = run_infer(
            state, rgb720, tier="S", max_long_side=640, fov_mode="manual", manual_focal_px=1234.5
        )
        _assert_valid_depth(out_man_ok, resp_man_ok, (720, 1280))
        assert abs(resp_man_ok["focal_length_px"] - 1234.5) < 0.01
        _, resp_man_bad, _ = run_infer(
            state, rgb720, tier="S", max_long_side=640, fov_mode="manual", manual_focal_px=0.0
        )
        assert resp_man_bad["ok"] is False and resp_man_bad["status"] == "error"

        # Tier S: 5-frame causal KV-cache sequence + seek reset.
        s_causal_ms = []
        s_focals = []
        for fi in range(5):
            frame = make_synthetic_corridor(720, 1280, shift_px=fi * 6.0)
            _, rc, outc = run_infer(
                state,
                frame,
                tier="S",
                max_long_side=1280,
                temporal_mode="causal",
                session_id="seq-s",
                frame_index=fi,
                cache_size=8,
            )
            _assert_valid_depth(outc, rc, (720, 1280))
            assert rc["cache_reset"] is (fi == 0), f"Unexpected cache_reset at frame {fi}: {rc}"
            s_causal_ms.append(rc["infer_ms"])
            s_focals.append(rc["focal_length_px"])
        assert len(set(s_focals)) == 1, f"Causal FoV should stay cached: {s_focals}"

        # Non-sequential forward jump -> cache_reset must be True.
        _, rc_jump, out_jump = run_infer(
            state,
            make_synthetic_corridor(720, 1280, shift_px=60.0),
            tier="S",
            max_long_side=1280,
            temporal_mode="causal",
            session_id="seq-s",
            frame_index=10,
            cache_size=8,
        )
        _assert_valid_depth(out_jump, rc_jump, (720, 1280))
        assert rc_jump["cache_reset"] is True

        # Non-sequential backward seek -> cache_reset must be True.
        _, rc_back, out_back = run_infer(
            state,
            make_synthetic_corridor(720, 1280, shift_px=6.0),
            tier="S",
            max_long_side=1280,
            temporal_mode="causal",
            session_id="seq-s",
            frame_index=1,
            cache_size=8,
        )
        _assert_valid_depth(out_back, rc_back, (720, 1280))
        assert rc_back["cache_reset"] is True
        print(
            f"[S causal 1280x720] 5-frame ms={[round(x, 1) for x in s_causal_ms]} "
            f"avg_warm={np.mean(s_causal_ms[1:]):.1f}ms f_px_cached={s_focals[0]:.1f}"
        )

        # Tier B: single frame + 5-frame causal sequence.
        prog_b0, resp_b0, out_b0 = run_infer(state, rgb720, tier="B", max_long_side=1280)
        _assert_valid_depth(out_b0, resp_b0, (720, 1280))
        _, resp_b1, out_b1 = run_infer(state, rgb720, tier="B", max_long_side=1280)
        _assert_valid_depth(out_b1, resp_b1, (720, 1280))
        _, ping_b = rpc(state, {"cmd": "ping", "token": state["token"]})
        assert ping_b["loaded_tier"] == "B"
        print(
            f"[B single 1280x720] cold={resp_b0['infer_ms']:.1f}ms (prog={len(prog_b0)}) "
            f"warm={resp_b1['infer_ms']:.1f}ms f_px={resp_b1['focal_length_px']:.1f} "
            f"range=[{resp_b1['inv_depth_min']:.4f}, {resp_b1['inv_depth_max']:.4f}] "
            f"vram_free={ping_b['vram_free_mb']}MB"
        )

        b_causal_ms = []
        for fi in range(5):
            frame = make_synthetic_corridor(720, 1280, shift_px=fi * 6.0)
            _, rbc, outbc = run_infer(
                state,
                frame,
                tier="B",
                max_long_side=1280,
                temporal_mode="causal",
                session_id="seq-b",
                frame_index=fi,
                cache_size=8,
            )
            _assert_valid_depth(outbc, rbc, (720, 1280))
            assert rbc["cache_reset"] is (fi == 0)
            b_causal_ms.append(rbc["infer_ms"])
        _, ping_b_after = rpc(state, {"cmd": "ping", "token": state["token"]})
        print(
            f"[B causal 1280x720] 5-frame ms={[round(x, 1) for x in b_causal_ms]} "
            f"avg_warm={np.mean(b_causal_ms[1:]):.1f}ms vram_free={ping_b_after['vram_free_mb']}MB"
        )

        # clear_cache specific + all.
        _, cc1 = rpc(state, {"cmd": "clear_cache", "token": state["token"], "session_id": "seq-b"})
        assert cc1["ok"] is True and cc1["cleared_sessions"] == 1
        _, cc2 = rpc(state, {"cmd": "clear_cache", "token": state["token"], "session_id": None})
        assert cc2["ok"] is True

        # Clean shutdown.
        _, sd = rpc(state, {"cmd": "shutdown", "token": state["token"]})
        assert sd["ok"] is True
        assert proc.wait(timeout=15) == 0
        assert not state_file.exists()
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)


@pytest.mark.skipif(sys.platform != "win32", reason="pythonw.exe is Windows-only.")
def test_pythonw_headless_launch_and_shutdown(tmp_path: Path) -> None:
    pythonw = Path(sys.executable).with_name("pythonw.exe")
    assert pythonw.is_file(), f"pythonw.exe missing next to {sys.executable}"

    state_file = tmp_path / "daemon.json"
    log_file = tmp_path / "worker.log"
    mutex_name = f"Local\\BAE_DepthPro2_PywTest_{uuid.uuid4().hex[:12]}"

    proc = subprocess.Popen(
        [
            str(pythonw),
            str(WORKER_DIR / "start_worker.pyw"),
            "--state-file",
            str(state_file),
            "--models-dir",
            str(default_models_dir()),
            "--log-file",
            str(log_file),
            "--mutex-name",
            mutex_name,
        ],
        cwd=str(tmp_path),  # verify script works from any CWD
        creationflags=0x08000000,  # CREATE_NO_WINDOW
    )
    try:
        state = wait_for_state(state_file, timeout_s=30.0)
        _, ping = rpc(state, {"cmd": "ping", "token": state["token"]})
        assert ping["ok"] is True
        _, sd = rpc(state, {"cmd": "shutdown", "token": state["token"]})
        assert sd["ok"] is True
        assert proc.wait(timeout=15) == 0
        assert log_file.is_file()
        assert not state_file.exists()
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)


@contextmanager
def throttled_http_server(total_bytes: int, chunk_bytes: int = 32 * 1024, delay_s: float = 0.04) -> Iterator[tuple[str, dict[str, int]]]:
    """Local stub HTTP server streaming synthetic bytes slowly for progress/cancel tests."""
    import threading
    from http.server import BaseHTTPRequestHandler, ThreadingHTTPServer

    stats = {"requests": 0, "aborted": 0}
    chunk = b"Z" * chunk_bytes

    class Handler(BaseHTTPRequestHandler):
        def do_GET(self) -> None:  # noqa: N802
            stats["requests"] += 1
            self.send_response(200)
            self.send_header("Content-Length", str(total_bytes))
            self.send_header("Content-Type", "application/octet-stream")
            self.end_headers()
            sent = 0
            try:
                while sent < total_bytes:
                    n = min(chunk_bytes, total_bytes - sent)
                    self.wfile.write(chunk[:n])
                    self.wfile.flush()
                    sent += n
                    time.sleep(delay_s)
            except (BrokenPipeError, ConnectionResetError, ConnectionAbortedError, OSError):
                stats["aborted"] += 1

        def log_message(self, format: str, *args: object) -> None:  # noqa: A002
            return

    server = ThreadingHTTPServer(("127.0.0.1", 0), Handler)
    port = server.server_address[1]
    thread = threading.Thread(target=server.serve_forever, daemon=True)
    thread.start()
    try:
        yield f"http://127.0.0.1:{port}/depthpro2-l-stub.pt", stats
    finally:
        server.shutdown()
        server.server_close()
        thread.join(timeout=5.0)


def test_download_progress_fields_and_cancel(tmp_path: Path) -> None:
    import hashlib

    from dp2_worker.downloads import DownloadCancelledError, ensure_checkpoint

    total = 2 * 1024 * 1024  # 2 MiB; at 64 KiB / 0.05 s ~= 1.6s download -> multiple ~0.25s frames
    stub_sha = hashlib.sha256(b"Z" * total).hexdigest()
    with throttled_http_server(total, chunk_bytes=64 * 1024, delay_s=0.05) as (url, _stats):
        models_dir = tmp_path / "models_unit"
        events: list[tuple[float, str, int, str, dict[str, Any]]] = []

        def record(stage: str, pct: int, message: str, extra: dict[str, Any] | None = None) -> None:
            events.append((time.monotonic(), stage, pct, message, dict(extra or {})))

        path = ensure_checkpoint(
            models_dir,
            "depthpro2-l-stub.pt",
            url,
            "depthpro2-l",
            total,
            tier="L",
            expected_sha256=stub_sha,
            on_progress=record,
        )
        assert path.is_file() and path.stat().st_size == total
        assert not list(models_dir.glob("*.part")), "Leftover .part file after completed download."
        assert len(events) >= 4, f"Expected multiple ~0.25s frames, got {len(events)}"
        assert events[0][2] == 0 and events[-1][2] == 100

        prev_bytes = -1
        for _ts, stage, pct, _msg, extra in events:
            assert stage == "downloading"
            assert 0 <= pct <= 100
            for key in ("downloaded_bytes", "total_bytes", "speed_bps", "tier", "filename", "url", "models_dir"):
                assert key in extra, f"Missing {key} in progress frame: {extra}"
            assert extra["downloaded_bytes"] >= prev_bytes
            prev_bytes = extra["downloaded_bytes"]
            assert extra["total_bytes"] == total
            assert extra["tier"] == "L"
            assert extra["filename"] == "depthpro2-l-stub.pt"
            assert extra["url"] == url
            assert extra["models_dir"] == str(models_dir)
        assert events[-1][4]["downloaded_bytes"] == total
        assert any(e[4]["speed_bps"] > 0.0 for e in events[1:])
        # Verify mid-download cadence is roughly ~0.25s (allow generous scheduler slack up to 0.75s).
        mid_gaps = [events[i][0] - events[i - 1][0] for i in range(2, len(events) - 1)]
        assert mid_gaps and max(mid_gaps) < 0.75, f"Progress gaps too large: {mid_gaps}"

        # Unit-level cancel deletes .part cleanly.
        cancel_dir = tmp_path / "models_unit_cancel"
        seen = 0

        def abort_after_two(_stage: str, _pct: int, _msg: str, _extra: dict[str, Any] | None = None) -> None:
            nonlocal seen
            seen += 1
            if seen >= 2:
                raise BrokenPipeError("simulated client disconnect")

        with pytest.raises(DownloadCancelledError):
            ensure_checkpoint(
                cancel_dir,
                "depthpro2-l-stub.pt",
                url,
                "depthpro2-l",
                total,
                tier="L",
                expected_sha256=stub_sha,
                on_progress=abort_after_two,
            )
        assert not (cancel_dir / "depthpro2-l-stub.pt").exists()
        assert not list(cancel_dir.glob("*.part")), "Leftover .part file after cancel."

    # Real daemon TCP disconnect test: patch CHECKPOINT_SPECS['L'] in-memory inside the test daemon process.
    cancel_total = 4 * 1024 * 1024
    cancel_sha = hashlib.sha256(b"Z" * cancel_total).hexdigest()
    with throttled_http_server(cancel_total, chunk_bytes=64 * 1024, delay_s=0.05) as (url, _stats):
        daemon_models = tmp_path / "models_daemon"
        daemon_models.mkdir(parents=True, exist_ok=True)
        # Reuse already-downloaded S & FoV checkpoints via hardlink/symlink? Keep simple: pass CPU-free
        # stub check via ping + second invalid/valid command, AND real cancel over TCP!
        state_file = tmp_path / "cancel_daemon.json"
        log_file = tmp_path / "cancel_worker.log"
        mutex_name = f"Local\\BAE_DepthPro2_CancelTest_{uuid.uuid4().hex[:12]}"
        harness = (
            "import sys; "
            f"sys.path.insert(0, {str(WORKER_DIR)!r}); "
            "from dp2_worker import daemon, downloads; "
            f"downloads.CHECKPOINT_SPECS['L'] = downloads.CheckpointSpec(tier='L', "
            f"filename='depthpro2-l-stub.pt', url={url!r}, expected_bytes={cancel_total}, "
            f"sha256={cancel_sha!r}); "
            f"raise SystemExit(daemon.main(['--state-file', {str(state_file)!r}, "
            f"'--models-dir', {str(daemon_models)!r}, '--log-file', {str(log_file)!r}, "
            f"'--mutex-name', {mutex_name!r}, '--device', 'cpu', '--idle-timeout', '60']))"
        )
        proc = subprocess.Popen([sys.executable, "-c", harness], cwd=str(WORKER_DIR))
        try:
            state = wait_for_state(state_file, timeout_s=20.0)
            h, w = 64, 64
            in_bytes = h * w * 3 * 4
            out_offset = align64(in_bytes)
            shm_size = out_offset + h * w * 4

            with client_shm(tmp_path, "cancel", shm_size) as shm:
                rgb = np.zeros((h, w, 3), dtype="<f4")
                shm.write(0, rgb.tobytes())
                req = {
                    "cmd": "infer",
                    "token": state["token"],
                    "shm_name": shm.name,
                    "shm_size": shm_size,
                    "width": w,
                    "height": h,
                    "in_offset": 0,
                    "out_offset": out_offset,
                    "tier": "L",
                    "max_long_side": 64,
                    "temporal_mode": "single",
                    "fov_mode": "manual",
                    "manual_focal_px": 500.0,
                    "allow_download": True,
                }
                got: list[dict[str, Any]] = []
                with socket.create_connection((state["host"], int(state["port"])), timeout=15.0) as sock:
                    sock.settimeout(15.0)
                    send_message(sock, req)
                    for _ in range(2):
                        msg = recv_message(sock)
                        assert msg is not None and msg.get("status") == "progress"
                        got.append(msg)
                    # Abruptly drop TCP socket mid-download (simulates clicking Cancel button).
                assert got[0]["stage"] == "downloading" and got[0]["tier"] == "L"
                assert got[0]["url"] == url and got[0]["total_bytes"] == 4 * 1024 * 1024
                assert got[1]["downloaded_bytes"] > 0 and got[1]["speed_bps"] > 0.0

            # Give daemon a brief moment to hit next ~0.25s emit, abort HTTP, unlink .part, release GPU lock.
            deadline = time.monotonic() + 5.0
            while time.monotonic() < deadline:
                if not list(daemon_models.glob("*.part")):
                    break
                time.sleep(0.1)
            assert not (daemon_models / "depthpro2-l-stub.pt").exists()
            assert not list(daemon_models.glob("*.part")), "Daemon left .part behind after disconnect."

            # Daemon must still be alive, responsive, and NOT stuck holding the GPU lock (clear_cache acquires it).
            _, ping = rpc(state, {"cmd": "ping", "token": state["token"]})
            assert ping["ok"] is True and ping["busy"] is False
            _, cc = rpc(state, {"cmd": "clear_cache", "token": state["token"], "session_id": None})
            assert cc["ok"] is True

            _, sd = rpc(state, {"cmd": "shutdown", "token": state["token"]})
            assert sd["ok"] is True
            assert proc.wait(timeout=15) == 0
            assert not state_file.exists()
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)



def test_shm_and_single_instance_lock_protocol(tmp_path: Path) -> None:
    """Cross-platform protocol test (runs on macOS CI & Windows without CUDA or weights)."""
    from dp2_worker.daemon import SingleInstanceLock
    from dp2_worker.shm import (
        open_shared_memory,
        read_rgb_f32,
        validate_shm_layout,
        write_inv_depth_f32,
    )

    # SHM layout validation rules.
    w, h = 16, 12
    in_bytes = w * h * 3 * 4
    out_offset = align64(in_bytes)
    shm_size = out_offset + w * h * 4
    dummy_name = r"Local\bae_dp2_val" if sys.platform == "win32" else str(tmp_path / "val.shm")
    assert validate_shm_layout(dummy_name, shm_size, w, h, 0, out_offset) == (in_bytes, w * h * 4)
    with pytest.raises(ValueError):
        validate_shm_layout(dummy_name, shm_size, w, h, 0, 16)  # unaligned out_offset
    with pytest.raises(ValueError):
        validate_shm_layout(dummy_name, shm_size, w, h, 0, 64)  # overlaps input
    with pytest.raises(ValueError):
        validate_shm_layout(dummy_name, shm_size - 1, w, h, 0, out_offset)  # truncated
    if sys.platform != "win32":
        with pytest.raises(ValueError):
            validate_shm_layout("relative/bad.shm", shm_size, w, h, 0, out_offset)

    # Real SHM read/write roundtrip (Windows named mapping or POSIX 0o600 file mmap).
    rng = np.random.default_rng(7)
    rgb = rng.random((h, w, 3), dtype=np.float32)
    inv = rng.random((h, w), dtype=np.float32)
    with client_shm(tmp_path, "roundtrip", shm_size) as shm:
        shm.write(0, rgb.astype("<f4").tobytes())
        with open_shared_memory(shm.name, shm_size) as mm:
            got_rgb = read_rgb_f32(mm, w, h, 0)
            np.testing.assert_array_equal(got_rgb, rgb)
            write_inv_depth_f32(mm, inv, out_offset)
        got_inv = np.frombuffer(shm.read(out_offset, w * h * 4), dtype="<f4").reshape(h, w)
        np.testing.assert_array_equal(got_inv, inv)
        if sys.platform != "win32":
            link = tmp_path / "sym.shm"
            link.symlink_to(shm.name)
            with pytest.raises(PermissionError):
                with open_shared_memory(str(link), shm_size):
                    pass

    # In-process single-instance lock check (Win32 mutex or POSIX flock).
    lock_file = tmp_path / "direct.lock"
    mutex_name = f"Local\\BAE_DepthPro2_Direct_{uuid.uuid4().hex[:12]}"
    l1 = SingleInstanceLock(mutex_name, lock_file)
    l2 = SingleInstanceLock(mutex_name, lock_file)
    assert l1.acquire() is True
    try:
        assert l2.acquire() is False
    finally:
        l1.release()
    assert l2.acquire() is True
    l2.release()

    # Real daemon subprocess lifecycle on CPU (zero weight downloads).
    state_file = tmp_path / "proto_daemon.json"
    lock_daemon = tmp_path / "proto_daemon.lock"
    log_file = tmp_path / "proto_worker.log"
    daemon_mutex = f"Local\\BAE_DepthPro2_Proto_{uuid.uuid4().hex[:12]}"
    empty_models = tmp_path / "empty_models"
    empty_models.mkdir(parents=True, exist_ok=True)
    cmd = [
        sys.executable,
        str(WORKER_DIR / "start_worker.py"),
        "--state-file",
        str(state_file),
        "--models-dir",
        str(empty_models),
        "--log-file",
        str(log_file),
        "--mutex-name",
        daemon_mutex,
        "--lock-file",
        str(lock_daemon),
        "--device",
        "cpu",
        "--idle-timeout",
        "60",
    ]
    proc = subprocess.Popen(cmd, cwd=str(WORKER_DIR))
    try:
        state = wait_for_state(state_file, timeout_s=20.0)
        dup = subprocess.run(cmd, cwd=str(WORKER_DIR), timeout=20, check=False)
        assert dup.returncode == 0
        assert json.loads(state_file.read_text(encoding="utf-8"))["pid"] == state["pid"]

        _, unauth = rpc(state, {"cmd": "ping", "token": "0" * 32})
        assert unauth["ok"] is False and unauth["error"] == "unauthorized"

        _, ping = rpc(state, {"cmd": "ping", "token": state["token"]})
        assert ping["ok"] is True
        assert ping["version"] == 1
        assert ping["device"] == "cpu"
        assert ping["loaded_tier"] is None
        assert ping["available_tiers"] == ["S", "B", "L", "H+"]
        assert ping["downloaded_tiers"] == []
        assert ping["fov_downloaded"] is False
        assert ping["busy"] is False

        _, cc = rpc(state, {"cmd": "clear_cache", "token": state["token"], "session_id": None})
        assert cc["ok"] is True and cc["cleared_sessions"] == 0

        _, sd = rpc(state, {"cmd": "shutdown", "token": state["token"]})
        assert sd["ok"] is True
        assert proc.wait(timeout=15) == 0
        assert not state_file.exists()
    finally:
        if proc.poll() is None:
            proc.terminate()
            proc.wait(timeout=10)


def test_download_gate_and_sha256_verification(tmp_path: Path) -> None:
    """Verify allow_download gate (0 HTTP hits), matching SHA-256, tampered download, and corrupt local file."""
    import hashlib

    from dp2_worker.downloads import (
        ChecksumMismatchError,
        clear_verified_cache,
        ensure_checkpoint,
        verify_file_sha256,
    )

    payload_size = 128 * 1024
    good_sha = hashlib.sha256(b"Z" * payload_size).hexdigest()
    bad_sha = "0" * 64
    clear_verified_cache()

    # Unit checks: matching download, tampered download deletes .part, corrupt local file preserved.
    with throttled_http_server(payload_size, chunk_bytes=32 * 1024, delay_s=0.0) as (url, stats):
        good_dir = tmp_path / "sha_good"
        dest = ensure_checkpoint(
            good_dir,
            "depthpro2-l-stub.pt",
            url,
            "depthpro2-l",
            payload_size,
            tier="L",
            expected_sha256=good_sha,
        )
        assert dest.is_file() and dest.stat().st_size == payload_size
        assert not list(good_dir.glob("*.part"))
        assert stats["requests"] == 1
        # Cached verification succeeds without failing.
        assert verify_file_sha256(dest, good_sha, payload_size) == good_sha

        tampered_dir = tmp_path / "sha_tampered"
        with pytest.raises(ChecksumMismatchError, match="SHA-256"):
            ensure_checkpoint(
                tampered_dir,
                "depthpro2-l-stub.pt",
                url,
                "depthpro2-l",
                payload_size,
                tier="L",
                expected_sha256=bad_sha,
            )
        assert not (tampered_dir / "depthpro2-l-stub.pt").exists()
        assert not list(tampered_dir.glob("*.part")), "Tampered download must delete .part."

        # Pre-existing corrupted local file must fail SHA-256 and NOT be deleted.
        corrupt_dir = tmp_path / "sha_corrupt"
        corrupt_dir.mkdir(parents=True, exist_ok=True)
        corrupt_file = corrupt_dir / "depthpro2-l-stub.pt"
        corrupt_bytes = b"X" * payload_size
        corrupt_file.write_bytes(corrupt_bytes)
        with pytest.raises(ChecksumMismatchError, match="SHA-256"):
            ensure_checkpoint(
                corrupt_dir,
                "depthpro2-l-stub.pt",
                url,
                "depthpro2-l",
                payload_size,
                tier="L",
                expected_sha256=good_sha,
            )
        assert corrupt_file.is_file() and corrupt_file.read_bytes() == corrupt_bytes

    # Live daemon checks: allow_download omitted/false -> download_required with 0 HTTP hits;
    # tampered payload with allow_download=true -> status:error + .part deleted;
    # corrupt local file -> status:error + user file kept.
    with throttled_http_server(payload_size, chunk_bytes=32 * 1024, delay_s=0.0) as (url, stats):
        models_dir = tmp_path / "daemon_sha_models"
        models_dir.mkdir(parents=True, exist_ok=True)
        state_file = tmp_path / "sha_daemon.json"
        lock_file = tmp_path / "sha_daemon.lock"
        log_file = tmp_path / "sha_worker.log"
        mutex_name = f"Local\\BAE_DepthPro2_ShaTest_{uuid.uuid4().hex[:12]}"
        harness = (
            "import sys; "
            f"sys.path.insert(0, {str(WORKER_DIR)!r}); "
            "from dp2_worker import daemon, downloads; "
            f"downloads.CHECKPOINT_SPECS['L'] = downloads.CheckpointSpec(tier='L', "
            f"filename='depthpro2-l-stub.pt', url={url!r}, expected_bytes={payload_size}, "
            f"sha256={bad_sha!r}); "
            f"raise SystemExit(daemon.main(['--state-file', {str(state_file)!r}, "
            f"'--models-dir', {str(models_dir)!r}, '--log-file', {str(log_file)!r}, "
            f"'--mutex-name', {mutex_name!r}, '--lock-file', {str(lock_file)!r}, "
            "'--device', 'cpu', '--idle-timeout', '60']))"
        )
        proc = subprocess.Popen([sys.executable, "-c", harness], cwd=str(WORKER_DIR))
        try:
            state = wait_for_state(state_file, timeout_s=20.0)
            h, w = 64, 64
            in_bytes = h * w * 3 * 4
            out_offset = align64(in_bytes)
            shm_size = out_offset + h * w * 4
            with client_shm(tmp_path, "sha", shm_size) as shm:
                shm.write(0, np.zeros((h, w, 3), dtype="<f4").tobytes())
                base_req = {
                    "cmd": "infer",
                    "token": state["token"],
                    "shm_name": shm.name,
                    "shm_size": shm_size,
                    "width": w,
                    "height": h,
                    "in_offset": 0,
                    "out_offset": out_offset,
                    "tier": "L",
                    "max_long_side": 64,
                    "temporal_mode": "single",
                    "fov_mode": "manual",
                    "manual_focal_px": 500.0,
                }
                # 1) allow_download omitted -> download_required, 0 HTTP requests.
                _, resp_omit = rpc(state, base_req)
                assert resp_omit["ok"] is False and resp_omit["status"] == "download_required"
                assert resp_omit["models_dir"] == str(models_dir)
                assert len(resp_omit["missing"]) == 1
                m = resp_omit["missing"][0]
                assert m == {
                    "tier": "L",
                    "filename": "depthpro2-l-stub.pt",
                    "expected_bytes": payload_size,
                    "url": url,
                    "sha256": bad_sha,
                }
                assert stats["requests"] == 0

                # 2) allow_download explicitly false -> still 0 HTTP requests.
                _, resp_false = rpc(state, {**base_req, "allow_download": False})
                assert resp_false["ok"] is False and resp_false["status"] == "download_required"
                assert stats["requests"] == 0

                # 3) allow_download true with tampered hash -> error mentioning SHA-256, no .part left.
                _, resp_bad = rpc(state, {**base_req, "allow_download": True})
                assert resp_bad["ok"] is False and resp_bad["status"] == "error"
                assert "SHA-256" in resp_bad["error"]
                assert stats["requests"] == 1
                assert not (models_dir / "depthpro2-l-stub.pt").exists()
                assert not list(models_dir.glob("*.part"))

                # 4) Corrupted existing file -> error mentioning SHA-256, file preserved untouched.
                corrupt_path = models_dir / "depthpro2-l-stub.pt"
                corrupt_bytes = b"C" * payload_size
                corrupt_path.write_bytes(corrupt_bytes)
                _, resp_corrupt = rpc(state, {**base_req, "allow_download": False})
                assert resp_corrupt["ok"] is False and resp_corrupt["status"] == "error"
                assert "SHA-256" in resp_corrupt["error"]
                assert corrupt_path.is_file() and corrupt_path.read_bytes() == corrupt_bytes
                assert stats["requests"] == 1

            _, sd = rpc(state, {"cmd": "shutdown", "token": state["token"]})
            assert sd["ok"] is True
            assert proc.wait(timeout=15) == 0
            assert not state_file.exists()
        finally:
            if proc.poll() is None:
                proc.terminate()
                proc.wait(timeout=10)


def test_default_base_dir_migration_precedence(
    tmp_path: Path, monkeypatch: pytest.MonkeyPatch
) -> None:
    """Verify v0.1.3 YZDepthPro2 vs legacy DepthPro2 resolution across all 4 branches."""
    from dp2_worker import config

    monkeypatch.delenv("YZ_DP2_DATA_DIR", raising=False)
    monkeypatch.delenv("DEPTHPRO2_DATA_DIR", raising=False)
    monkeypatch.setattr(config, "_bae_root_dir", lambda: tmp_path / "BAE")

    new_dir = tmp_path / "BAE" / "YZDepthPro2"
    legacy_dir = tmp_path / "BAE" / "DepthPro2"

    # 1) Fresh install (neither exists) -> YZDepthPro2.
    assert config.default_base_dir() == new_dir

    # Empty legacy dir without marker files still selects YZDepthPro2.
    legacy_dir.mkdir(parents=True, exist_ok=True)
    assert config.default_base_dir() == new_dir

    # 2) Populated legacy DepthPro2 (any of config.json / models / daemon.json) -> reuses legacy.
    (legacy_dir / "models").mkdir()
    assert config.default_base_dir() == legacy_dir

    # 3) Both populated -> prefers YZDepthPro2.
    new_dir.mkdir(parents=True, exist_ok=True)
    (new_dir / "config.json").write_text("{}", encoding="utf-8")
    assert config.default_base_dir() == new_dir

    # 4) Explicit env overrides win (YZ_DP2_DATA_DIR takes precedence over DEPTHPRO2_DATA_DIR).
    override_legacy = tmp_path / "custom_legacy"
    monkeypatch.setenv("DEPTHPRO2_DATA_DIR", str(override_legacy))
    assert config.default_base_dir() == override_legacy

    override_new = tmp_path / "custom_new"
    monkeypatch.setenv("YZ_DP2_DATA_DIR", str(override_new))
    assert config.default_base_dir() == override_new
