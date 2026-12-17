#!/usr/bin/env bash
# Private X11 and D-Bus session for the Linux native-host tests (design review MF-2).
# Keeps GTK, Qt, D-Bus and PipeWire clients off the owner's live Wayland session: private 0700
# XDG_RUNTIME_DIR, GDK_BACKEND=x11, QT_QPA_PLATFORM=xcb, Wayland and bus variables removed,
# Xvfb on a display number chosen by Xvfb itself (-displayfd), private D-Bus session bus.
# Usage:
#   linux-private-session.sh selftest       guard and negative controls; opens no window, makes no connection
#   linux-private-session.sh run [--] [cmd] selftest, then private Xvfb and bus, then cmd (default: probes only)
# Temporary files live under MLP_BASE (default /media/hk/Data2/tmp). Xvfb's X11 socket is fixed at /tmp/.X11-unix.
set -euo pipefail
set -m

BASE="${MLP_BASE:-/media/hk/Data2/tmp}"
SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
LIVE_UID="$(id -u)"
LIVE_RT="/run/user/$LIVE_UID"
PARENT_DISPLAY="${DISPLAY:-}"
PGIDS=()
PRIV=""
RT=""
XDISPLAY=""
XPID=""

make_priv() {
  mkdir -p -- "$BASE"
  PRIV="$(mktemp -d "$BASE/mlps.XXXXXX")"
  chmod 700 "$PRIV"
  mkdir -m 700 "$PRIV/rt" "$PRIV/home" "$PRIV/tmp" "$PRIV/config" "$PRIV/cache" "$PRIV/data"
  RT="$PRIV/rt"
}

