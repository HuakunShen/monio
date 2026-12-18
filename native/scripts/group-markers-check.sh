#!/usr/bin/env bash
# usage: [MONIO_BUILD_DIR=DIR] [CARGO_TARGET_DIR=dev-target] group-markers-check.sh
# (R4: also checks that only monio-record-helper carries the recorder markers.)
# (G7: also checks group `display`: a host without the cargo feature and every other helper must not contain the display
# provider or the display helper's ScreenCaptureKit screenshot symbols; a `--features display` host and monio-display-helper must.)
# Desktop-control trimming check (design 19 §4.4 item 2): a host built WITHOUT the groups `window`, `ui-tree` and
# `input-control` and the capture helper must not contain their OS symbols or provider code; the read-only helpers
# (window, ui-tree) must not contain the input ACTION symbols; each group's own artifacts must (positive control, so
# the check can fail). Builds the cut host in its own target dir (never shares features with dev builds).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
# Same build root as profile-build.sh: MONIO_BUILD_DIR > CARGO_TARGET_ROOT > in-repo default. Swift products in <root>/monio-swift.
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"; SB="$BUILD_ROOT/monio-swift"
CUT="$BUILD_ROOT/monio-profile-nodesktop"
FULL=${CARGO_TARGET_DIR:-$BUILD_ROOT/monio-native-target}
CARGO_TARGET_DIR="$CUT" cargo build -q --release --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --no-default-features --bin monio-host
CARGO_TARGET_DIR="$FULL" cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --bin monio-host
# Positive control for group `display` (off by default): its own target dir, never shared with the default build.
DISP="$BUILD_ROOT/monio-profile-display"
CARGO_TARGET_DIR="$DISP" cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --features display --bin monio-host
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
ACT='CGEventPostToPid|AXUIElementPerformAction|AXUIElementSetAttributeValue'
OS="CGWindowListCopyWindowInfo|AXUIElementCopyAttributeValue|AXUIElementCreateApplication|$ACT"
CODE='HelperWindows|SyntheticWindows|HelperWindowManage|SyntheticWindowManage|HelperUiTree|SyntheticUiTree|SnapshotStore|HelperInput|SyntheticInput'
# Group `record` (R4): the recorder and its helper carry these; no other product may (the cua profile must not contain them).
REC='MonioRecorder|MonioRecordHelper|AVAssetWriter'
CODE="$CODE|HelperRecorder|SyntheticRecorder"
# Group `display` (G7): provider code and the helper's screenshot API (SCScreenshotManager is used by no other helper).
# Static helper binary-name strings in `permissions_guide.rs` stay in the host table by design (G12).
DISPCODE='HelperDisplay|SyntheticDisplays'
SHOT='SCScreenshotManager'
CODE="$CODE|$DISPCODE"
deny "$CUT/release/monio-host" "$OS|$CODE" "host --no-default-features"
deny "$SB/debug/monio-capture-helper" "$OS" "monio-capture-helper"
deny "$FULL/debug/monio-host" "$DISPCODE" "host default features (no display)"
deny "$SB/debug/monio-window-helper" "$ACT" "monio-window-helper (no input actions)"
for h in monio-capture-helper monio-window-helper monio-window-manage-helper monio-ui-tree-helper monio-input-helper; do
  [ -f "$SB/debug/$h" ] && deny "$SB/debug/$h" "$REC" "$h (no recorder symbols)"
done
for h in monio-capture-helper monio-window-helper monio-window-manage-helper monio-ui-tree-helper monio-input-helper monio-record-helper; do
  [ -f "$SB/debug/$h" ] && deny "$SB/debug/$h" "$SHOT|DisplayHelperCore" "$h (no display screenshot code)"
done
need "$DISP/debug/monio-host" "HelperDisplay" "host --features display (control)"
need "$DISP/debug/monio-host" "SyntheticDisplays" "host --features display (synthetic provider)"
if [ -f "$SB/debug/monio-display-helper" ]; then
  need "$SB/debug/monio-display-helper" "SCScreenshotManager" "monio-display-helper (screenshot API)"
  need "$SB/debug/monio-display-helper" "CGPreflightScreenCaptureAccess" "monio-display-helper (preflight)"
  deny "$SB/debug/monio-display-helper" "$ACT|CGWindowListCopyWindowInfo|AXUIElementCopyAttributeValue|AVAssetWriter|CGRequestScreenCaptureAccess" "monio-display-helper (no input, window list, recorder or permission request)"
fi
if [ -f "$SB/debug/monio-record-helper" ]; then
  need "$SB/debug/monio-record-helper" "AVAssetWriter" "monio-record-helper (AVAssetWriter)"
  need "$SB/debug/monio-record-helper" "MonioRecordHelper|MonioRecorder" "monio-record-helper (module)"
  deny "$SB/debug/monio-record-helper" "$ACT|CGWindowListCopyWindowInfo|AXUIElementCopyAttributeValue" "monio-record-helper (no input actions or window list)"
