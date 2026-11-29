#!/usr/bin/env bash
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
DESKTOP_DIR="$(cd "$SCRIPT_DIR/.." && pwd)"
REPO_ROOT="$(cd "$DESKTOP_DIR/../.." && pwd)"

DO_BUILD=0
VERSION=""
ARCH="$(uname -m)"
OUT_DIR="$REPO_ROOT/dist"
BASE_URL="${MUSTER_OTA_BASE_URL:-}"
NOTES="${MUSTER_RELEASE_NOTES:-}"

usage() {
  cat <<'EOF'
Usage: build-dmg.sh [options]

Options:
  --build             Build web/dist and apps/desktop release binary before packaging
  --version <ver>     Release version (default: from apps/desktop/tauri.conf.json)
  --arch <arch>       Target architecture: arm64 or x86_64 (default: uname -m)
  --out-dir <dir>     Output directory for artifacts (default: <repo>/dist)
  --base-url <url>    OTA download base URL for latest.json
  --notes <text>      Release notes embedded in latest.json
  -h, --help          Show this help message
EOF
}

while [[ $# -gt 0 ]]; do
  case "$1" in
    --build)
      DO_BUILD=1
      shift
      ;;
    --version)
      VERSION="$2"
      shift 2
      ;;
    --arch)
      ARCH="$2"
      shift 2
      ;;
    --out-dir)
      OUT_DIR="$2"
      shift 2
      ;;
    --base-url)
      BASE_URL="$2"
      shift 2
      ;;
    --notes)
      NOTES="$2"
      shift 2
      ;;
    -h|--help)
      usage
      exit 0
      ;;
    *)
      echo "Unknown option: $1" >&2
      usage >&2
      exit 2
      ;;
  esac
done

case "$ARCH" in
  arm64|aarch64) ARCH="arm64" ;;
  x86_64|amd64) ARCH="x86_64" ;;
  *)
    echo "Unsupported macOS architecture: $ARCH" >&2
    exit 1
    ;;
esac

if [[ -z "$VERSION" ]]; then
  VERSION="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["version"])' "$DESKTOP_DIR/tauri.conf.json")"
fi
VERSION="${VERSION#v}"

IDENTIFIER="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["identifier"])' "$DESKTOP_DIR/tauri.conf.json")"
PRODUCT_NAME="$(python3 -c 'import json, sys; print(json.load(open(sys.argv[1]))["productName"])' "$DESKTOP_DIR/tauri.conf.json")"

if [[ -z "$BASE_URL" ]]; then
  REMOTE_URL="$(git -C "$REPO_ROOT" remote get-url origin 2>/dev/null || true)"
  if [[ "$REMOTE_URL" =~ github\.com[:/]([^/]+)/([^/.]+)(\.git)?$ ]]; then
    BASE_URL="https://github.com/${BASH_REMATCH[1]}/${BASH_REMATCH[2]}/releases/download/v${VERSION}"
  else
    BASE_URL="https://github.com/aura-lab-wm/muster/releases/download/v${VERSION}"
  fi
fi

if [[ -z "$NOTES" ]]; then
  NOTES="Muster v${VERSION} macOS (${ARCH}) release"
fi

if [[ "$DO_BUILD" -eq 1 ]]; then
  echo "==> Building web/dist..."
  if [[ "${CI:-}" == "true" || ! -d "$REPO_ROOT/web/node_modules" ]]; then
    (cd "$REPO_ROOT/web" && npm ci && npm run build)
  else
    (cd "$REPO_ROOT/web" && npm run build)
  fi

  echo "==> Building muster-app release binary ($ARCH)..."
  TARGET_TRIPLE="${CARGO_BUILD_TARGET:-}"
  if [[ -z "$TARGET_TRIPLE" ]]; then
    if [[ "$ARCH" == "arm64" ]]; then
      TARGET_TRIPLE="aarch64-apple-darwin"
    else
      TARGET_TRIPLE="x86_64-apple-darwin"
    fi
  fi
  CARGO_BUILD_TARGET="$TARGET_TRIPLE"
  cargo build --manifest-path "$DESKTOP_DIR/Cargo.toml" --release --target "$CARGO_BUILD_TARGET"
