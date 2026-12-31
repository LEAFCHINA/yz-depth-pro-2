"""Headless pythonw.exe entrypoint (no console window) for BAE Depth Pro 2 daemon."""

from __future__ import annotations

import os
import sys
from pathlib import Path

# pythonw.exe can leave stdout/stderr as None; ensure worker imports work regardless of CWD.
_WORKER_DIR = Path(__file__).resolve().parent
if str(_WORKER_DIR) not in sys.path:
    sys.path.insert(0, str(_WORKER_DIR))
os.chdir(_WORKER_DIR)

from dp2_worker.daemon import main  # noqa: E402

if __name__ == "__main__":
    raise SystemExit(main())
