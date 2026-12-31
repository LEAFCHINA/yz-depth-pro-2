"""Single-instance localhost TCP daemon with cross-platform lock and SHM IPC."""

from __future__ import annotations

import argparse
import ctypes
import hmac
import json
import logging
import os
import secrets
import socket
import sys
import threading
import time
from logging.handlers import RotatingFileHandler
from pathlib import Path
from typing import Any

from .config import (
    AVAILABLE_TIERS,
    DEFAULT_IDLE_TIMEOUT_S,
    MUTEX_NAME,
    PROTOCOL_VERSION,
    WORKER_DIR,
    default_lock_file,
    default_log_file,
    default_models_dir,
    default_state_file,
    downloaded_tiers,
    is_fov_downloaded,
)
from .downloads import DownloadCancelledError, DownloadRequiredError
from .protocol import ProtocolError, recv_message, send_message
from .shm import open_shared_memory, read_rgb_f32, validate_shm_layout, write_inv_depth_f32

LOGGER = logging.getLogger("dp2_worker.daemon")

_ERROR_ALREADY_EXISTS = 183


class SingleInstanceLock:
    """Single-instance guard: Win32 named mutex on Windows, fcntl.flock lockfile on POSIX."""

    def __init__(self, mutex_name: str, lock_file: Path):
        self.name = mutex_name
        self.lock_file = lock_file
        self._handle: int | None = None
        self._fd: int | None = None
        self.already_exists = False

    def acquire(self) -> bool:
        if sys.platform == "win32":
            return self._acquire_windows()
        return self._acquire_posix()

    def _acquire_windows(self) -> bool:
        kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
        kernel32.CreateMutexW.argtypes = [ctypes.c_void_p, ctypes.c_bool, ctypes.c_wchar_p]
        kernel32.CreateMutexW.restype = ctypes.c_void_p
        handle = kernel32.CreateMutexW(None, True, self.name)
        if not handle:
            err = ctypes.get_last_error()
            raise OSError(f"CreateMutexW({self.name!r}) failed with error {err}.")
        err = ctypes.get_last_error()
        if err == _ERROR_ALREADY_EXISTS:
            kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
            kernel32.CloseHandle(handle)
            self.already_exists = True
            return False
        self._handle = handle
        return True

    def _acquire_posix(self) -> bool:
        import fcntl

        self.lock_file.parent.mkdir(parents=True, exist_ok=True)
        fd = os.open(str(self.lock_file), os.O_CREAT | os.O_RDWR, 0o600)
        try:
            fcntl.flock(fd, fcntl.LOCK_EX | fcntl.LOCK_NB)
        except BlockingIOError:
            os.close(fd)
            self.already_exists = True
            return False
        except OSError:
            os.close(fd)
            raise
        try:
            os.ftruncate(fd, 0)
            os.write(fd, f"{os.getpid()}\n".encode("ascii"))
        except OSError:
            pass
        self._fd = fd
        return True

    def release(self) -> None:
        if sys.platform == "win32":
            if self._handle:
                kernel32 = ctypes.WinDLL("kernel32", use_last_error=True)
                kernel32.ReleaseMutex.argtypes = [ctypes.c_void_p]
                kernel32.CloseHandle.argtypes = [ctypes.c_void_p]
                try:
                    kernel32.ReleaseMutex(self._handle)
                finally:
                    kernel32.CloseHandle(self._handle)
                    self._handle = None
            return

        if self._fd is not None:
            import fcntl

            fd = self._fd
            self._fd = None
            try:
                fcntl.flock(fd, fcntl.LOCK_UN)
            finally:
                os.close(fd)


