#!/usr/bin/env bash
set -euo pipefail

# Build, ad-hoc sign, leak-scan, and package YZ Depth pro2 for macOS Apple Silicon (arm64).
VERSION="${1:-0.1.4}"
SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
REPO_ROOT="$(cd "$SCRIPT_DIR/.." && pwd)"
OUTPUT_DIR="${2:-$REPO_ROOT/dist}"

TARGET="aarch64-apple-darwin"
CARGO_HOME_EFF="${CARGO_HOME:-$HOME/.cargo}"
RUSTUP_HOME_EFF="${RUSTUP_HOME:-$HOME/.rustup}"

# Put $HOME first so more specific prefixes ($CARGO_HOME, $RUSTUP_HOME, $REPO_ROOT) win.
# Use 0x1f separator in CARGO_ENCODED_RUSTFLAGS so paths containing spaces remap cleanly.
# Set Mach-O LC_ID_DYLIB via -install_name so the build-dir absolute path is never embedded.
REMAP_FLAGS=(
    "--remap-path-prefix=$HOME=/user"
    "--remap-path-prefix=$CARGO_HOME_EFF=/cargo"
    "--remap-path-prefix=$RUSTUP_HOME_EFF=/rustup"
    "--remap-path-prefix=$REPO_ROOT=/src"
    "-C"
    "link-arg=-Wl,-install_name,@rpath/YZDepthPro2"
)
IFS=$'\x1f'
ENCODED_FLAGS="${REMAP_FLAGS[*]}"
unset IFS
C_PREFIX_FLAGS="-ffile-prefix-map=$HOME=/user -ffile-prefix-map=$CARGO_HOME_EFF=/cargo -ffile-prefix-map=$RUSTUP_HOME_EFF=/rustup -ffile-prefix-map=$REPO_ROOT=/src"

echo "=== Building libdepth_pro_2.dylib ($TARGET, v$VERSION) ==="
env -u RUSTFLAGS \
    CARGO_ENCODED_RUSTFLAGS="$ENCODED_FLAGS" \
    CFLAGS="${CFLAGS:-} $C_PREFIX_FLAGS" \
    cargo build --manifest-path "$REPO_ROOT/plugin/Cargo.toml" --release --target "$TARGET" --lib

echo "=== Generating Classic Carbon .rsrc PiPL ==="
PKG_NAME="YZ-Depth-Pro2-v${VERSION}-macos-arm64"
STAGE="$OUTPUT_DIR/$PKG_NAME"
ZIP_PATH="$OUTPUT_DIR/${PKG_NAME}.zip"
SHA_PATH="${ZIP_PATH}.sha256"

rm -rf "$STAGE" "$ZIP_PATH" "$SHA_PATH"
mkdir -p "$STAGE"

BUNDLE="$STAGE/YZDepthPro2.plugin"
CONTENTS="$BUNDLE/Contents"
mkdir -p "$CONTENTS/MacOS" "$CONTENTS/Resources"

cargo run --manifest-path "$REPO_ROOT/plugin/Cargo.toml" --release --bin gen_macos_rsrc -- \
    "$CONTENTS/Resources/YZDepthPro2.rsrc"

DYLIB="$REPO_ROOT/plugin/target/$TARGET/release/libdepth_pro_2.dylib"
cp "$DYLIB" "$CONTENTS/MacOS/YZDepthPro2"
chmod 755 "$CONTENTS/MacOS/YZDepthPro2"

# PkgInfo: 8 bytes (AE effect package type + creator), no trailing newline.
printf 'eFKTFXTC' > "$CONTENTS/PkgInfo"

