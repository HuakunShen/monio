#!/usr/bin/env bash
# M02 (partial): who does macOS attribute Screen Recording / Accessibility to?
# Runs the READ-ONLY probe (never requests, never prompts) in three launch modes and prints
# each process's own view. Does not touch TCC state. Signing here is ad-hoc (no team identity).
#   A  bare binary started from this shell (inherits the responsible process)
#   C  the same binary inside a minimal ad-hoc signed .app, launched through LaunchServices
#   D  (opt-in, M02_SIGN_ID="<identity>") same .app signed with a real identity
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
OUT="${M02_OUT:-/Volumes/Portable2TB/build/m02}"
case "$OUT" in */m02|*/m02/*) ;; *) echo "refusing to rm -rf $OUT (path must end in m02)"; exit 2;; esac
rm -rf "$OUT"; mkdir -p "$OUT"
# `open --stdout` fails (-10810) for paths on the external volume; use a small file on the data volume.
RES="${M02_RES:-${TMPDIR:-/tmp}/m02-result}"; mkdir -p "$RES"
(cd "$ROOT/swift" && swift build --scratch-path /Volumes/Portable2TB/build/monio-swift 2>&1 | tail -1)
BIN=/Volumes/Portable2TB/build/monio-swift/debug/monio-consent-probe
APP="$OUT/MonioProbe.app"; mkdir -p "$APP/Contents/MacOS"
cp "$BIN" "$APP/Contents/MacOS/monio-consent-probe"
cat > "$APP/Contents/Info.plist" <<PL
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
<key>CFBundleIdentifier</key><string>one.monio.m02probe</string>
<key>CFBundleName</key><string>MonioProbe</string>
<key>CFBundleExecutable</key><string>monio-consent-probe</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>
PL
codesign --force --sign - "$APP" 2>&1 | tail -1
echo "== A: bare binary from this shell"
perl -e 'alarm 20; exec @ARGV' "$BIN" 2>&1 | grep -E '"(capability|state|owner)"|pid=' | paste -sd' ' - | sed 's/  */ /g'
run_app() { # $1 label, $2 signing identity ("-" = ad-hoc)
  codesign --force --sign "$2" "$APP" 2>&1 | tail -1
  codesign -dv "$APP" 2>&1 | grep -E "Identifier|Authority|TeamIdentifier|Signature" | paste -sd' ' -
  : > "$RES/c.out"; : > "$RES/c.err"   # open --stdout needs existing files
  open -n -W --stdout "$RES/c.out" --stderr "$RES/c.err" "$APP"
  echo "== $1"
  grep -E '"(capability|state|owner)"|pid=|bundle=' "$RES/c.out" | paste -sd' ' - | sed 's/  */ /g'
}
run_app "C: ad-hoc signed .app via LaunchServices (one.monio.m02probe)" -
# Mode D is opt-in: signing with a keychain identity can raise a keychain prompt.
if [ -n "${M02_SIGN_ID:-}" ]; then run_app "D: same .app signed with '$M02_SIGN_ID'" "$M02_SIGN_ID"; fi