class _LoadingHeartbeat:
    """Emits periodic 'loading' progress frames while blocking inside model load."""

    def __init__(self, emit_fn, interval_s: float = 1.0):
        self._emit_fn = emit_fn
        self._interval_s = interval_s
        self._stop = threading.Event()
        self._stage = "loading"
        self._message = "Loading model..."
        self._pct = 10
        self._lock = threading.Lock()
        self._thread: threading.Thread | None = None
        self._last_direct_emit = 0.0

    def direct_emit(
        self,
        stage: str,
        pct: int,
        message: str,
        extra: dict[str, Any] | None = None,
    ) -> None:
        clamped = int(max(0, min(100, pct)))
        with self._lock:
            self._stage = stage
            self._pct = clamped
            self._message = message
            self._last_direct_emit = time.monotonic()
        self._emit_fn(stage, clamped, message, extra)

    def _run(self) -> None:
        while not self._stop.wait(self._interval_s):
            with self._lock:
                # Only fire heartbeat while loading (downloads push direct ~0.25s updates)
                # and only if no direct progress frame was emitted recently.
                if self._stage == "downloading":
                    continue
                if (time.monotonic() - self._last_direct_emit) < self._interval_s * 0.85:
                    continue
                if self._stage == "loading" and self._pct < 92:
                    self._pct = min(92, self._pct + 8)
                stage, pct, msg = self._stage, self._pct, self._message
            try:
                self._emit_fn(stage, pct, msg, None)
            except OSError:
                return

    def __enter__(self) -> _LoadingHeartbeat:
        self._last_direct_emit = time.monotonic()
        self._thread = threading.Thread(target=self._run, name="dp2-heartbeat", daemon=True)
        self._thread.start()
        return self

    def __exit__(self, *_: object) -> None:
        self._stop.set()
        if self._thread is not None:
            self._thread.join(timeout=2.0)


def _atomic_write_json(path: Path, data: dict[str, Any]) -> None:
    path.parent.mkdir(parents=True, exist_ok=True)
    tmp = path.with_name(f"{path.name}.{os.getpid()}.tmp")
    payload = json.dumps(data, indent=2)
    with open(tmp, "w", encoding="utf-8") as fh:
        fh.write(payload)
        fh.flush()
        os.fsync(fh.fileno())
    os.replace(tmp, path)


def _remove_owned_state_file(path: Path, pid: int) -> None:
    try:
        raw = json.loads(path.read_text(encoding="utf-8"))
        if int(raw.get("pid", -1)) == pid:
            path.unlink(missing_ok=True)
    except (OSError, ValueError, json.JSONDecodeError):
        pass


