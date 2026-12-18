#!/usr/bin/env bash
# Runs the LS-D dynamic tests (tests/lsd_dynamic.rs) inside an outer bubblewrap, against a private
# Xvfb on :600. It never runs on the owner's desktop: the sandbox has its own network and pid
# namespaces, a tmpfs /tmp and /run, no /home, a minimal /dev, and only one writable directory, a
# private session dir on Data2 with the harness-style markers. Before Xvfb starts, the script checks
# that the owner's X socket and runtime sockets are not visible. A failed check exits non-zero.
#
# Usage: scripts/lsd-dynamic.sh [TEST_BINARY]
# LSD_TEST_ARGS overrides the test arguments (default: --ignored --test-threads=1 --nocapture).
#   Without an argument it builds tests/lsd_dynamic (compile only, on Data2) and uses that binary.
# The LS-B harness is not run, and nothing here touches the bus, PipeWire, input devices or /dev nodes.
set -euo pipefail

SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
BASE="${LSD_BASE:-/media/hk/Data2/tmp/ls-d-dyn}"
case "$BASE" in /media/hk/Data2/*) ;; *) echo "LSD_BASE must be under /media/hk/Data2" >&2; exit 1 ;; esac
export CARGO_HOME="${CARGO_HOME:-/media/hk/Data2/cargo-home}"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-/media/hk/Data2/cargo-targets/ls-d-dyn}"
export TMPDIR="$BASE/tmp"
mkdir -p "$BASE" "$TMPDIR"

if [ "${1:-}" = "__inside" ]; then
  TESTBIN="$2"; PRIV="$3"
  export TMPDIR=/tmp   # the sandbox /tmp is a tmpfs; the Data2 TMPDIR is read-only here
  # Pre-checks: the owner's display and runtime sockets must be unreachable from here.
  if [ -e /tmp/.X11-unix/X0 ] || [ -e /tmp/.X11-unix/X1 ]; then echo "BLOCKED: X socket visible"; exit 2; fi
  if awk '$NF ~ /X11-unix|wayland|pulse|pipewire|dbus/ {f=1} END {exit !f}' /proc/net/unix; then
    echo "BLOCKED: runtime or X socket visible in /proc/net/unix"; exit 2
  fi
  if [ -d /run/user ] && [ -n "$(ls -A /run/user 2>/dev/null)" ]; then echo "BLOCKED: /run/user not empty"; exit 2; fi
  if [ -e /dev/input ] || [ -e /dev/uinput ]; then echo "BLOCKED: input nodes visible"; exit 2; fi
  echo "PRECHECK ok: no owner X socket, no runtime or bus socket, no input nodes"
  # Same options as the LS-B harness (native/scripts/linux-private-session.sh start_xvfb), so the
  # fixtures are tested on the harness's screen. No -noreset (review 33 E1). -extension GLX disables GLX.
  Xvfb :600 -auth "$PRIV/xauth" -nolisten tcp -extension GLX -screen 0 1280x1024x24 > "$PRIV/xvfb.log" 2>&1 &
  XPID=$!
  trap 'kill $XPID 2>/dev/null || true' EXIT
  for _ in $(seq 1 100); do
    if xdpyinfo -display :600 >/dev/null 2>&1; then break; fi
    sleep 0.1
  done
  xdpyinfo -display :600 >/dev/null 2>&1 || { echo "BLOCKED: private Xvfb did not start"; exit 2; }
  if xdpyinfo -display :0 >/dev/null 2>&1; then echo "BLOCKED: owner display :0 answers inside the sandbox"; exit 2; fi
  echo "PRECHECK ok: private Xvfb :600 answers; :0 does not"
  # shellcheck disable=SC2086
  timeout "${LSD_TIMEOUT:-600}" "$TESTBIN" ${LSD_TEST_ARGS:---ignored --test-threads=1 --nocapture}
  exit $?
fi

TESTBIN="${1:-}"
if [ -z "$TESTBIN" ]; then
  cd "$(dirname "$SELF")/../.."
  cargo test -p monio-native-linux --all-features --offline --test lsd_dynamic --no-run >"$BASE/build.log" 2>&1 || { tail -20 "$BASE/build.log"; exit 1; }
  TESTBIN="$(ls -t "$CARGO_TARGET_DIR"/debug/deps/lsd_dynamic-* | grep -v '\.d$' | head -1)"
fi

PRIV="$(mktemp -d "$BASE/sess.XXXXXX")"
chmod 700 "$PRIV"
mkdir "$PRIV/home" "$PRIV/rt"
chmod 700 "$PRIV/rt"
: > "$PRIV/session.ok"
: > "$PRIV/xauth"

echo "testbin: $TESTBIN"
echo "private session: $PRIV"
unset DISPLAY WAYLAND_DISPLAY XDG_RUNTIME_DIR DBUS_SESSION_BUS_ADDRESS XAUTHORITY || true

rc=0
bwrap --unshare-all --die-with-parent \
  --ro-bind / / \
  --tmpfs /tmp --tmpfs /run --tmpfs /home \
  --bind "$PRIV" "$PRIV" \
  --dev /dev --proc /proc \
  --clearenv \
  --setenv PATH /usr/bin:/bin \
  --setenv LANG C.UTF-8 \
  --setenv DISPLAY :600 \
  --setenv XAUTHORITY "$PRIV/xauth" \
  --setenv HOME "$PRIV/home" \
  --setenv XDG_RUNTIME_DIR "$PRIV/rt" \
  --setenv TMPDIR /tmp \
  --setenv LSD_TEST_ARGS "${LSD_TEST_ARGS:-}" \
  --setenv MONIO_HOST_BIN "${MONIO_HOST_BIN:-}" \
  /usr/bin/env bash "$SELF" __inside "$TESTBIN" "$PRIV" || rc=$?
echo "exit: $rc"
rm -rf "$PRIV"
exit $rc
