#!/usr/bin/env bash
set -euo pipefail

# Uninstaller for YZ Depth pro2 (.plugin) on macOS Apple Silicon (arm64).
DATA_DIR=""
REMOVE_MODELS=0
AUTO_YES=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --data-dir)
            DATA_DIR="$2"
            shift 2
            ;;
        --remove-models)
            REMOVE_MODELS=1
            shift
            ;;
        --yes|-y)
            AUTO_YES=1
            shift
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./scripts/uninstall.sh [options]
  --data-dir <path>  Optional custom data directory
  --remove-models    Also delete downloaded model weights (models/)
  --yes, -y          Skip interactive confirmation prompts
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $1" >&2
            exit 1
            ;;
    esac
done

is_populated_data_dir() {
    local d="$1"
    [[ -d "$d" ]] && { [[ -e "$d/config.json" ]] || [[ -e "$d/models" ]] || [[ -e "$d/daemon.json" ]]; }
}

stop_daemon_if_running() {
    local dj="$1/daemon.json"
    if [[ ! -f "$dj" ]]; then
        return 0
    fi
    /usr/bin/python3 - "$dj" <<'PY' || true
import json
import socket
import struct
import sys
from pathlib import Path

p = Path(sys.argv[1])
st = json.loads(p.read_text(encoding="utf-8"))
payload = json.dumps({"cmd": "shutdown", "token": st["token"]}).encode("utf-8")
with socket.create_connection((st["host"], int(st["port"])), timeout=2) as s:
    s.sendall(struct.pack(">I", len(payload)) + payload)
    s.recv(4)
print(f"Sent graceful shutdown to running YZ Depth pro2 daemon (pid {st.get('pid')}).")
PY
    sleep 0.5
}

BAE_ROOT="$HOME/Library/Application Support/BAE"
PLUGINS_ROOT="$BAE_ROOT/Plug-ins"

if [[ -n "$DATA_DIR" ]]; then
    STATE_DIR="$DATA_DIR"
elif [[ -n "${YZ_DP2_DATA_DIR:-}" ]]; then
    STATE_DIR="$YZ_DP2_DATA_DIR"
elif [[ -n "${DEPTHPRO2_DATA_DIR:-}" ]]; then
    STATE_DIR="$DEPTHPRO2_DATA_DIR"
elif is_populated_data_dir "$BAE_ROOT/YZDepthPro2"; then
    STATE_DIR="$BAE_ROOT/YZDepthPro2"
elif is_populated_data_dir "$BAE_ROOT/DepthPro2"; then
    STATE_DIR="$BAE_ROOT/DepthPro2"
else
    STATE_DIR="$BAE_ROOT/YZDepthPro2"
fi

if pgrep -x "bae" >/dev/null 2>&1 || pgrep -x "bae-aex-runner" >/dev/null 2>&1; then
    echo "WARNING: Detected running BAE process(es). Close BAE completely before continuing if removal fails." >&2
fi

stop_daemon_if_running "$STATE_DIR"

for name in "YZDepthPro2" "DepthPro2"; do
    pdir="$PLUGINS_ROOT/$name"
    if [[ -d "$pdir" ]]; then
        echo "Removing plug-in folder: $pdir"
        rm -rf "$pdir"
    fi
done

if [[ "$REMOVE_MODELS" -eq 0 && "$AUTO_YES" -eq 0 && -d "$STATE_DIR/models" ]]; then
    ans=""
    read -r -p "Also delete downloaded model weights (models/)? / 是否同时删除已下载的模型权重? [y/N] " ans
    low="$(echo "$ans" | tr '[:upper:]' '[:lower:]')"
    if [[ "$low" == "y" || "$low" == "yes" ]]; then
        REMOVE_MODELS=1
    fi
fi

if [[ -d "$STATE_DIR" ]]; then
    if [[ -d "$STATE_DIR/worker" ]]; then
        echo "Removing managed worker: $STATE_DIR/worker"
        rm -rf "$STATE_DIR/worker"
    fi
    for f in config.json daemon.json daemon.lock plugin.log worker.log; do
        rm -f "$STATE_DIR/$f"
    done
    if [[ "$REMOVE_MODELS" -eq 1 && -d "$STATE_DIR/models" ]]; then
        echo "Removing model weights: $STATE_DIR/models"
        rm -rf "$STATE_DIR/models"
    elif [[ -d "$STATE_DIR/models" ]]; then
        echo "Preserved downloaded model weights: $STATE_DIR/models"
    fi
    rmdir "$STATE_DIR" 2>/dev/null || true
fi

echo ""
echo "Uninstall complete. / 卸载完成。"