class DepthPro2Daemon:
    def __init__(
        self,
        *,
        state_file: Path,
        models_dir: Path,
        mutex_name: str = MUTEX_NAME,
        lock_file: Path | None = None,
        idle_timeout_s: float = DEFAULT_IDLE_TIMEOUT_S,
        port: int = 0,
        device: str | None = None,
    ):
        self.state_file = state_file
        self.models_dir = models_dir
        resolved_lock = lock_file or (state_file.parent / "daemon.lock" if state_file else default_lock_file())
        self.lock = SingleInstanceLock(mutex_name, resolved_lock)
        self.idle_timeout_s = float(idle_timeout_s)
        self.port = int(port)
        self.device_override = device
        self.token = secrets.token_hex(16)  # 32 lowercase hex chars

        self._stop_event = threading.Event()
        self._gpu_lock = threading.Lock()
        self._busy_lock = threading.Lock()
        self._active_infers = 0
        self._last_activity = time.monotonic()
        self._engine: Any = None
        self._server_sock: socket.socket | None = None

    def _touch(self) -> None:
        self._last_activity = time.monotonic()

    def _is_busy(self) -> bool:
        with self._busy_lock:
            return self._active_infers > 0

    def _check_auth(self, req: dict[str, Any]) -> bool:
        tok = req.get("token")
        if not isinstance(tok, str):
            return False
        return hmac.compare_digest(tok, self.token)

    def _handle_client(self, conn: socket.socket) -> None:
        conn.settimeout(30.0)
        send_lock = threading.Lock()

        def safe_send(obj: dict[str, Any]) -> None:
            with send_lock:
                send_message(conn, obj)

        try:
            while not self._stop_event.is_set():
                try:
                    req = recv_message(conn)
                except socket.timeout:
                    continue
                if req is None:
                    return

                self._touch()
                if not self._check_auth(req):
                    safe_send({"ok": False, "status": "error", "error": "unauthorized"})
                    return

                cmd = req.get("cmd")
                if cmd == "ping":
                    assert self._engine is not None
                    st = self._engine.status()
                    safe_send(
                        {
                            "ok": True,
                            "status": "done",
                            "version": PROTOCOL_VERSION,
                            **st,
                            "available_tiers": list(AVAILABLE_TIERS),
                            "downloaded_tiers": downloaded_tiers(self.models_dir),
                            "fov_downloaded": is_fov_downloaded(self.models_dir),
                            "busy": self._is_busy(),
                        }
                    )
                elif cmd == "infer":
                    self._handle_infer(req, safe_send)
                elif cmd == "clear_cache":
                    session_id = req.get("session_id")
                    if session_id is not None and not isinstance(session_id, str):
                        safe_send(
                            {"ok": False, "status": "error", "error": "session_id must be string or null."}
                        )
                        continue
                    with self._gpu_lock:
                        assert self._engine is not None
                        cleared = self._engine.clear_cache(session_id)
                    safe_send({"ok": True, "status": "done", "cleared_sessions": cleared})
                elif cmd == "shutdown":
                    safe_send({"ok": True, "status": "done"})
                    LOGGER.info("Shutdown requested by authenticated client.")
                    self._stop_event.set()
                    return
                else:
                    safe_send({"ok": False, "status": "error", "error": f"unknown cmd: {cmd!r}"})
        except (ProtocolError, ConnectionError, OSError) as exc:
            LOGGER.debug("Client connection ended: %s", exc)
        finally:
            try:
                conn.close()
            except OSError:
                pass

    def _handle_infer(self, req: dict[str, Any], safe_send) -> None:
        try:
            shm_name = req["shm_name"]
            shm_size = int(req["shm_size"])
            width = int(req["width"])
            height = int(req["height"])
            in_offset = int(req.get("in_offset", 0))
            out_offset = int(req["out_offset"])
            tier = str(req.get("tier", "B"))
            max_long_side = int(req.get("max_long_side", 1280))
            temporal_mode = str(req.get("temporal_mode", "single"))
            session_id = str(req.get("session_id", ""))
            frame_index = int(req.get("frame_index", 0))
            cache_size = int(req.get("cache_size", 8))
            fov_mode = str(req.get("fov_mode", "auto"))
            manual_focal_px = float(req.get("manual_focal_px", 0.0))
            raw_allow = req.get("allow_download", False)
            if not isinstance(raw_allow, bool):
                raise ValueError("allow_download must be a boolean.")
            allow_download = raw_allow
            validate_shm_layout(shm_name, shm_size, width, height, in_offset, out_offset)
        except (KeyError, TypeError, ValueError) as exc:
            safe_send({"ok": False, "status": "error", "error": f"invalid infer request: {exc}"})
            return

        with self._busy_lock:
            self._active_infers += 1
        try:
            def emit_progress(
                stage: str,
                pct: int,
                message: str,
                extra: dict[str, Any] | None = None,
            ) -> None:
                payload: dict[str, Any] = {
                    "ok": True,
                    "status": "progress",
                    "stage": stage,
                    "pct": int(pct),
                    "message": message,
                }
                if extra:
                    payload.update(extra)
                safe_send(payload)

            with self._gpu_lock:
                self._touch()
                assert self._engine is not None
                with open_shared_memory(shm_name, shm_size) as mm:
                    rgb = read_rgb_f32(mm, width, height, in_offset)
                    with _LoadingHeartbeat(emit_progress, interval_s=1.0) as hb:
                        res = self._engine.infer(
                            rgb,
                            tier=tier,
                            max_long_side=max_long_side,
                            temporal_mode=temporal_mode,
                            session_id=session_id,
                            frame_index=frame_index,
                            cache_size=cache_size,
                            fov_mode=fov_mode,
                            manual_focal_px=manual_focal_px,
                            allow_download=allow_download,
                            on_progress=hb.direct_emit,
                        )
                    write_inv_depth_f32(mm, res.inv_depth, out_offset)
                self._touch()

            safe_send(
                {
                    "ok": True,
                    "status": "done",
                    "focal_length_px": round(res.focal_length_px, 4),
                    "inv_depth_min": round(res.inv_depth_min, 6),
                    "inv_depth_max": round(res.inv_depth_max, 6),
                    "infer_ms": round(res.infer_ms, 3),
                    "cache_reset": res.cache_reset,
                    "tier": res.tier,
                    "infer_width": res.infer_width,
                    "infer_height": res.infer_height,
                }
            )
        except DownloadRequiredError as exc:
            LOGGER.info(
                "Download confirmation required for missing checkpoints: %s",
                [m["filename"] for m in exc.missing],
            )
            try:
                safe_send(
                    {
                        "ok": False,
                        "status": "download_required",
                        "missing": exc.missing,
                        "models_dir": exc.models_dir,
                        "error": str(exc),
                    }
                )
            except OSError:
                LOGGER.debug("Client socket closed before download_required could be sent.")
        except DownloadCancelledError as exc:
            LOGGER.info("Download cancelled cleanly: %s", exc)
            return
        except Exception as exc:  # noqa: BLE001
            LOGGER.exception("infer failed")
            try:
                safe_send({"ok": False, "status": "error", "error": str(exc)})
            except OSError:
                LOGGER.debug("Client socket closed before error frame could be sent.")
        finally:
            with self._busy_lock:
                self._active_infers -= 1
            self._touch()

    def run(self) -> int:
        if not self.lock.acquire():
            guard = self.lock.name if sys.platform == "win32" else str(self.lock.lock_file)
            LOGGER.info("Another daemon instance already holds %s; exiting.", guard)
            return 0

        try:
            self.models_dir.mkdir(parents=True, exist_ok=True)
            # Defer torch/timm import until after lock acquisition so duplicate launches exit fast
            # and import errors are always recorded in worker.log under pythonw.exe.
            from .engine import DepthPro2Engine

            self._engine = DepthPro2Engine(self.models_dir, device=self.device_override)

            sock = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
            sock.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 0)
            sock.bind(("127.0.0.1", self.port))
            sock.listen(16)
            sock.settimeout(0.5)
            self._server_sock = sock
            bound_host, bound_port = sock.getsockname()

            state = {
                "version": PROTOCOL_VERSION,
                "pid": os.getpid(),
                "host": bound_host,
                "port": bound_port,
                "token": self.token,
                "worker_dir": str(WORKER_DIR),
                "models_dir": str(self.models_dir),
            }
            _atomic_write_json(self.state_file, state)
            LOGGER.info(
                "Daemon listening on %s:%d (pid=%d, state=%s, idle_timeout=%.0fs)",
                bound_host,
                bound_port,
                os.getpid(),
                self.state_file,
                self.idle_timeout_s,
            )

            while not self._stop_event.is_set():
                try:
                    conn, _addr = sock.accept()
                except socket.timeout:
                    if (
                        self.idle_timeout_s > 0
                        and not self._is_busy()
                        and (time.monotonic() - self._last_activity) >= self.idle_timeout_s
                    ):
                        LOGGER.info("Idle timeout (%.0fs) reached; exiting.", self.idle_timeout_s)
                        break
                    continue
                except OSError:
                    if self._stop_event.is_set():
                        break
                    raise

                t = threading.Thread(
                    target=self._handle_client,
                    args=(conn,),
                    name="dp2-client",
                    daemon=True,
                )
                t.start()

            return 0
        finally:
            if self._server_sock is not None:
                try:
                    self._server_sock.close()
                except OSError:
                    pass
            if self._engine is not None:
                self._engine.shutdown()
            _remove_owned_state_file(self.state_file, os.getpid())
            self.lock.release()
            LOGGER.info("Daemon exited cleanly (pid=%d).", os.getpid())