fi

BIN_PATH=""
if [[ -n "${CARGO_BUILD_TARGET:-}" ]]; then
  if [[ -x "$DESKTOP_DIR/target/${CARGO_BUILD_TARGET}/release/muster-app" ]]; then
    BIN_PATH="$DESKTOP_DIR/target/${CARGO_BUILD_TARGET}/release/muster-app"
  else
    echo "Cross-targeted release binary not found at $DESKTOP_DIR/target/${CARGO_BUILD_TARGET}/release/muster-app" >&2
    exit 1
  fi
elif [[ -x "$DESKTOP_DIR/target/release/muster-app" ]]; then
  BIN_PATH="$DESKTOP_DIR/target/release/muster-app"
else
  echo "Release binary not found at $DESKTOP_DIR/target/release/muster-app (pass --build to compile it)." >&2
  exit 1
fi

if command -v lipo >/dev/null 2>&1; then
  BIN_ARCHS="$(lipo -archs "$BIN_PATH" 2>/dev/null || true)"
  if [[ -n "$BIN_ARCHS" && "$BIN_ARCHS" != *"$ARCH"* ]]; then
    echo "Binary architecture mismatch: $BIN_PATH has '$BIN_ARCHS', expected '$ARCH'." >&2
    exit 1
  fi
fi

ICON_SRC="$DESKTOP_DIR/icons/icon.icns"
if [[ ! -f "$ICON_SRC" ]]; then
  echo "Icon file not found: $ICON_SRC" >&2
  exit 1
fi

WORK_DIR="$(mktemp -d "${TMPDIR:-/tmp}/muster-dmg.XXXXXX")"
MOUNT_POINT=""
DEV_NAME=""

cleanup() {
  set +e
  if [[ -n "$DEV_NAME" ]]; then
    hdiutil detach "$DEV_NAME" -quiet 2>/dev/null || hdiutil detach "$DEV_NAME" -force -quiet 2>/dev/null || true
  elif [[ -n "$MOUNT_POINT" && -d "$MOUNT_POINT" ]]; then
    hdiutil detach "$MOUNT_POINT" -quiet 2>/dev/null || hdiutil detach "$MOUNT_POINT" -force -quiet 2>/dev/null || true
  fi
  rm -rf "$WORK_DIR"
}
trap cleanup EXIT

STAGE_DIR="$WORK_DIR/stage"
APP_NAME="${PRODUCT_NAME}.app"
APP_DIR="$STAGE_DIR/$APP_NAME"
CONTENTS_DIR="$APP_DIR/Contents"

echo "==> Staging $APP_NAME ($VERSION, $ARCH)..."
mkdir -p "$CONTENTS_DIR/MacOS" "$CONTENTS_DIR/Resources"
cp "$BIN_PATH" "$CONTENTS_DIR/MacOS/muster-app"
chmod 755 "$CONTENTS_DIR/MacOS/muster-app"
cp "$ICON_SRC" "$CONTENTS_DIR/Resources/aura-lab-official.icns"
printf 'APPL????' > "$CONTENTS_DIR/PkgInfo"

python3 - "$DESKTOP_DIR/Info.plist" "$CONTENTS_DIR/Info.plist" "$PRODUCT_NAME" "$IDENTIFIER" "$VERSION" <<'PYEOF'
import plistlib
import sys
from pathlib import Path

src_plist, out_plist, product_name, identifier, version = sys.argv[1:6]
data = {}
src_path = Path(src_plist)
if src_path.is_file():
    with src_path.open("rb") as f:
        data = plistlib.load(f)

