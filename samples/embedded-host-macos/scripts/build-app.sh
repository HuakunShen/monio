#!/usr/bin/env bash
# Build and sign EmbeddedHostDemo.app (design 19 §3.1). Every output goes under BUILD_ROOT, which must be
# on the external volume: nothing is written inside the repository or on the system disk.
#   BUILD_ROOT   default /Volumes/Portable2TB/build/monio-s02
#   SIGN_IDENTITY default "Apple Development: Huakun Shen (97ARG4YFHU)" (ad-hoc signing is not used for recorded runs)
set -euo pipefail

SAMPLE="$(cd "$(dirname "$0")/.." && pwd)"
REPO="$(cd "$SAMPLE/../.." && pwd)"
BUILD_ROOT="${BUILD_ROOT:-/Volumes/Portable2TB/build/monio-s02}"
IDENTITY="${SIGN_IDENTITY:-Apple Development: Huakun Shen (97ARG4YFHU)}"
case "$BUILD_ROOT" in
  /Volumes/Portable2TB/*) ;;
  *) echo "BUILD_ROOT must be under /Volumes/Portable2TB (disk policy)" >&2; exit 1 ;;
esac
APP="$BUILD_ROOT/EmbeddedHostDemo.app"
mkdir -p "$BUILD_ROOT"

# 1. Rust host and CLI (release).
(cd "$REPO/native" && CARGO_TARGET_DIR="$BUILD_ROOT/cargo" cargo build --release \
  -p monio-native-host -p monio-native-client --bin monio-host --bin monio)
HOST_BIN="$BUILD_ROOT/cargo/release/monio-host"
CLI_BIN="$BUILD_ROOT/cargo/release/monio"

# 2. Swift capture helper from the repository's swift package, and the sample executable.
swift build -c release --package-path "$REPO/swift" --scratch-path "$BUILD_ROOT/swift" --product monio-capture-helper
HELPER_BIN="$(swift build -c release --package-path "$REPO/swift" --scratch-path "$BUILD_ROOT/swift" --show-bin-path)/monio-capture-helper"
swift build -c release --package-path "$SAMPLE" --scratch-path "$BUILD_ROOT/sample" --product EmbeddedHostDemo
DEMO_BIN="$(swift build -c release --package-path "$SAMPLE" --scratch-path "$BUILD_ROOT/sample" --show-bin-path)/EmbeddedHostDemo"

# 3. Assemble the bundle. Bare executables under Helpers (not nested .app bundles: a nested bundle
#    opened through LaunchServices would become its own TCC subject).
rm -rf "$APP"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers"
cp "$DEMO_BIN" "$APP/Contents/MacOS/EmbeddedHostDemo"
cp "$HOST_BIN" "$APP/Contents/Helpers/monio-host"
cp "$CLI_BIN" "$APP/Contents/Helpers/monio"
cp "$HELPER_BIN" "$APP/Contents/Helpers/monio-capture-helper"
chmod 755 "$APP/Contents/MacOS/EmbeddedHostDemo" "$APP/Contents/Helpers/"*

cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>EmbeddedHostDemo</string>
  <key>CFBundleIdentifier</key><string>one.monio.embedded-host-demo</string>
  <key>CFBundleName</key><string>EmbeddedHostDemo</string>
  <key>CFBundleDisplayName</key><string>EmbeddedHostDemo</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.0.1</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>13.0</string>
  <key>LSUIElement</key><true/>
  <key>NSScreenCaptureUsageDescription</key><string>EmbeddedHostDemo shows which Screen Recording permission its embedded monio host has. It captures nothing unless you ask.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist"

# 4. Sign nested code first, then the app. Hardened runtime, no ad-hoc signing.
for nested in "$APP/Contents/Helpers/monio-host" "$APP/Contents/Helpers/monio" "$APP/Contents/Helpers/monio-capture-helper"; do
  codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$nested"
done
codesign --force --options runtime --timestamp=none --sign "$IDENTITY" "$APP"
codesign --verify --strict --verbose=2 "$APP"

echo "BUILT $APP"
echo "host=$HOST_BIN helper=$HELPER_BIN cli=$CLI_BIN demo=$DEMO_BIN"