def configure_logging(log_file: Path, verbose: bool = False) -> None:
    log_file.parent.mkdir(parents=True, exist_ok=True)
    handlers: list[logging.Handler] = [
        RotatingFileHandler(log_file, maxBytes=5 * 1024 * 1024, backupCount=2, encoding="utf-8")
    ]
    if sys.stderr is not None:
        handlers.append(logging.StreamHandler(sys.stderr))
    logging.basicConfig(
        level=logging.DEBUG if verbose else logging.INFO,
        format="%(asctime)s [%(levelname)s] %(name)s: %(message)s",
        handlers=handlers,
        force=True,
    )


def main(argv: list[str] | None = None) -> int:
    parser = argparse.ArgumentParser(description="BAE Depth Pro 2 persistent GPU/MPS daemon.")
    parser.add_argument("--state-file", type=Path, default=default_state_file())
    parser.add_argument("--models-dir", type=Path, default=default_models_dir())
    parser.add_argument("--log-file", type=Path, default=None)
    parser.add_argument("--mutex-name", type=str, default=MUTEX_NAME)
    parser.add_argument("--lock-file", type=Path, default=None)
    parser.add_argument("--idle-timeout", type=float, default=DEFAULT_IDLE_TIMEOUT_S)
    parser.add_argument("--port", type=int, default=0)
    parser.add_argument("--device", type=str, default=None, choices=("auto", "cuda", "mps", "cpu"))
    parser.add_argument("--verbose", action="store_true")
    args = parser.parse_args(argv)

    log_file = args.log_file or (
        args.state_file.parent / "worker.log" if args.state_file else default_log_file()
    )
    configure_logging(log_file, verbose=args.verbose)

    try:
        daemon = DepthPro2Daemon(
            state_file=args.state_file,
            models_dir=args.models_dir,
            mutex_name=args.mutex_name,
            lock_file=args.lock_file,
            idle_timeout_s=args.idle_timeout,
            port=args.port,
            device=args.device,
        )
        return daemon.run()
    except Exception:  # noqa: BLE001
        LOGGER.exception("Fatal daemon startup error")
        return 1
