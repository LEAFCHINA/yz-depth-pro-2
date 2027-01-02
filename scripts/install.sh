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
MANAGED=0
AUTO_YES=0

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
        --managed)
            MANAGED=1
            shift
            ;;
        --yes|-y)
            AUTO_YES=1
            shift
            ;;
        -h|--help)
            cat <<'EOF'
Usage: ./scripts/install.sh [options]
  --plugin <path>    Path to YZDepthPro2.plugin bundle (auto-detected if omitted)
  --worker <path>    Path to worker/ directory (defaults to <repo>/worker)
  --data-dir <path>  Optional custom data directory (defaults to YZDepthPro2 or populated legacy DepthPro2)
  --models <path>    Optional custom models directory
  --managed          Copy worker/ source into <data-dir>/worker/ so the extracted folder can be deleted
  --setup-worker     Create worker/.venv via uv (Python 3.12) and install requirements-macos.txt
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

find_uv() {
    if command -v uv >/dev/null 2>&1; then
        command -v uv
        return 0
    fi
    for cand in "$HOME/.local/bin/uv" "$HOME/.cargo/bin/uv" "/opt/homebrew/bin/uv"; do
        if [[ -x "$cand" ]]; then
            echo "$cand"
            return 0
        fi
    done
    return 1
}

confirm_action() {
    local prompt="$1"
    if [[ "$AUTO_YES" -eq 1 ]]; then
        return 0
    fi
    local ans=""
    read -r -p "$prompt " ans
    if [[ -z "$ans" ]]; then
        return 0
    fi
    local low
    low="$(echo "$ans" | tr '[:upper:]' '[:lower:]')"
    [[ "$low" == "y" || "$low" == "yes" ]]
}

IS_RELEASE_ZIP=0
if [[ ! -f "$REPO_ROOT/plugin/Cargo.toml" ]]; then
    IS_RELEASE_ZIP=1
fi
USE_MANAGED=0
if [[ "$MANAGED" -eq 1 ]] || { [[ "$IS_RELEASE_ZIP" -eq 1 ]] && [[ -z "$WORKER_DIR" ]]; }; then
    USE_MANAGED=1
fi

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
SOURCE_WORKER_DIR="$(cd "$WORKER_DIR" && pwd)"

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

if [[ "$USE_MANAGED" -eq 1 ]]; then
    EFFECTIVE_WORKER_DIR="$STATE_DIR/worker"
else
    EFFECTIVE_WORKER_DIR="$SOURCE_WORKER_DIR"
fi

if [[ "$SETUP_WORKER" -eq 1 ]]; then
    UV_EXISTING="$(find_uv || true)"
    echo ""
    echo "=== Installation Plan / 安装计划 ==="
    echo "Plug-in destination / 插件路径 : $DEST_PLUGIN"
    echo "Worker directory    / 运行目录 : $EFFECTIVE_WORKER_DIR $(if [[ "$USE_MANAGED" -eq 1 ]]; then echo "(managed copy / 独立托管副本)"; else echo "(source tree / 源码目录)"; fi)"
    echo "Data & models dir   / 数据目录 : $STATE_DIR"
    echo "Dependencies        / 运行依赖 : Python 3.12 + PyTorch (MPS/CPU) via requirements-macos.txt"
    if [[ -z "$UV_EXISTING" ]]; then
        echo "uv tool             / uv 工具  : Not found -> will install from https://astral.sh/uv/install.sh"
    else
        echo "uv tool             / uv 工具  : $UV_EXISTING"
    fi
    echo ""
    echo "Note: System global Python is NEVER modified. Model weights are NOT downloaded yet"
    echo "      (first render prompts before downloading; Apple LICENSE_MODEL non-commercial only)."
    echo "注意：不会修改系统全局 Python，也不会在此下载模型权重（首次渲染时会弹出确认框）。"
    echo ""
    if ! confirm_action "Proceed with installation? / 是否继续安装? [Y/n]"; then
        echo "Installation cancelled by user. / 用户已取消安装。"
        exit 0
    fi
fi

# Remove legacy DepthPro2 plugin directory if present so duplicate YZ_DepthPro2 never coexists.
if [[ -d "$LEGACY_PLUGIN_DIR" ]]; then
    echo "Removing legacy plug-in directory to avoid duplicate Match Name YZ_DepthPro2: $LEGACY_PLUGIN_DIR"
    rm -rf "$LEGACY_PLUGIN_DIR"
fi

