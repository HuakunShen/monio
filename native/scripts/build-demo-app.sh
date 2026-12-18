#!/usr/bin/env bash
# Build the Monio demo app bundle (permission guide with the drag-to-authorize panel).
# Output: ${OUT:-${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/MonioDemo.app}, ad-hoc signed unless SIGN_ID is set.
# The bundle id and signature are the TCC identity: a stable SIGN_ID keeps a grant across rebuilds.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="${OUT:-${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/MonioDemo.app}"
case "$OUT" in *.app) ;; *) echo "OUT must end in .app"; exit 2;; esac
SB=${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift
(cd "$ROOT/swift" && swift build --scratch-path "$SB" --product monio-demo-app 2>&1 | tail -1)
BIN="$SB/debug/monio-demo-app"
rm -rf "$OUT"; mkdir -p "$OUT/Contents/MacOS" "$OUT/Contents/Resources"
cp "$BIN" "$OUT/Contents/MacOS/monio-demo-app"
ICON="$(mktemp -d "${TMPDIR:?set TMPDIR}/icon.XXXXXX")"
"$BIN" --render-icon "$ICON/icon.png"
mkdir "$ICON/AppIcon.iconset"
for s in 16 32 64 128 256 512; do
  sips -z $s $s "$ICON/icon.png" --out "$ICON/AppIcon.iconset/icon_${s}x${s}.png" >/dev/null
  sips -z $((s*2)) $((s*2)) "$ICON/icon.png" --out "$ICON/AppIcon.iconset/icon_${s}x${s}@2x.png" >/dev/null
done
iconutil -c icns "$ICON/AppIcon.iconset" -o "$OUT/Contents/Resources/AppIcon.icns"
rm -rf "$ICON"
cat > "$OUT/Contents/Info.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>one.monio.demo</string>
<key>CFBundleName</key><string>Monio Demo</string>
<key>CFBundleDisplayName</key><string>Monio Demo</string>
<key>CFBundleExecutable</key><string>monio-demo-app</string>
<key>CFBundleIconFile</key><string>AppIcon</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>CFBundleShortVersionString</key><string>0.1.0</string>
<key>LSMinimumSystemVersion</key><string>13.0</string>
$(python3 "$ROOT/native/scripts/profile-usage-plist.py" cua)
</dict></plist>
PL
codesign --force --sign "${SIGN_ID:--}" "$OUT" 2>&1 | tail -1
echo "built $OUT"
