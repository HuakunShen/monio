#!/usr/bin/env bash
# REAL capture end to end (macOS): fixture windows -> Swift ScreenCaptureKit helper -> Rust host
# -> TS client, PNG frames decoded and colour-checked. Needs Screen Recording granted to the
# process that runs this (never prompts). Only the repo's own fixture windows are approved.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-native-target}"
FIXTURE_APP="${FIXTURE_APP:-monio-fixture-window}"
SB=${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift/debug
(cd "$ROOT/swift" && swift build --scratch-path ${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift 2>&1 | tail -1)
(cd "$ROOT/native" && cargo build -q -p monio-native-host)
WORK="$(mktemp -d "${TMPDIR:?set TMPDIR to a short private dir on the data volume}/rce.XXXXXX")"
trap 'kill ${FX:-0} ${HP:-0} 2>/dev/null || true; rm -rf "$WORK"' EXIT
"$SB/monio-fixture-window" > "$WORK/fx.out" & FX=$!
sleep 3
"$CARGO_TARGET_DIR/debug/monio-host" --runtime-dir "$WORK/rt" --helper "$SB/monio-capture-helper" \
  --approve "$FIXTURE_APP" --grant screen.read 2> "$WORK/host.err" & HP=$!
for _ in $(seq 1 300); do grep -q ready "$WORK/host.err" 2>/dev/null && break; sleep 0.02; done
cd "$ROOT/bindings/ts" && FIXTURE_APP="$FIXTURE_APP" node test/real-capture.ts "$WORK/rt"

# Phase 2: large frames. Full-resolution helper plus a 1000x700 noisy fixture; frames must use the data channel.
kill $FX $HP 2>/dev/null || true; wait $FX $HP 2>/dev/null || true
"$SB/monio-fixture-window" --big > "$WORK/fx2.out" & FX=$!
sleep 3
"$CARGO_TARGET_DIR/debug/monio-host" --runtime-dir "$WORK/rt2" --helper "$SB/monio-capture-helper" --helper-full \
  --approve "$FIXTURE_APP" --grant screen.read 2> "$WORK/host2.err" & HP=$!
for _ in $(seq 1 300); do grep -q ready "$WORK/host2.err" 2>/dev/null && break; sleep 0.02; done
cd "$ROOT/bindings/ts" && FIXTURE_APP="$FIXTURE_APP" node test/real-capture-big.ts "$WORK/rt2"
