#!/usr/bin/env bash
# Builds and runs the P2 X11 tests (tests/x11_capture.rs, tests/x11_host_e2e.rs) inside the outer
# bubblewrap of lsd-dynamic.sh, against a private Xvfb :600. They never touch the owner's desktop.
# Usage: scripts/x11-dynamic.sh [x11_capture|x11_host_e2e ...]   (default: both)
# Env: CARGO_TARGET_DIR (must be under /media/hk/Data2), LSD_BASE (see lsd-dynamic.sh).
set -euo pipefail
HERE="$(cd "$(dirname "$0")" && pwd)"
cd "$HERE/../.."
export CARGO_HOME="${CARGO_HOME:-/media/hk/Data2/cargo-home}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:?set CARGO_TARGET_DIR under /media/hk/Data2/cargo-targets}"
case "$CARGO_TARGET_DIR" in /media/hk/Data2/*) ;; *) echo "CARGO_TARGET_DIR must be under /media/hk/Data2" >&2; exit 1 ;; esac
TESTS=("$@"); [ ${#TESTS[@]} -gt 0 ] || TESTS=(x11_capture x11_host_e2e x11_display_e2e x11_annotation_e2e)
cargo build -p monio-native-host --features display,annotation --bin monio-host
export MONIO_HOST_BIN="$CARGO_TARGET_DIR/debug/monio-host"
rc=0
for t in "${TESTS[@]}"; do
  cargo test -p monio-native-linux --all-features --test "$t" --no-run
  BIN="$(ls -t "$CARGO_TARGET_DIR"/debug/deps/"$t"-* | grep -v '\.d$' | head -1)"
  echo "=== $t ($BIN)"
  "$HERE/lsd-dynamic.sh" "$BIN" || rc=$?
done
exit $rc