data.update({
    "CFBundleDevelopmentRegion": "en",
    "CFBundleDisplayName": product_name,
    "CFBundleExecutable": "muster-app",
    "CFBundleIconFile": "aura-lab-official.icns",
    "CFBundleIdentifier": identifier,
    "CFBundleInfoDictionaryVersion": "6.0",
    "CFBundleName": product_name,
    "CFBundlePackageType": "APPL",
    "CFBundleShortVersionString": version,
    "CFBundleVersion": version,
    "LSMinimumSystemVersion": "12.0",
    "NSHighResolutionCapable": True,
    "NSSupportsAutomaticGraphicsSwitching": True,
})

with Path(out_plist).open("wb") as f:
    plistlib.dump(data, f)
PYEOF

SIGN_ID="${APPLE_SIGNING_IDENTITY:--}"
echo "==> Codesigning $APP_NAME (identity: $SIGN_ID)..."
if [[ "$SIGN_ID" == "-" ]]; then
  codesign --force --deep --sign - "$APP_DIR"
else
  codesign --force --deep --options runtime --timestamp --sign "$SIGN_ID" "$APP_DIR"
fi
codesign --verify --deep --strict "$APP_DIR"

echo "==> Generating Retina DMG background..."
python3 "$SCRIPT_DIR/build-dmg-bg.py" --out-dir "$SCRIPT_DIR"

mkdir -p "$OUT_DIR"
TARBALL_NAME="${PRODUCT_NAME}-${VERSION}-${ARCH}.app.tar.gz"
DMG_NAME="${PRODUCT_NAME}-${VERSION}-${ARCH}.dmg"
TARBALL_PATH="$OUT_DIR/$TARBALL_NAME"
DMG_PATH="$OUT_DIR/$DMG_NAME"

echo "==> Creating OTA tarball $TARBALL_NAME..."
COPYFILE_DISABLE=1 tar -czf "$TARBALL_PATH" -C "$STAGE_DIR" "$APP_NAME"

echo "==> Preparing DMG staging directory..."
DMG_STAGE="$WORK_DIR/dmg-src"
mkdir -p "$DMG_STAGE/.background"
ditto "$APP_DIR" "$DMG_STAGE/$APP_NAME"
ln -s /Applications "$DMG_STAGE/Applications"
cp "$SCRIPT_DIR/dmg-bg.png" "$DMG_STAGE/.background/dmg-bg.png"
if [[ -f "$SCRIPT_DIR/dmg-bg@2x.png" ]]; then
  cp "$SCRIPT_DIR/dmg-bg@2x.png" "$DMG_STAGE/.background/dmg-bg@2x.png"
fi

STAGE_KB="$(du -sk "$DMG_STAGE" | awk '{print $1}')"
DMG_SIZE_MB="$(( (STAGE_KB / 1024) + 64 ))"
RW_DMG="$WORK_DIR/${PRODUCT_NAME}-rw.dmg"

echo "==> Creating RW DMG (${DMG_SIZE_MB} MB)..."
hdiutil create \
  -srcfolder "$DMG_STAGE" \
  -volname "$PRODUCT_NAME" \
  -fs HFS+ \
  -fsargs "-c c=64,a=16,e=16" \
  -format UDRW \
  -size "${DMG_SIZE_MB}m" \
  -ov \
  "$RW_DMG" >/dev/null

ATTACH_OUT="$(hdiutil attach -readwrite -noverify -noautoopen "$RW_DMG")"
DEV_NAME="$(printf '%s\n' "$ATTACH_OUT" | awk '/^\/dev\// {print $1; exit}')"
MOUNT_POINT="$(printf '%s\n' "$ATTACH_OUT" | awk -F'\t' '/\/Volumes\// {print $NF; exit}')"

if [[ -z "$DEV_NAME" || -z "$MOUNT_POINT" ]]; then
  echo "Failed to attach RW DMG cleanly:" >&2
  echo "$ATTACH_OUT" >&2
  exit 1
