#!/usr/bin/env bash
# Proves the Screenshot template works from an EMPTY directory.
# Copies templates/screenshot to a brand-new dir outside the repo, points its path dependency at this checkout,
# builds the Rust host and the app there, runs the unit tests there, then runs the whole flow without a mouse.
# Never requests a permission, never clicks a dialog, never touches TCC. Stops only the processes it started.
#   OUT_ROOT       default /Volumes/Portable2TB/build/monio-s07-empty
#   CARGO_TARGET   default /Volumes/Portable2TB/build/monio-s07-cargo
#   RUNTIME_ROOT   default /Volumes/Portable2TB/tmp/s07-rt  (short path: unix socket limit is 104 bytes)
set -uo pipefail

HERE="$(cd "$(dirname "$0")/.." && pwd)"          # templates/screenshot
REPO="$(cd "$HERE/../.." && pwd)"                 # the monio checkout (worktree)
OUT_ROOT="${OUT_ROOT:-/Volumes/Portable2TB/build/monio-s07-empty}"
CARGO_TARGET="${CARGO_TARGET:-/Volumes/Portable2TB/build/monio-s07-cargo}"
RUNTIME_ROOT="${RUNTIME_ROOT:-/Volumes/Portable2TB/tmp/s07-rt}"
export MONIO_OCR_TMP="${MONIO_OCR_TMP:-/Users/hk/.xross-tmp}"  # OCR fixtures (disk policy: not the system temp dir)
for p in "$OUT_ROOT" "$CARGO_TARGET" "$RUNTIME_ROOT"; do
  case "$p" in /Volumes/Portable2TB/*) ;; *) echo "FAIL: $p must be under /Volumes/Portable2TB (disk policy)"; exit 1 ;; esac
done

STAMP="$(date +%Y%m%d-%H%M%S)"
DIR="$OUT_ROOT/$STAMP"
mkdir -p "$OUT_ROOT" && mkdir "$DIR" || { echo "FAIL: $DIR already exists or cannot be created"; exit 1; }   # brand-new, empty
mkdir -p "$RUNTIME_ROOT"
LOG="$DIR/run.log"
exec > >(tee -a "$LOG") 2>&1
echo "empty dir : $DIR"
echo "monio     : $REPO ($(git -C "$REPO" rev-parse --short HEAD))"

RESULTS=()
check() { # check <name> <command...>
  local name="$1"; shift
  if "$@"; then RESULTS+=("PASS  $name"); return 0; else RESULTS+=("FAIL  $name"); return 1; fi
}
finish() {
  echo; echo "================ SUMMARY ================"
  local failed=0
  for r in "${RESULTS[@]}"; do echo "$r"; case "$r" in FAIL*) failed=1 ;; esac; done
  echo "output kept: $DIR"
  if [ "$failed" = 0 ]; then echo "RESULT: PASS"; rm -rf "$DIR/scratch" "$RUNTIME_ROOT"/rt-* 2>/dev/null; exit 0; fi
  echo "RESULT: FAIL (scratch kept for review)"; exit 1
}

# 1. Copy into the empty dir and rewrite the relative path dependency to an absolute one.
COPY="$DIR/screenshot"
mkdir "$COPY" && (cd "$HERE" && tar --exclude .build --exclude .swiftpm --exclude EVIDENCE.md -cf - .) | (cd "$COPY" && tar -xf -)
sed -i '' "s#path: \"../../swift\"#path: \"$REPO/swift\"#" "$COPY/Package.swift"
check "copy + rewrite path dependency" grep -q "path: \"$REPO/swift\"" "$COPY/Package.swift" || finish
echo "--- Package.swift dependency line:"; grep -n "\.package(path" "$COPY/Package.swift"

# 2. Rust host (private copy of the target dir, outside the repo).
echo "--- cargo build monio-host"
( cd "$REPO/native" && CARGO_TARGET_DIR="$CARGO_TARGET" cargo build --release -p monio-native-host --bin monio-host ) || { RESULTS+=("FAIL  cargo build monio-host"); finish; }
HOST_BIN="$CARGO_TARGET/release/monio-host"
check "monio-host built" test -x "$HOST_BIN" || finish

# 3. Swift app, scratch inside the empty dir.
echo "--- swift build"
swift build --package-path "$COPY" --scratch-path "$DIR/scratch" || { RESULTS+=("FAIL  swift build"); finish; }
RESULTS+=("PASS  swift build (scratch inside the empty dir)")
BIN="$(swift build --package-path "$COPY" --scratch-path "$DIR/scratch" --show-bin-path)/ScreenshotTemplate"

# 4. Unit tests inside the copy, with the real host available for the host-gone test.
echo "--- swift test"
TLOG="$DIR/swift-test.log"
MONIO_HOST_BIN="$HOST_BIN" MONIO_RUNTIME_ROOT="$RUNTIME_ROOT" swift test --package-path "$COPY" --scratch-path "$DIR/scratch" >"$TLOG" 2>&1
TEST_RC=$?
grep -E "Executed [0-9]+ tests" "$TLOG" | tail -1
SKIPPED="$(grep -c "skipped (" "$TLOG" || true)"
check "swift test in the empty dir (rc=$TEST_RC, skipped=$SKIPPED)" test "$TEST_RC" = 0 -a "$SKIPPED" = 0 || { tail -30 "$TLOG"; finish; }

# 5. Assemble the app: Contents/MacOS + Contents/Helpers/monio-host + Info.plist (ad-hoc signed; no identity).
APP="$DIR/ScreenshotTemplate.app"
mkdir -p "$APP/Contents/MacOS" "$APP/Contents/Helpers"
cp "$BIN" "$APP/Contents/MacOS/ScreenshotTemplate"
cp "$HOST_BIN" "$APP/Contents/Helpers/monio-host"
chmod 755 "$APP/Contents/MacOS/ScreenshotTemplate" "$APP/Contents/Helpers/monio-host"
cat > "$APP/Contents/Info.plist" <<'PLIST'
<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0">
<dict>
  <key>CFBundleExecutable</key><string>ScreenshotTemplate</string>
  <key>CFBundleIdentifier</key><string>one.monio.template.screenshot</string>
  <key>CFBundleName</key><string>ScreenshotTemplate</string>
  <key>CFBundlePackageType</key><string>APPL</string>
  <key>CFBundleShortVersionString</key><string>0.0.1</string>
  <key>CFBundleVersion</key><string>1</string>
  <key>LSMinimumSystemVersion</key><string>14.0</string>
  <key>NSHighResolutionCapable</key><true/>
  <key>NSScreenCaptureUsageDescription</key><string>ScreenshotTemplate captures the region you select.</string>
</dict>
</plist>
PLIST
plutil -lint "$APP/Contents/Info.plist" || { RESULTS+=("FAIL  Info.plist"); finish; }
codesign --force --sign - "$APP/Contents/Helpers/monio-host" && codesign --force --sign - "$APP" && codesign --verify --strict "$APP" \
  && RESULTS+=("PASS  app assembled with Helpers/monio-host (ad-hoc signed)") || { RESULTS+=("FAIL  assemble/sign"); finish; }

# 6. The scripted run. Independent expectation first: main display scale from AppKit, not from the app.
SCALE="$(swift -e 'import AppKit; print(Int(NSScreen.screens[0].backingScaleFactor))' 2>/dev/null)"
SCALE="${SCALE:-2}"
EXP_W=$((300 * SCALE)); EXP_H=$((200 * SCALE))
echo "--- run: --synthetic --auto-select 100,100,300,200 (primary display scale ${SCALE}x, expect ${EXP_W}x${EXP_H})"
RUNOUT="$DIR/run.stdout"; RUNERR="$DIR/run.stderr"
MONIO_RUNTIME_ROOT="$RUNTIME_ROOT" "$APP/Contents/MacOS/ScreenshotTemplate" \
  --synthetic --auto-select 100,100,300,200 --out "$DIR/shot.png" --digest-out "$DIR/digest.json" --ocr-out "$DIR/ocr.json" --quit-after-pick \
  >"$RUNOUT" 2>"$RUNERR"
RC=$?
echo "stdout: $(cat "$RUNOUT")"; [ -s "$RUNERR" ] && { echo "stderr:"; cat "$RUNERR"; }
check "app exit code 0 (got $RC)" test "$RC" = 0
check "shot.png exists" test -s "$DIR/shot.png"
GOT_W="$(sips -g pixelWidth "$DIR/shot.png" 2>/dev/null | awk '/pixelWidth/{print $2}')"
GOT_H="$(sips -g pixelHeight "$DIR/shot.png" 2>/dev/null | awk '/pixelHeight/{print $2}')"
check "shot.png is ${EXP_W}x${EXP_H} (sips says ${GOT_W}x${GOT_H})" test "$GOT_W" = "$EXP_W" -a "$GOT_H" = "$EXP_H"
check "digest.json has all fields" python3 -I - "$DIR/digest.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
need = ["width", "height", "sha256", "meanR", "meanG", "meanB", "luminanceGrid"]
assert all(k in d for k in need), [k for k in need if k not in d]
assert len(d["sha256"]) == 64 and len(d["luminanceGrid"]) == 16 and all(len(r) == 16 for r in d["luminanceGrid"])
PY
HEADLESS="$(
  "$APP/Contents/MacOS/ScreenshotTemplate" --headless-digest "$DIR/shot.png" 2>"$DIR/headless.stderr"
)"
echo "$HEADLESS" > "$DIR/headless-digest.json"
check "headless digest of shot.png equals digest.json" python3 -I - "$DIR/digest.json" "$DIR/headless-digest.json" <<'PY'
import json, sys
a, b = (json.load(open(p)) for p in sys.argv[1:3])
assert a == b, "digests differ"
PY
check "ocr.json (in-app OCR of the shot) parses and has the fields" python3 -I - "$DIR/ocr.json" <<'PY'
import json, sys
d = json.load(open(sys.argv[1]))
need = ["lines", "fullText", "languageHint", "durationMs"]
assert all(k in d for k in need), [k for k in need if k not in d]
assert isinstance(d["lines"], list)
for l in d["lines"]:
  assert set(["text", "confidence", "box"]) <= set(l), l
  assert set(["x", "y", "width", "height"]) <= set(l["box"]), l["box"]
PY
OCR_HEADLESS_RC=0
# perl alarm: SIGALRM after 60 s terminates the app (exec keeps the pid), so a hang fails instead of blocking.
perl -e 'alarm shift; exec @ARGV or die "exec: $!"' 60 "$APP/Contents/MacOS/ScreenshotTemplate" --headless-ocr "$DIR/shot.png" --ocr-out "$DIR/ocr-headless.json" 2>"$DIR/ocr-headless.stderr" || OCR_HEADLESS_RC=$?
check "headless OCR of shot.png exits 0 (got $OCR_HEADLESS_RC)" test "$OCR_HEADLESS_RC" = 0
check "headless OCR has the same lines as the in-app OCR" python3 -I - "$DIR/ocr.json" "$DIR/ocr-headless.json" <<'PY'
import json, sys
a, b = (json.load(open(p)) for p in sys.argv[1:3])
assert a["lines"] == b["lines"], "OCR lines differ between the app and the headless path"
assert a["fullText"] == b["fullText"]
PY
HOST_PID="$(python3 -I -c 'import json,sys; print(json.loads(open(sys.argv[1]).read())["hostPid"])' "$RUNOUT" 2>/dev/null || echo 0)"
echo "host pid reported by the app: $HOST_PID"
check "host child pid $HOST_PID was a real pid (>1)" test "$HOST_PID" -gt 1
if ps -p "$HOST_PID" >/dev/null 2>&1; then RESULTS+=("FAIL  host child $HOST_PID still running after the app exited"); else RESULTS+=("PASS  host child $HOST_PID is gone after the app exited"); fi
if ps -axo command | grep -v grep | grep -q "monio-host.*$RUNTIME_ROOT"; then RESULTS+=("FAIL  a monio-host for $RUNTIME_ROOT is still running"); else RESULTS+=("PASS  no monio-host process left for this runtime root"); fi
finish
