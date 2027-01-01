# BAE Depth Pro 2 IPC Protocol (v1.2)

Shared contract between `YZ Depth pro2` (`YZDepthPro2.aex` on Windows / `YZDepthPro2.plugin` on macOS, `v0.1.3+`) and the persistent local daemon (`worker/`). Adds mandatory `allow_download` confirmation gate and SHA-256 checksum verification (v1.2).

## 1. Discovery & Single-Instance Lifecycle

- **Base directory** (overridable via `YZ_DP2_DATA_DIR` or `DEPTHPRO2_DATA_DIR`):
  - Windows: `%LOCALAPPDATA%\BAE\YZDepthPro2\` (reuses legacy `%LOCALAPPDATA%\BAE\DepthPro2\` automatically if populated with `config.json`, `models`, or `daemon.json` and `YZDepthPro2\` is not yet populated)
  - macOS: `~/Library/Application Support/BAE/YZDepthPro2/` (same legacy `DepthPro2/` fallback)
  - Linux (fallback): `$XDG_DATA_HOME/BAE/YZDepthPro2/` or `~/.local/share/BAE/YZDepthPro2/` (same legacy `DepthPro2/` fallback)
- **State file**: `<base_dir>/daemon.json` (overridable via `--state-file`).
  Written atomically (write temp file in same directory, flush, rename/replace).
- **Models directory**: `<base_dir>/models/` (overridable via `DEPTHPRO2_MODEL_DIR` or `--models-dir`).
- **Config file (optional, written by installer)**: `<base_dir>/config.json` (used by the plug-in to locate `worker/` and optional `models_dir`).
- **Single-instance guard**:
  - Windows: named mutex `Local\BAE_DepthPro2_Daemon_v1` (overridable via `--mutex-name` for isolated tests).
  - macOS / POSIX: `fcntl.flock(LOCK_EX | LOCK_NB)` on `<base_dir>/daemon.lock` (overridable via `--lock-file` for isolated tests). Never unlink the lockfile on exit.
- **Bind address**: `127.0.0.1:0` (IPv4 loopback only, OS-assigned ephemeral free port).
- **Auth**: Cryptographic random 32-char lowercase hex `token` generated per daemon launch; validated in constant time on every request.

### `daemon.json` Schema

```json
{
  "version": 1,
  "pid": 12345,
  "host": "127.0.0.1",
  "port": 54321,
  "token": "0123456789abcdef0123456789abcdef",
  "worker_dir": "C:\\Users\\...\\bae-depth-pro-2\\worker",
  "models_dir": "C:\\Users\\...\\AppData\\Local\\BAE\\YZDepthPro2\\models"
}
```

### Auto-Spawn Entrypoint

- Windows (no console flash): `<worker_dir>\.venv\Scripts\pythonw.exe <worker_dir>\start_worker.pyw`
- macOS / POSIX (detached `setsid`, inherited FDs closed): `<worker_dir>/.venv/bin/python3 <worker_dir>/start_worker.py`
- Optional CLI args: `--state-file <path>`, `--models-dir <path>`, `--mutex-name <name>`, `--lock-file <path>`, `--idle-timeout <seconds>` (default `1800`; `0` disables idle exit), `--port <u16>` (default `0`), `--device auto|cuda|mps|cpu` (default `auto`).
- If the single-instance lock is already held, a second launch exits immediately with code `0` without overwriting `daemon.json`.

## 2. Wire Framing

- Stream protocol: TCP over `127.0.0.1`.
- Every message (request, intermediate progress, final response) is framed as:
  `[u32 big-endian byte_len][UTF-8 JSON payload]`
- Maximum accepted payload size: `16 MiB` (`16777216` bytes).
- Persistent connections are supported (multiple sequential requests on one socket), and clients may also open one connection per request.
- `ping` does not wait on the GPU inference lock, so health checks remain responsive during cold loads or inference. `infer` and `clear_cache` serialize on the GPU lock.

## 3. Shared Memory Pixel Transport (Zero-Copy)

- **Windows**: Named pagefile-backed mapping (`CreateFileMappingW(INVALID_HANDLE_VALUE, ..., PAGE_READWRITE, ..., name)` on client; `mmap.mmap(-1, shm_size, tagname=shm_name, access=mmap.ACCESS_WRITE)` on server).
  - Naming convention: `Local\bae_dp2_<client_pid>_<req_id>` (ASCII, no spaces).
- **macOS / POSIX**: Absolute path to a regular `0o600` temp file owned by the current user (`MAP_SHARED` / `r+b` `mmap`), sized to `shm_size` (e.g., `/tmp/bae_dp2_<client_pid>_<req_id>.shm` or `~/Library/Application Support/BAE/YZDepthPro2/shm/bae_dp2_<client_pid>_<req_id>.shm`).
  - Server rejects relative paths, symlinks (`O_NOFOLLOW`), non-regular files, and files not owned by the current UID or smaller than `shm_size`.
  - Client unlinks the temp file after receiving the final response (on drop).
- All values are **little-endian IEEE 754 `float32`**, contiguous row-major (no row padding).

| Region | Offset | Size (bytes) | Shape / Range |
| --- | --- | --- | --- |
| Input RGB | `in_offset` (default `0`, 4-byte aligned) | `H * W * 3 * 4` | `(H, W, 3)` RGB in `[0.0, 1.0]` (non-finite clamped to `0.0`, values clamped to `[0.0, 1.0]`) |
| Output Inverse Depth | `out_offset` (64-byte aligned, non-overlapping) | `H * W * 4` | `(H, W)` focal-normalized inverse depth `>= 0.0` (`0.0` = infinity / sky, finite, no NaN/Inf) |

Validation rules:
- `1 <= width <= 8192`, `1 <= height <= 8192`.
- `in_offset % 4 == 0`, `out_offset % 64 == 0`.
- Input and output byte ranges must not overlap.
- `shm_size >= max(in_offset + H * W * 12, out_offset + H * W * 4)`.
- Client must keep the shared memory mapping open until receiving the final `done` or `error` frame.

### Output Depth Convention

- Returned tensor is **focal-normalized inverse depth**:
  `inverse_depth = focal_length_px / (width * z_meters)`
- `z_meters` is depth along the camera optical axis (not Euclidean distance).
- `focal_length_px` returned by the daemon is always in pixels of the **original** `(width, height)` input image (invariant under uniform aspect-preserving resize before inference).
- Conversion in host plugin:
  - `inverse_depth == 0.0` -> sky / infinite distance (`z = inf`, clamp cleanly when outputting finite Z).
  - `inverse_depth > 0.0` -> `z_meters = focal_length_px / (width * inverse_depth)`.

## 4. Commands

Every request JSON object must include `"cmd"` and `"token"`. Invalid/missing tokens return:
`{"ok": false, "status": "error", "error": "unauthorized"}`

### 4.1 `ping`

Request:
```json
{
  "cmd": "ping",
  "token": "<32-hex>"
}
```

Response:
```json
{
  "ok": true,
  "status": "done",
  "version": 1,
  "gpu": "NVIDIA GeForce RTX 5090 D",
  "device": "cuda",
  "vram_free_mb": 15200,
  "vram_total_mb": 32607,
  "loaded_tier": "B",
  "available_tiers": ["S", "B", "L", "H+"],
  "downloaded_tiers": ["S", "B"],
  "fov_downloaded": true,
  "busy": false
}
```
(`device` is `"cuda"`, `"mps"`, or `"cpu"`. On `"mps"`, `gpu` reports `"Apple Silicon (MPS)"`; `vram_free_mb` / `vram_total_mb` report `0` when unavailable.)

### 4.2 `infer`

Request:
```json
{
  "cmd": "infer",
  "token": "<32-hex>",
  "shm_name": "Local\\bae_dp2_1234_1",
  "shm_size": 14745664,
  "width": 1280,
  "height": 720,
  "in_offset": 0,
  "out_offset": 11059200,
  "tier": "B",
  "max_long_side": 1280,
  "temporal_mode": "single",
  "session_id": "comp-1-layer-2",
  "frame_index": 0,
  "cache_size": 8,
  "fov_mode": "auto",
  "manual_focal_px": 0.0,
  "allow_download": false
}
```

Field notes:
- `tier`: `"S"` | `"B"` | `"L"` | `"H+"`.
- `max_long_side`: `0` keeps native resolution; `> 0` bilinearly downscales only when `max(width, height) > max_long_side` (aspect preserved; never upscales). Replicate-pads to a multiple of `32` inside the model, crops back to `(infer_height, infer_width)`, then bilinearly resizes `inverse_depth` back to `(height, width)`.
- `temporal_mode`: `"single"` | `"causal"`.
- `session_id`: string identifying a layer/comp stream (used only when `temporal_mode == "causal"`). Up to `4` active sessions kept in an LRU cache.
- `frame_index`: integer frame index (`>= 0`). In `"causal"` mode, KV cache auto-resets (`cache_reset: true`) if the session is new, `frame_index != last_frame + 1`, or `(tier, infer_width, infer_height, cache_size)` changed.
- `cache_size`: clamped/validated to `2..=16` in `"causal"` mode (ignored in `"single"`).
- `fov_mode`: `"auto"` | `"manual"`.
  - `"auto"`: estimates focal length using shared `DepthPro2-focal` (23.5M). In `"causal"` mode, the session's estimated `focal_length_px` is cached until the session resets.
  - `"manual"`: skips the FoV estimator and echoes `manual_focal_px` (must be `> 0.0`; if `<= 0.0`, falls back to `"auto"` or returns an error — daemon returns `"error"` when `fov_mode == "manual"` and `manual_focal_px <= 0.0`).
- `allow_download`: boolean, **defaults to `false`** when omitted.
  - When `false` and any required checkpoint is missing on disk (and not already loaded in memory), the daemon makes **zero network requests** and immediately replies:
    ```json
    {
      "ok": false,
      "status": "download_required",
      "missing": [
        {
          "tier": "B",
          "filename": "depthpro2-b-xb7m9egktw.pt",
          "expected_bytes": 386124571,
          "url": "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-b-xb7m9egktw.pt",
          "sha256": "172a7bf6c3e2078a31b56f47148f861e25961f5bb0247b999fd7bad9f1036aae"
        }
      ],
      "models_dir": "C:\\Users\\...\\AppData\\Local\\BAE\\YZDepthPro2\\models",
      "error": "Model weights are not downloaded yet; user confirmation is required before downloading (Apple LICENSE_MODEL: non-commercial research only)."
    }
    ```
  - Only when `allow_download` is `true` does the daemon download missing checkpoints (with `~0.25 s` progress frames and mandatory SHA-256 verification before promoting `.part` to the final path).
  - Pre-existing local `.pt` files are SHA-256 verified once per `(resolved_path, size, mtime_ns)` before loading; on mismatch, the daemon refuses to load and returns `status: "error"` without deleting the user's file.

Intermediate progress frames (zero or more, emitted every `~0.25 s` during model downloads plus initial `0%` / final `100%` frames, and every `~1 s` during cold model loads when taking `> 1 s`):
```json
{
  "ok": true,
  "status": "progress",
  "stage": "downloading",
  "pct": 42,
  "message": "Downloading depthpro2-l (546.0 / 1300.0 MB)...",
  "downloaded_bytes": 572522496,
  "total_bytes": 1363148800,
  "speed_bps": 19450000.0,
  "tier": "L",
  "filename": "depthpro2-l-tegstu7fim.pt",
  "url": "https://ml-site.cdn-apple.com/models/depth-pro-2/depthpro2-l-tegstu7fim.pt",
  "models_dir": "C:\\Users\\...\\AppData\\Local\\BAE\\YZDepthPro2\\models"
}
```
- `stage`: `"downloading"` | `"loading"`.
- `pct`: integer `0..=100`.
- Additive fields present on `"downloading"` frames (optional on `"loading"` frames for backward compatibility):
  - `downloaded_bytes`: integer bytes received so far.
  - `total_bytes`: integer bytes from `Content-Length`, or `0` if unknown.
  - `speed_bps`: float smoothed bytes/second (EMA).
  - `tier`: string (`"S"` | `"B"` | `"L"` | `"H+"` | `"FoV"`).
  - `filename`: checkpoint filename on disk.
  - `url`: official Apple CDN download URL.
  - `models_dir`: resolved local destination directory.
- **Cancellation:** To cancel an in-flight download, the client simply closes its TCP socket. On the next progress write (`<= ~0.25 s`), the daemon catches the socket error, aborts the HTTP stream, removes the incomplete `.part` temp file, releases the GPU lock, and stays healthy for subsequent requests.
- Clients MUST keep reading framed messages until `status` is `"done"` or `"error"`. On BAE, receiving progress frames lets the plugin pulse lightly and check `PF_ABORT` so `Patience::FRAME` (`< 1%` CPU for `30 s`) does not kill a healthy first-frame download/load.

Final success response:
```json
{
  "ok": true,
  "status": "done",
  "focal_length_px": 1124.5,
  "inv_depth_min": 0.0,
  "inv_depth_max": 0.842,
  "infer_ms": 48.2,
  "cache_reset": false,
  "tier": "B",
  "infer_width": 1280,
  "infer_height": 720
}
```

Error response:
```json
{
  "ok": false,
  "status": "error",
  "error": "human-readable error message"
}
```

### 4.3 `clear_cache`

Request:
```json
{
  "cmd": "clear_cache",
  "token": "<32-hex>",
  "session_id": null
}
```
If `session_id` is `null` (or omitted), clears all causal KV-cache sessions and releases unused CUDA cache. If a string, clears only that session.

Response:
```json
{
  "ok": true,
  "status": "done",
  "cleared_sessions": 1
}
```

### 4.4 `shutdown`

Request:
```json
{
  "cmd": "shutdown",
  "token": "<32-hex>"
}
```

Response:
```json
{
  "ok": true,
  "status": "done"
}
```
After replying, the daemon stops accepting connections, releases the mutex, removes `daemon.json` (only if it still holds this daemon's `pid`), and exits with code `0`.

## 5. Model Checkpoints & Licensing

Weights are stored externally under `<base_dir>/models/` (default `%LOCALAPPDATA%\BAE\YZDepthPro2\models\`, or legacy `DepthPro2\models\` if populated; never committed to git or bundled in releases):

| Tier | Checkpoint File | Exact Bytes | SHA-256 |
| --- | --- | ---: | --- |
| `S` | `depthpro2-s-bgcc6f8bg3.pt` | `97312859` | `23ce46c7b39678e2e9d6983fbcfa2366e0f691ffedc300f6cb3efa082f2fc590` |
| `B` | `depthpro2-b-xb7m9egktw.pt` | `386124571` | `172a7bf6c3e2078a31b56f47148f861e25961f5bb0247b999fd7bad9f1036aae` |
| `L` | `depthpro2-l-tegstu7fim.pt` | `1335953363` | `24d717ae51d75a14e3c4c15699c5453129d4e8907cdc53dd756d0d5265f3e769` |
| `H+` | `depthpro2-h-eivtm5w7m5.pt` | `3488607459` | `ae39cfb7b08539f84db4a1e550761716adffb570d5c9ac3aa43a84a818340a2a` |
| `FoV` (shared) | `depthpro2-fov-ew55zg4kq7.pt` | `93884773` | `37fd480f30883879bfed412716fc26e6f5fdd1dbc22fe7a3e37fa659a0a817c4` |

Base URL: `https://ml-site.cdn-apple.com/models/depth-pro-2/`

> **License notice:** Apple's Depth Pro 2 model weights are governed by the **Apple Machine Learning Research Model License Agreement** (non-commercial research and academic development only). Official source notices (`LICENSE`, `LICENSE_MODEL`, `ACKNOWLEDGEMENTS` including Meta DINOv3 License) are preserved in `worker/third_party/ml-depth-pro-2/`.
