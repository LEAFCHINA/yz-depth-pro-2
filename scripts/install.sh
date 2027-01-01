#!/usr/bin/env bash
set -euo pipefail

# Installer for YZ Depth pro2 (.plugin) on macOS Apple Silicon (arm64).
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"

PLUGIN_PATH=""
WORKER_DIR=""
DATA_DIR=""
MODELS_DIR=""
SETUP_WORKER=0

while [[ $# -gt 0 ]]; do
    case "$1" in
        --plugin)
            PLUGIN_PATH="$2"
            shift 2
            ;;
        --worker)
            WORKER_DIR="$2"
            shift 2
            ;;
        --data-dir)
            DATA_DIR="$2"
            shift 2
            ;;
        --models)
            MODELS_DIR="$2"
            shift 2
            ;;
        --setup-worker)
            SETUP_WORKER=1
            shift
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./scripts/install.sh [options]
  --plugin <path>    Path to YZDepthPro2.plugin bundle (auto-detected if omitted)
  --worker <path>    Path to worker/ directory (defaults to <repo>/worker)
  --data-dir <path>  Optional custom data directory (defaults to YZDepthPro2 or populated legacy DepthPro2)
  --models <path>    Optional custom models directory
  --setup-worker     Also create worker/.venv via uv (Python 3.12) and install requirements-macos.txt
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

if [[ -z "$PLUGIN_PATH" ]]; then
    if [[ -d "$REPO_ROOT/YZDepthPro2.plugin" ]]; then
        PLUGIN_PATH="$REPO_ROOT/YZDepthPro2.plugin"
    elif [[ -d "$REPO_ROOT/dist/YZDepthPro2.plugin" ]]; then
        PLUGIN_PATH="$REPO_ROOT/dist/YZDepthPro2.plugin"
    else
        echo "ERROR: YZDepthPro2.plugin not found. Extract the release zip or run ./scripts/package_macos.sh first." >&2
        exit 1
    fi
fi
if [[ ! -d "$PLUGIN_PATH" ]]; then
    echo "ERROR: Plugin bundle does not exist: $PLUGIN_PATH" >&2
    exit 1
fi

if [[ -z "$WORKER_DIR" ]]; then
    WORKER_DIR="$REPO_ROOT/worker"
fi
if [[ ! -d "$WORKER_DIR" ]]; then
    echo "ERROR: Worker directory not found: $WORKER_DIR" >&2
    exit 1
fi
WORKER_DIR="$(cd "$WORKER_DIR" && pwd)"

if [[ "$SETUP_WORKER" -eq 1 ]]; then
    if ! command -v uv >/dev/null 2>&1; then
        echo "ERROR: uv is required for --setup-worker. Install from https://docs.astral.sh/uv/" >&2
        exit 1
    fi
    echo "Setting up Python 3.12 virtualenv in $WORKER_DIR/.venv ..."
    uv venv --python 3.12 "$WORKER_DIR/.venv"
    uv pip install --python "$WORKER_DIR/.venv/bin/python3" -r "$WORKER_DIR/requirements-macos.txt"
fi

BAE_ROOT="$HOME/Library/Application Support/BAE"
PLUGINS_ROOT="$BAE_ROOT/Plug-ins"
PLUGIN_DEST_DIR="$PLUGINS_ROOT/YZDepthPro2"
LEGACY_PLUGIN_DIR="$PLUGINS_ROOT/DepthPro2"
DEST_PLUGIN="$PLUGIN_DEST_DIR/YZDepthPro2.plugin"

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
    echo "Info: Reusing existing legacy data directory to preserve downloaded models: $STATE_DIR"
else
    STATE_DIR="$BAE_ROOT/YZDepthPro2"
fi
CONFIG_PATH="$STATE_DIR/config.json"

# Remove legacy DepthPro2 plugin directory if present so duplicate YZ_DepthPro2 never coexists.
if [[ -d "$LEGACY_PLUGIN_DIR" ]]; then
    echo "Removing legacy plug-in directory to avoid duplicate Match Name YZ_DepthPro2: $LEGACY_PLUGIN_DIR"
    rm -rf "$LEGACY_PLUGIN_DIR"
fi

mkdir -p "$PLUGIN_DEST_DIR" "$STATE_DIR"
rm -rf "$DEST_PLUGIN"
ditto "$PLUGIN_PATH" "$DEST_PLUGIN"
xattr -cr "$DEST_PLUGIN" || true

# Write UTF-8 JSON safely (handles spaces/quotes in paths).
/usr/bin/python3 - "$CONFIG_PATH" "$WORKER_DIR" "$MODELS_DIR" <<'PY'
import json
import sys
from pathlib import Path

config_path, worker_dir, models_dir = sys.argv[1], sys.argv[2], sys.argv[3]
cfg = {"worker_dir": worker_dir}
if models_dir.strip():
    cfg["models_dir"] = models_dir.strip()
Path(config_path).write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")
PY

echo "Installed YZ Depth pro2 : $DEST_PLUGIN"
echo "Wrote config            : $CONFIG_PATH"
echo "Worker directory        : $WORKER_DIR"
if [[ ! -x "$WORKER_DIR/.venv/bin/python3" ]]; then
    echo ""
    echo "Next step -- create the isolated Python 3.12 environment (if not done yet):"
    echo "  cd \"$WORKER_DIR\""
    echo "  uv venv --python 3.12"
    echo "  uv pip install --python ./.venv/bin/python3 -r requirements-macos.txt"
fi
echo "Restart BAE or click 'Search Again' in Preferences > Plug-in & Script Folders."