mkdir -p "$PLUGIN_DEST_DIR" "$STATE_DIR"
rm -rf "$DEST_PLUGIN"
ditto "$PLUGIN_PATH" "$DEST_PLUGIN"
xattr -cr "$DEST_PLUGIN" || true

if [[ "$USE_MANAGED" -eq 1 ]]; then
    echo "Copying worker source into managed location: $EFFECTIVE_WORKER_DIR"
    /usr/bin/python3 - "$SOURCE_WORKER_DIR" "$EFFECTIVE_WORKER_DIR" <<'PY'
import shutil
import sys
from pathlib import Path

src = Path(sys.argv[1]).resolve()
dst = Path(sys.argv[2]).resolve()
if src != dst:
    dst.mkdir(parents=True, exist_ok=True)
    skip_dirs = {".venv", "__pycache__", ".pytest_cache", "models", "dist", "build"}
    skip_exts = {".pt", ".pth", ".safetensors", ".onnx", ".engine", ".pyc", ".log", ".part"}
    for item in src.rglob("*"):
        if not item.is_file():
            continue
        rel = item.relative_to(src)
        if any(part in skip_dirs for part in rel.parts):
            continue
        if item.suffix.lower() in skip_exts:
            continue
        if item.name in {"daemon.json", "config.json", "daemon.lock"}:
            continue
        target = dst / rel
        target.parent.mkdir(parents=True, exist_ok=True)
        shutil.copy2(item, target)
PY
fi

# Write UTF-8 JSON safely while preserving any existing models_dir if --models was omitted.
/usr/bin/python3 - "$CONFIG_PATH" "$EFFECTIVE_WORKER_DIR" "$MODELS_DIR" <<'PY'
import json
import sys
from pathlib import Path

config_path, worker_dir, models_dir = Path(sys.argv[1]), sys.argv[2], sys.argv[3].strip()
existing = {}
if config_path.is_file():
    try:
        existing = json.loads(config_path.read_text(encoding="utf-8"))
    except Exception:
        existing = {}
cfg = {"worker_dir": worker_dir}
if models_dir:
    cfg["models_dir"] = models_dir
elif isinstance(existing.get("models_dir"), str) and existing["models_dir"].strip():
    cfg["models_dir"] = existing["models_dir"].strip()
config_path.write_text(json.dumps(cfg, indent=2) + "\n", encoding="utf-8")
PY

if [[ "$SETUP_WORKER" -eq 1 ]]; then
    UV_BIN="$(find_uv || true)"
    if [[ -z "$UV_BIN" ]]; then
        echo ""
        echo "Installing uv from official Astral installer ..."
        curl -LsSf https://astral.sh/uv/install.sh | sh
        UV_BIN="$(find_uv || true)"
        if [[ -z "$UV_BIN" ]]; then
            echo "ERROR: uv was installed but could not be found in PATH. Restart Terminal and re-run Install.command." >&2
            exit 1
        fi
    fi
    echo ""
    echo "Setting up Python 3.12 virtualenv in $EFFECTIVE_WORKER_DIR/.venv ..."
    "$UV_BIN" venv --python 3.12 "$EFFECTIVE_WORKER_DIR/.venv"
    "$UV_BIN" pip install --python "$EFFECTIVE_WORKER_DIR/.venv/bin/python3" -r "$EFFECTIVE_WORKER_DIR/requirements-macos.txt"
    "$EFFECTIVE_WORKER_DIR/.venv/bin/python3" -c "import torch, torchvision, timm, av, pillow_heif, huggingface_hub; print('torch=' + torch.__version__, 'mps=' + str(torch.backends.mps.is_available()))"
fi

echo ""
echo "Installed YZ Depth pro2 : $DEST_PLUGIN"
echo "Wrote config            : $CONFIG_PATH"
echo "Worker directory        : $EFFECTIVE_WORKER_DIR"
if [[ "$USE_MANAGED" -eq 1 ]]; then
    echo ""
    echo "You can now safely delete the downloaded zip and extracted installer folder."
    echo "现在可以安全删除下载的压缩包与解压目录，不会影响插件运行。"
fi
if [[ ! -x "$EFFECTIVE_WORKER_DIR/.venv/bin/python3" ]]; then
    echo ""
    echo "Next step -- create the isolated Python 3.12 environment (if not done yet):"
    echo "  cd \"$EFFECTIVE_WORKER_DIR\""
    echo "  uv venv --python 3.12"
    echo "  uv pip install --python ./.venv/bin/python3 -r requirements-macos.txt"
fi
echo "Restart BAE or click 'Search Again' in Preferences > Plug-in & Script Folders."