fi
VOL_NAME="$(basename "$MOUNT_POINT")"

echo "==> Setting custom DMG volume icon on $MOUNT_POINT..."
cp "$ICON_SRC" "$MOUNT_POINT/.VolumeIcon.icns"
if command -v SetFile >/dev/null 2>&1; then
  SetFile -a C "$MOUNT_POINT"
else
  python3 - "$MOUNT_POINT" <<'PYEOF'
import os
import struct
import sys

mount_point = sys.argv[1]
attr_name = "com.apple.FinderInfo"
try:
    raw = os.getxattr(mount_point, attr_name)
    buf = bytearray(raw.ljust(32, b"\x00")[:32])
except OSError:
    buf = bytearray(32)
flags = struct.unpack(">H", buf[8:10])[0] | 0x0400
buf[8:10] = struct.pack(">H", flags)
os.setxattr(mount_point, attr_name, bytes(buf))
PYEOF
fi

MANAGER_NAME="$(launchctl managername 2>/dev/null || true)"
if [[ "${CI:-}" != "true" && "${MUSTER_SKIP_FINDER:-0}" != "1" && "$MANAGER_NAME" == "Aqua" ]] && pgrep -xq Finder; then
  echo "==> Applying Finder window geometry and icon positions..."
  osascript <<EOF || echo "Warning: Finder AppleScript layout skipped (non-fatal)"
tell application "Finder"
  tell disk "$VOL_NAME"
    open
    set current view of container window to icon view
    set toolbar visible of container window to false
    set statusbar visible of container window to false
    set bounds of container window to {200, 140, 860, 588}
    set viewOptions to the icon view options of container window
    set arrangement of viewOptions to not arranged
    set icon size of viewOptions to 128
    set text size of viewOptions to 13
    set background picture of viewOptions to file ".background:dmg-bg.png"
    set position of item "$APP_NAME" of container window to {185, 210}
    set position of item "Applications" of container window to {475, 210}
    close
    open
    update without registering applications
    delay 2
    close
  end tell
end tell
EOF
else
  echo "==> Headless/CI environment detected — skipping Finder AppleScript layout"
fi

sync
sleep 1
for attempt in 1 2 3 4 5; do
  if hdiutil detach "$DEV_NAME" -quiet; then
    DEV_NAME=""
    MOUNT_POINT=""
    break
  fi
  sleep 1
done
if [[ -n "$DEV_NAME" ]]; then
  hdiutil detach "$DEV_NAME" -force -quiet || true
  DEV_NAME=""
  MOUNT_POINT=""
fi

echo "==> Converting to compressed read-only UDZO DMG: $DMG_PATH..."
hdiutil convert "$RW_DMG" -format UDZO -imagekey zlib-level=9 -ov -o "$DMG_PATH" >/dev/null

if [[ "$SIGN_ID" != "-" ]]; then
  echo "==> Codesigning DMG (identity: $SIGN_ID)..."
  codesign --force --sign "$SIGN_ID" --timestamp "$DMG_PATH"
fi

echo "==> Writing SHA256SUMS.txt..."
(
  cd "$OUT_DIR"
  shasum -a 256 "$DMG_NAME" "$TARBALL_NAME" > SHA256SUMS.txt
)

echo "==> Generating OTA manifest latest.json..."
python3 "$SCRIPT_DIR/generate-ota-manifest.py" \
  --version "$VERSION" \
  --arch "$ARCH" \
  --tarball "$TARBALL_PATH" \
  --dmg "$DMG_PATH" \
  --base-url "$BASE_URL" \
  --notes "$NOTES" \
  --out "$OUT_DIR/latest.json"

echo "==> macOS release artifacts ready in $OUT_DIR:"
ls -lh "$DMG_PATH" "$TARBALL_PATH" "$OUT_DIR/SHA256SUMS.txt" "$OUT_DIR/latest.json"
