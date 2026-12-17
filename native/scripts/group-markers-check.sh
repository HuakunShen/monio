#!/usr/bin/env bash
# usage: [MONIO_BUILD_DIR=DIR] [CARGO_TARGET_DIR=dev-target] group-markers-check.sh
# Desktop-control trimming check (design 19 §4.4 item 2): a host built WITHOUT the groups `window` and `ui-tree` and
# the capture helper must not contain their OS symbols or provider code; the group's own artifacts must (positive
# control, so the check can fail). Builds the cut host in its own target dir (never shares features with dev builds).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
# Same build root as profile-build.sh: MONIO_BUILD_DIR > CARGO_TARGET_ROOT > in-repo default. Swift products in <root>/monio-swift.
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"; SB="$BUILD_ROOT/monio-swift"
CUT="$BUILD_ROOT/monio-profile-nodesktop"
FULL=${CARGO_TARGET_DIR:-$BUILD_ROOT/monio-native-target}
CARGO_TARGET_DIR="$CUT" cargo build -q --release --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --no-default-features --bin monio-host
cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --bin monio-host
fail=0
count() { { nm -a "$1" 2>/dev/null; strings -a "$1"; } | grep -Ec "$2" || true; }
deny() { # file, regex, label
  [ -f "$1" ] || { echo "MISSING $1 (build it first)"; fail=1; return; }
  n=$(count "$1" "$2"); if [ "$n" = 0 ]; then echo "PASS  $3: 0 markers"; else echo "FAIL  $3: $n markers ($2)"; fail=1; fi
}
need() {
  [ -f "$1" ] || { echo "MISSING $1 (build it first)"; fail=1; return; }
  n=$(count "$1" "$2"); if [ "$n" != 0 ]; then echo "PASS  $3: $n markers (control)"; else echo "FAIL  $3: control found nothing ($2)"; fail=1; fi
}
OS='CGWindowListCopyWindowInfo|AXUIElementCopyAttributeValue|AXUIElementCreateApplication'
CODE='HelperWindows|SyntheticWindows|monio-window-helper|HelperUiTree|SyntheticUiTree|monio-ui-tree-helper|SnapshotStore'
deny "$CUT/release/monio-host" "$OS|$CODE" "host --no-default-features"
deny "$SB/debug/monio-capture-helper" "$OS" "monio-capture-helper"
need "$FULL/debug/monio-host" "HelperWindows" "host default features (window)"
need "$SB/debug/monio-window-helper" "CGWindowListCopyWindowInfo" "monio-window-helper"
if [ -f "$SB/debug/monio-ui-tree-helper" ]; then need "$SB/debug/monio-ui-tree-helper" "AXUIElementCopyAttributeValue" "monio-ui-tree-helper"; fi
exit $fail