# Info.plist: keep strictly free of com.adobe. identifiers.
cat > "$CONTENTS/Info.plist" <<EOF
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
    <key>CFBundleDevelopmentRegion</key>
    <string>en</string>
    <key>CFBundleDisplayName</key>
    <string>YZ Depth pro2</string>
    <key>CFBundleExecutable</key>
    <string>YZDepthPro2</string>
    <key>CFBundleIdentifier</key>
    <string>tools.yz.depth-pro-2</string>
    <key>CFBundleInfoDictionaryVersion</key>
    <string>6.0</string>
    <key>CFBundleName</key>
    <string>YZ Depth pro2</string>
    <key>CFBundlePackageType</key>
    <string>eFKT</string>
    <key>CFBundleShortVersionString</key>
    <string>${VERSION}</string>
    <key>CFBundleSignature</key>
    <string>FXTC</string>
    <key>CFBundleVersion</key>
    <string>${VERSION}</string>
    <key>LSMinimumSystemVersion</key>
    <string>13.0</string>
    <key>NSHighResolutionCapable</key>
    <true/>
</dict>
</plist>
EOF

echo "=== Ad-hoc signing bundle (no hardened runtime for BAE compatibility) ==="
codesign --force --deep --sign - "$BUNDLE"
codesign --verify --deep --strict "$BUNDLE"

# Copy docs, root double-click launchers, and installer/uninstaller scripts.
for launcher in Install.command Uninstall.command; do
    if [[ -f "$REPO_ROOT/$launcher" ]]; then
        cp "$REPO_ROOT/$launcher" "$STAGE/$launcher"
        chmod 755 "$STAGE/$launcher"
    fi
done
for doc in README.md LICENSE THIRD_PARTY_NOTICES.md protocol.md; do
    if [[ -f "$REPO_ROOT/$doc" ]]; then
        cp "$REPO_ROOT/$doc" "$STAGE/$doc"
    fi
done
mkdir -p "$STAGE/scripts"
for sc in install.sh uninstall.sh; do
    cp "$REPO_ROOT/scripts/$sc" "$STAGE/scripts/$sc"
    chmod 755 "$STAGE/scripts/$sc"
done

# Copy worker source without venv, caches, logs, daemon state, or model weights.
/usr/bin/python3 - "$REPO_ROOT/worker" "$STAGE/worker" <<'PY'
import shutil
import sys
from pathlib import Path

src = Path(sys.argv[1])
dst = Path(sys.argv[2])
skip_dirs = {".venv", "__pycache__", ".pytest_cache", "models", "dist", "build"}
skip_exts = {".pt", ".pth", ".safetensors", ".onnx", ".engine", ".pyc", ".log"}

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

echo "=== Running leak & weight hygiene scan ==="
/usr/bin/python3 - "$STAGE" <<'PY'
import os
import sys
from pathlib import Path

stage = Path(sys.argv[1])
forbidden_exts = {".pt", ".pth", ".safetensors", ".onnx", ".engine", ".pdb"}
forbidden_bytes = [
    b"/Users/runner",
    b"com.adobe.",
    b"depth_pro_2.pdb",
]
for env_key in ("USER", "USERNAME"):
    val = os.environ.get(env_key, "").strip()
    if len(val) >= 3 and val.lower() not in {"runner", "admin", "root", "user"}:
        forbidden_bytes.append(val.encode("utf-8"))

errors = []
for p in stage.rglob("*"):
    if not p.is_file():
        continue
    if p.suffix.lower() in forbidden_exts:
        errors.append(f"forbidden file extension: {p.relative_to(stage)}")
        continue
    data = p.read_bytes()
    low = data.lower()
    for pat in forbidden_bytes:
        pos = low.find(pat.lower())
        if pos != -1:
            start = max(0, pos - 24)
            end = min(len(data), pos + len(pat) + 64)
            snippet = data[start:end].decode("ascii", errors="replace")
            errors.append(f"forbidden pattern {pat!r} in {p.relative_to(stage)} (e.g. {snippet!r})")

if errors:
    for e in errors:
        print(f"LEAK CHECK FAILED: {e}", file=sys.stderr)
    sys.exit(1)
print("Leak scan passed (0 hits).")
PY

echo "=== Archiving with ditto (preserves macOS executable bits & signature) ==="
ditto -c -k --keepParent "$STAGE" "$ZIP_PATH"
(cd "$OUTPUT_DIR" && shasum -a 256 "$(basename "$ZIP_PATH")" > "$(basename "$SHA_PATH")")

echo "Packaged release : $ZIP_PATH"
echo "SHA256 file      : $SHA_PATH"
cat "$SHA_PATH"
