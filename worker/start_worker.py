"""CLI entrypoint for launching the BAE Depth Pro 2 daemon."""

from __future__ import annotations

import sys
from pathlib import Path

_WORKER_DIR = Path(__file__).resolve().parent
if str(_WORKER_DIR) not in sys.path:
    sys.path.insert(0, str(_WORKER_DIR))

from dp2_worker.daemon import main

if __name__ == "__main__":
    raise SystemExit(main())