fi
# G14 groups input-hook / input-inject (cargo features, off by default): neither the cut host nor the DEFAULT host may
# contain the hook/inject host code, the SIMULATED providers or the monio library's OS hook symbols; a host built with
# both features must (positive control, its own target dir so features never unify with the builds above).
HOOK='InputHookHost|SyntheticInputHook|SyntheticInputInject|MacInputHook|MacInputInject|CGEventTapCreate|CGPreflightListenEventAccess|IsSecureEventInputEnabled'
IH="$BUILD_ROOT/monio-profile-inputhook"
CARGO_TARGET_DIR="$IH" cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --features input-hook,input-inject --bin monio-host
deny "$CUT/release/monio-host" "$HOOK" "host --no-default-features (no input-hook/inject)"
deny "$FULL/debug/monio-host" "$HOOK" "host default features (no input-hook/inject)"
need "$IH/debug/monio-host" "InputHookHost" "host --features input-hook,input-inject (host code)"
need "$IH/debug/monio-host" "CGEventTapCreate" "host --features input-hook,input-inject (monio CGEventTap)"
need "$IH/debug/monio-host" "IsSecureEventInputEnabled" "host --features input-hook,input-inject (secure-input probe)"
# G6/G8/G16/G17/OBS groups (all off by default): neither --no-default-features nor default host may contain them;
# a host built with all 5 features must contain each group's markers (positive control).
NEWGROUPS='HelperMenu|SyntheticMenu|CursorHost|HelperCursor|SyntheticCursor|EncodeHost|HelperEncoder|SyntheticEncoder|ScrollCaptureHost|HelperScrollCapture|SyntheticScrollCapture|ObsHost|ObsBridge'
NG="$BUILD_ROOT/monio-profile-newgroups"
CARGO_TARGET_DIR="$NG" cargo build -q --manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --features menu,cursor,encode,scroll-capture,obs --bin monio-host
deny "$CUT/release/monio-host" "$NEWGROUPS" "host --no-default-features (no menu/cursor/encode/scroll-capture/obs)"
deny "$FULL/debug/monio-host" "$NEWGROUPS" "host default features (no menu/cursor/encode/scroll-capture/obs)"
for mk in HelperMenu CursorHost HelperCursor EncodeHost ScrollCaptureHost HelperScrollCapture ObsHost ObsBridge; do
  need "$NG/debug/monio-host" "$mk" "host --features menu,cursor,encode,scroll-capture,obs ($mk)"
done
if [ -f "$SB/debug/monio-cursor-helper" ]; then
  need "$SB/debug/monio-cursor-helper" "MonioAgentCursor" "monio-cursor-helper (agent cursor)"
  deny "$SB/debug/monio-cursor-helper" "$ACT|CGWindowListCopyWindowInfo|AXUIElementCopyAttributeValue|AVAssetWriter" "monio-cursor-helper (overlay only)"
fi
if [ -f "$SB/debug/monio-scroll-helper" ]; then
  need "$SB/debug/monio-scroll-helper" "MonioScrollHelper" "monio-scroll-helper (scroll module)"
  need "$SB/debug/monio-scroll-helper" "SCScreenshotManager" "monio-scroll-helper (screenshot API)"
  deny "$SB/debug/monio-scroll-helper" "AVAssetWriter|CGRequestScreenCaptureAccess" "monio-scroll-helper (no recorder or permission prompt)"
fi
need "$FULL/debug/monio-host" "HelperWindows" "host default features (window)"
need "$FULL/debug/monio-host" "HelperWindowManage" "host default features (window manage)"
need "$FULL/debug/monio-host" "HelperInput" "host default features (input-control)"
need "$SB/debug/monio-window-helper" "CGWindowListCopyWindowInfo" "monio-window-helper"
if [ -f "$SB/debug/monio-window-manage-helper" ]; then
  need "$SB/debug/monio-window-manage-helper" "AXUIElementSetAttributeValue" "monio-window-manage-helper (AX set attribute)"
  need "$SB/debug/monio-window-manage-helper" "AXIsProcessTrusted" "monio-window-manage-helper (AX preflight)"
  deny "$SB/debug/monio-window-manage-helper" "AVAssetWriter|SCScreenshotManager|CGRequestScreenCaptureAccess|CGWindowListCopyWindowInfo" "monio-window-manage-helper (no recorder, display, permission prompt, or CGWindowList)"
fi
if [ -f "$SB/debug/monio-ui-tree-helper" ]; then
  need "$SB/debug/monio-ui-tree-helper" "AXUIElementCopyAttributeValue" "monio-ui-tree-helper"
  deny "$SB/debug/monio-ui-tree-helper" "$ACT" "monio-ui-tree-helper (no input actions)"
fi
if [ -f "$SB/debug/monio-input-helper" ]; then
  need "$SB/debug/monio-input-helper" "CGEventPostToPid" "monio-input-helper (events)"
  need "$SB/debug/monio-input-helper" "AXUIElementPerformAction" "monio-input-helper (AX actions)"
fi
exit $fail
