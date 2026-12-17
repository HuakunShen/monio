#!/usr/bin/env bash
# usage: [MONIO_BUILD_DIR=DIR] [CARGO_TARGET_DIR=DIR] s04-trim-check.sh
# S04 trimming evidence, two parts, both on real binaries:
#   1. Desktop groups (window, ui-tree, input-control, capture helper): calls scripts/group-markers-check.sh and records
#      its output. Not duplicated here.
#   2. Audio group: the --no-default-features host must not contain the audio read path (`data.readAudio` is compiled
#      only under the `audio` feature); the default-feature host must (positive control, so the check can fail).
# Exit 0 only when both parts pass.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"
CUT="$BUILD_ROOT/monio-profile-nodesktop"
FULL=${CARGO_TARGET_DIR:-$BUILD_ROOT/monio-native-target}
fail=0

echo "== part 1: group-markers-check.sh (desktop groups)"
set +e
MONIO_BUILD_DIR="$BUILD_ROOT" CARGO_TARGET_DIR="$FULL" "$ROOT/native/scripts/group-markers-check.sh"
rc=$?
set -e
echo "group-markers-check.sh exit=$rc"
[ "$rc" = 0 ] || fail=1

echo "== part 2: audio group"
# Build the default-feature debug host too (group-markers-check builds the cut host in $CUT, the full one in $FULL).
CARGO_TARGET_DIR="$FULL" cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --bin monio-host
count() { { nm -a "$1" 2>/dev/null; strings -a "$1"; } | grep -Ec "$2" || true; }
MARK='data\.readAudio'
CUT_BIN="$CUT/release/monio-host"
FULL_BIN="$FULL/debug/monio-host"
if [ ! -f "$CUT_BIN" ] || [ ! -f "$FULL_BIN" ]; then
  echo "MISSING $CUT_BIN or $FULL_BIN"
  fail=1
else
  n=$(count "$CUT_BIN" "$MARK")
  if [ "$n" = 0 ]; then echo "PASS  host --no-default-features: 0 audio read-path markers"; else echo "FAIL  host --no-default-features: $n audio markers ($MARK)"; fail=1; fi
  n=$(count "$FULL_BIN" "$MARK")
  if [ "$n" != 0 ]; then echo "PASS  host default features: $n audio markers (control)"; else echo "FAIL  host default features: control found nothing ($MARK)"; fail=1; fi
fi

if [ "$fail" = 0 ]; then echo "RESULT PASS"; else echo "RESULT FAIL"; fi
exit $fail