cleanup() {
  local g
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -TERM -- "-$g" 2>/dev/null || true; done
  if [ ${#PGIDS[@]} -gt 0 ]; then sleep 0.5; fi
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -KILL -- "-$g" 2>/dev/null || true; done
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do wait "$g" 2>/dev/null || true; done
  PGIDS=()
  if [ -n "$PRIV" ] && [ -d "$PRIV" ] && [ -z "${MLP_KEEP:-}" ]; then rm -rf -- "$PRIV"; fi
}

spawn_group() {
  "$@" &
  PGIDS+=("$!")
}

group_alive() {
  ps -e -o pgid= | awk -v g="$1" '$1 == g { found = 1 } END { exit !found }'
}

# Stat-only checks; never connects to a socket.
guard_runtime_dir() {
  local rt="$1" real mode n
  case "$rt" in "$BASE"/*) ;; *) echo "runtime dir outside $BASE: $rt"; return 1 ;; esac
  case "$rt/" in "$LIVE_RT"/*) echo "runtime dir inside live session dir: $rt"; return 1 ;; esac
  real="$(readlink -f -- "$rt")" || { echo "cannot resolve $rt"; return 1; }
  case "$real/" in "$LIVE_RT"/*) echo "runtime dir resolves into live session dir: $real"; return 1 ;; esac
  [ -d "$rt" ] || { echo "not a directory: $rt"; return 1; }
  mode="$(stat -c %a -- "$rt")"
  [ "$mode" = 700 ] || { echo "mode $mode, want 700: $rt"; return 1; }
  [ "$(stat -c %u -- "$rt")" = "$LIVE_UID" ] || { echo "not owned by uid $LIVE_UID: $rt"; return 1; }
  [ "${#real}" -le 80 ] || { echo "path too long for a unix socket: ${#real} bytes"; return 1; }
  for n in wayland-0 wayland-1 pipewire-0 bus; do
    if [ -e "$rt/$n" ] || [ -L "$rt/$n" ]; then echo "live-named entry present: $rt/$n"; return 1; fi
  done
}

# $1 env file, $2 runtime dir, $3 expected DISPLAY ("" = must be absent), $4 "present" or "absent" for the bus variable.
check_env_file() {
  local f="$1" rt="$2" disp="$3" bus="$4" bad=0
  if grep -Eq '^(WAYLAND_DISPLAY|WAYLAND_SOCKET|PIPEWIRE_REMOTE|PULSE_SERVER|XDG_SESSION_ID|XDG_SESSION_TYPE)=' "$f"; then
    echo "forbidden variable set"; bad=1
  fi
  if grep -v '^PATH=' "$f" | grep -Fq '/run/user/'; then echo "live runtime path in environment"; bad=1; fi
  if grep -v '^PATH=' "$f" | grep -Fq '/home/hk'; then echo "/home/hk in environment"; bad=1; fi
  grep -Fxq "XDG_RUNTIME_DIR=$rt" "$f" || { echo "XDG_RUNTIME_DIR is not the private dir"; bad=1; }
  grep -Fxq 'GDK_BACKEND=x11' "$f" || { echo "GDK_BACKEND is not x11"; bad=1; }
  grep -Fxq 'QT_QPA_PLATFORM=xcb' "$f" || { echo "QT_QPA_PLATFORM is not xcb"; bad=1; }
  if [ -n "$disp" ]; then
    grep -Fxq "DISPLAY=$disp" "$f" || { echo "DISPLAY is not $disp"; bad=1; }
  elif grep -q '^DISPLAY=' "$f"; then
    echo "DISPLAY must be absent"; bad=1
  fi
  if [ "$bus" = present ]; then
    grep -q '^DBUS_SESSION_BUS_ADDRESS=.' "$f" || { echo "private bus address missing"; bad=1; }
  elif grep -q '^DBUS_SESSION_BUS_ADDRESS=' "$f"; then
    echo "DBUS_SESSION_BUS_ADDRESS must be absent"; bad=1
  fi
  [ "$bad" = 0 ]
}

# Child environment: an allow-list only, so nothing from the owner's session is inherited.
private_env() {
  env -i PATH="$PATH" LANG=C.UTF-8 HOME="$PRIV/home" TMPDIR="$PRIV/tmp" \
    XDG_RUNTIME_DIR="$RT" XDG_CONFIG_HOME="$PRIV/config" XDG_CACHE_HOME="$PRIV/cache" XDG_DATA_HOME="$PRIV/data" \
    GDK_BACKEND=x11 QT_QPA_PLATFORM=xcb ${XDISPLAY:+DISPLAY="$XDISPLAY"} \
    ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} "$@"
}

check_display_number() {
  local pnum="${PARENT_DISPLAY#:}"
  pnum="${pnum%%.*}"
  case "$1" in ''|*[!0-9]*) return 1 ;; esac
  [ "$1" != 0 ] || return 1
  [ -z "$pnum" ] || [ "$1" != "$pnum" ]
}

check() {
  local label="$1"; shift
  if "$@"; then echo "PASS $label"; else echo "FAIL $label"; FAILS=$((FAILS + 1)); fi
}

# Negative control: the command must fail; its reason is printed.
expect_fail() {
  local label="$1" reason rc=0
  shift
  reason="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    echo "PASS $label (refused: ${reason:-no output})"
  else
    echo "FAIL $label (accepted)"; FAILS=$((FAILS + 1))
  fi
}

selftest() {
  FAILS=0
  make_priv
  trap cleanup EXIT
  check "private runtime dir passes the guard" guard_runtime_dir "$RT"
  private_env env > "$PRIV/clean.env"
  check "child environment is private and clean" check_env_file "$PRIV/clean.env" "$RT" "" absent

  mkdir -m 700 "$PRIV/plant"
  touch "$PRIV/plant/wayland-0"
  expect_fail "guard refuses a planted wayland-0 entry" guard_runtime_dir "$PRIV/plant"
  mkdir -m 755 "$PRIV/open"
  expect_fail "guard refuses a runtime dir that is not 0700" guard_runtime_dir "$PRIV/open"
  expect_fail "guard refuses the live session dir $LIVE_RT" guard_runtime_dir "$LIVE_RT"
  expect_fail "guard refuses a runtime dir outside the base" guard_runtime_dir /tmp

  printf '%s\n' "WAYLAND_DISPLAY=wayland-0" "XDG_RUNTIME_DIR=$LIVE_RT" "DISPLAY=:0" \
    "DBUS_SESSION_BUS_ADDRESS=unix:path=$LIVE_RT/bus" > "$PRIV/leak.env"
  expect_fail "env checker refuses a leaked live environment" check_env_file "$PRIV/leak.env" "$RT" "" absent

  WAYLAND_DISPLAY=wayland-0 WAYLAND_SOCKET=7 PIPEWIRE_REMOTE=pipewire-0 \
    DBUS_SESSION_BUS_ADDRESS="unix:path=$LIVE_RT/bus" XDG_RUNTIME_DIR="$LIVE_RT" DISPLAY=:0 \
    XDG_SESSION_ID=1 XDG_SESSION_TYPE=wayland private_env env > "$PRIV/parent-leak.env"
  check "parent Wayland, bus, display and session variables do not reach a child" \
    check_env_file "$PRIV/parent-leak.env" "$RT" "" absent

  expect_fail "display number 0 (owner display) is refused" check_display_number 0
  if [ -n "$PARENT_DISPLAY" ]; then
    expect_fail "the display number of the owner session is refused" check_display_number "${PARENT_DISPLAY#:}"
  fi

  spawn_group sh -c 'sleep 300 & sleep 300'
  local g="${PGIDS[-1]}"
  check "control: spawned process group is alive" group_alive "$g"
  cleanup
  if group_alive "$g"; then echo "FAIL cleanup kills spawned process group $g"; FAILS=$((FAILS + 1)); else echo "PASS cleanup kills spawned process group $g"; fi

  if [ "$FAILS" -ne 0 ]; then echo "selftest: $FAILS FAIL"; return 1; fi
  echo "selftest: all PASS (no window, no socket connection, no D-Bus call)"
}

start_xvfb() {
  : > "$PRIV/displayfd"
  env -i PATH="$PATH" HOME="$PRIV/home" XDG_RUNTIME_DIR="$RT" TMPDIR="$PRIV/tmp" \
    Xvfb -displayfd 3 -nolisten tcp -screen 0 1280x1024x24 3> "$PRIV/displayfd" > "$PRIV/xvfb.log" 2>&1 &
  XPID=$!
  PGIDS+=("$XPID")
  local i
  for i in $(seq 1 100); do
    [ -s "$PRIV/displayfd" ] && break
    kill -0 "$XPID" 2>/dev/null || break
    sleep 0.1
  done
  XDISPLAY=":$(tr -dc '0-9' < "$PRIV/displayfd")"
  check_display_number "${XDISPLAY#:}" || { echo "FAIL Xvfb reported an unusable display $XDISPLAY"; return 1; }
  kill -0 "$XPID" 2>/dev/null || { echo "FAIL Xvfb exited, see $PRIV/xvfb.log"; return 1; }
  echo "PASS Xvfb started on $XDISPLAY (pid $XPID, not the owner display)"
}

# Runs inside dbus-run-session. Args: PRIV RT DISPLAY -- [cmd...]
inner() {
  PRIV="$1"; RT="$2"; XDISPLAY="$3"
  shift 4
  env > "$PRIV/inner.env"
  if check_env_file "$PRIV/inner.env" "$RT" "$XDISPLAY" present; then
    echo "PASS session environment is private"
  else
    echo "FAIL session environment is not private"; exit 1
  fi
  echo "private runtime dir: $RT"
  echo "private D-Bus address: ${DBUS_SESSION_BUS_ADDRESS}"
  local owners
  owners="$(dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus \
    org.freedesktop.DBus.NameHasOwner string:org.freedesktop.portal.Desktop 2>&1 || true)"
  if printf '%s' "$owners" | grep -q 'boolean false'; then
    echo "PASS D-Bus NameHasOwner portal: false (no autostart)"
  else
    echo "FAIL D-Bus NameHasOwner portal: $owners"; exit 1
  fi
  xdpyinfo -display "$XDISPLAY" | grep -E 'vendor string|dimensions' || { echo "FAIL private X display not usable"; exit 1; }
  echo "PASS private X display $XDISPLAY answers"
  if [ $# -gt 0 ]; then
    "$@"
    exit $?
  fi
}

run_session() {
  local st
  if st="$("$SELF" selftest 2>&1)"; then
    echo "$st"
  else
    echo "$st"; echo "FAIL selftest; no session started"; return 1
  fi
  trap cleanup EXIT
  trap 'exit 130' INT TERM
  make_priv
  guard_runtime_dir "$RT" || return 1
  unset WAYLAND_DISPLAY WAYLAND_SOCKET DBUS_SESSION_BUS_ADDRESS
  start_xvfb || return 1
  local dbus_before dbus_after rc=0
  dbus_before="$(pgrep -x dbus-daemon | sort | tr '\n' ' ' || true)"
  env -i PATH="$PATH" LANG=C.UTF-8 HOME="$PRIV/home" TMPDIR="$PRIV/tmp" \
    XDG_RUNTIME_DIR="$RT" XDG_CONFIG_HOME="$PRIV/config" XDG_CACHE_HOME="$PRIV/cache" XDG_DATA_HOME="$PRIV/data" \
    GDK_BACKEND=x11 QT_QPA_PLATFORM=xcb DISPLAY="$XDISPLAY" \
    ${CARGO_TARGET_DIR:+CARGO_TARGET_DIR="$CARGO_TARGET_DIR"} \
    timeout -k 10 "${MLP_TIMEOUT:-600}" dbus-run-session -- bash "$SELF" __inner "$PRIV" "$RT" "$XDISPLAY" -- "$@" || rc=$?
  dbus_after="$(pgrep -x dbus-daemon | sort | tr '\n' ' ' || true)"
  cleanup
  trap - EXIT
  if [ "$dbus_before" = "$dbus_after" ]; then echo "PASS no new dbus-daemon left after run"; else echo "FAIL dbus-daemon left: before [$dbus_before] after [$dbus_after]"; rc=1; fi
  if group_alive "$XPID"; then
    echo "FAIL Xvfb group $XPID left running"; rc=1
  else
    echo "PASS no Xvfb left running"
  fi
  echo "cleanup: runtime dir and temporary files removed (MLP_KEEP unset)"
  return $rc
}

usage() {
  echo "usage: $0 selftest | run [--] [cmd...]" >&2
}

FAILS=0
case "${1:-}" in
  selftest) selftest ;;
  run) shift; [ "${1:-}" = -- ] && shift; run_session "$@" ;;
  __inner) shift; inner "$@" ;;
  *) usage; exit 2 ;;
esac
