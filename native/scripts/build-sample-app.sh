#!/usr/bin/env bash
# Build the Monio Sample App bundle (pick sources, preview, publish to OBS).
# Output: ${OUT:-/Volumes/Portable2TB/build/MonioSample.app}, ad-hoc signed unless SIGN_ID is set.
# Camera/microphone/screen usage strings are required: touching those devices without them kills the process.
# A stable SIGN_ID keeps TCC grants across rebuilds; ad-hoc changes the cdhash every build.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="${OUT:-/Volumes/Portable2TB/build/MonioSample.app}"
case "$OUT" in *.app) ;; *) echo "OUT must end in .app"; exit 2;; esac
SB=/Volumes/Portable2TB/build/monio-swift
(cd "$ROOT/swift" && swift build --scratch-path "$SB" --product monio-sample-app 2>&1 | tail -1)
rm -rf "$OUT"; mkdir -p "$OUT/Contents/MacOS"
cp "$SB/debug/monio-sample-app" "$OUT/Contents/MacOS/monio-sample-app"
cat > "$OUT/Contents/Info.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>one.monio.sample</string>
<key>CFBundleName</key><string>Monio Sample</string>
<key>CFBundleExecutable</key><string>monio-sample-app</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>14.0</string>
<key>NSHighResolutionCapable</key><true/>
<key>NSScreenCaptureUsageDescription</key><string>Monio Sample shows the windows you choose and can capture system audio.</string>
<key>NSCameraUsageDescription</key><string>Monio Sample shows the camera you choose and can hand it to OBS.</string>
<key>NSMicrophoneUsageDescription</key><string>Monio Sample meters the microphone you choose and can hand it to OBS.</string>
</dict></plist>
PL
# Prefer a stable identity (TCC keys grants on the designated requirement, not the cdhash): $SIGN_ID, else the first
# "Apple Development" identity in the keychain, else ad-hoc.
if [ -z "${SIGN_ID:-}" ]; then SIGN_ID=$(security find-identity -v -p codesigning 2>/dev/null | sed -n 's/.*"\(Apple Development:[^"]*\)".*/\1/p' | head -1); fi
codesign --force --sign "${SIGN_ID:--}" "$OUT" 2>&1 | tail -1
echo "built $OUT"
