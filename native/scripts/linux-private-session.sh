#!/usr/bin/env bash
# Private X11 and D-Bus session for the Linux native-host tests (LS-B; design review MF-2; security review 08).
#
# What this is: environment redirection plus a bubblewrap sandbox. The harness removes every environment route
# to the owner's session (Wayland, session bus, PipeWire, PulseAudio, live X displays, live runtime dir) and runs
# the session in new pid, net, ipc and uts namespaces with private /tmp and /run. Only $PRIV is writable.
# What this is NOT: a security sandbox for an arbitrary command. A command can still reach a live resource it names
# itself (literal :0 or /run/user/1000 paths, /dev/uinput or /dev/input if visible, a system bus if exposed).
# Rule: no evdev or uinput code and no literal display or runtime path in any command run through this harness.
#
# Modes:
#   selftest        guard and negative controls. Makes no window and no socket connection. Runs anywhere.
#   run [--] [cmd]  requires bwrap. Runs selftest, then the session inside bwrap. Xvfb on the first free display in
#                   600-699 (never -displayfd: it unlinks a live X socket), a private D-Bus with its own config
#                   (no service directories, system bus address absent), an X cookie. cmd defaults to probes only.
# Variables: MLP_BASE (under /media/hk/Data2 and not under $HOME; default /media/hk/Data2/tmp), MLP_TIMEOUT
# (seconds, default 600), MLP_KEEP (keep the temp dir, debugging only).
# Test-only: MLP_TEST_DECOY=1 with MLP_TEST_EXTRA_BIND set to "/tmp" and/or "/run/user/UID" makes that path visible
# inside the sandbox. Accepted only when MLP_TEST_PRIV names a directory holding the marker "outer-sandbox", which
# linux-private-session-test.sh creates inside its own outer sandbox. `run` prints a banner while such binds are on.
# Internal modes (__session, __client) refuse to run unless pid 1 of their pid namespace is bwrap, i.e. they were
# started by `run`. Calling them by hand outside that sandbox is refused and touches nothing.
# Residuals: the X socket and lock of the session sit in the sandbox /tmp (not on the host). On SIGKILL of the
# run process the temp dir is not removed, but the sandbox and its processes are (bwrap --die-with-parent).
# Routes the sandbox does not close (review 13, N-CD-1): unix sockets in other world-writable directories that
# are not /home, /root, /var/snap, /run or /tmp (for example a socket file under /var/lib) stay reachable by
# connect(). Use an outer sandbox for code you do not trust.
# PATH: the harness's own tools use /usr/bin:/bin. The command gets the caller's PATH (carried as MLP_CALLER_PATH
# across the inner modes). That PATH may name /home entries; it is not a security boundary.
set -euo pipefail

CALLER_PATH="${MLP_CALLER_PATH:-${PATH:-/usr/bin:/bin}}"
CALLER_HOME="${HOME:-}"
PATH=/usr/bin:/bin
SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
LIVE_UID="$(id -u)"
LIVE_RT="/run/user/$LIVE_UID"
PARENT_DISPLAY="${DISPLAY:-}"
BASE="$(readlink -m -- "${MLP_BASE:-/media/hk/Data2/tmp}")"
TIMEOUT="${MLP_TIMEOUT:-600}"
RUN_TOKEN="${MLP_RUN_TOKEN:-}"
X_TMP=/tmp
PRIV=""
RT=""
XDISPLAY=""
XPID=""
XNUM=""
BUS_ADDR=""
FAILS=0
PGIDS=()
SENV=()

say() { printf '%s %s\n' "$1" "$2"; }

check() {
  local label="$1"; shift
  if "$@"; then say PASS "$label"; else say FAIL "$label"; FAILS=$((FAILS + 1)); fi
}

# Negative control: the command must fail. Its reason is printed.
expect_fail() {
  local label="$1" reason rc=0
  shift
  reason="$("$@" 2>&1)" || rc=$?
  if [ "$rc" -ne 0 ]; then
    say PASS "$label (refused: ${reason:-no output})"
  else
    say FAIL "$label (accepted)"; FAILS=$((FAILS + 1))
  fi
}

require_tools() {
  local t
  for t in bwrap setpriv timeout dbus-run-session dbus-send xauth mcookie xdpyinfo; do
    command -v "$t" > /dev/null || { say FAIL "missing tool: $t"; exit 1; }
  done
  [ -x /usr/bin/Xvfb ] || { say FAIL "missing tool: /usr/bin/Xvfb"; exit 1; }
}

validate_inputs() {
  case "$BASE" in /media/hk/Data2/*) ;; *) say FAIL "MLP_BASE must be under /media/hk/Data2/: $BASE"; exit 1 ;; esac
  if [ -n "$CALLER_HOME" ]; then
    case "$BASE" in "$CALLER_HOME"|"$CALLER_HOME"/*) say FAIL "MLP_BASE must not be under HOME"; exit 1 ;; esac
  fi
  case "$TIMEOUT" in ''|*[!0-9]*) say FAIL "MLP_TIMEOUT must be a positive integer"; exit 1 ;; esac
  [ "$TIMEOUT" -ge 1 ] || { say FAIL "MLP_TIMEOUT must be at least 1"; exit 1; }
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then
    case "$CARGO_TARGET_DIR" in /media/hk/Data2/*) ;; *) say FAIL "CARGO_TARGET_DIR must be under /media/hk/Data2/"; exit 1 ;; esac
  fi
  local p
  for p in ${MLP_TEST_EXTRA_BIND:-}; do
    [ "${MLP_TEST_DECOY:-}" = 1 ] || { say FAIL "MLP_TEST_EXTRA_BIND needs MLP_TEST_DECOY=1"; exit 1; }
    [ -n "${MLP_TEST_PRIV:-}" ] && [ -e "$MLP_TEST_PRIV/outer-sandbox" ] || \
      { say FAIL "MLP_TEST_EXTRA_BIND is only for the test script's outer sandbox (no outer-sandbox marker)"; exit 1; }
    case "$p" in /tmp|"$LIVE_RT") ;; *) say FAIL "MLP_TEST_EXTRA_BIND may only name /tmp or $LIVE_RT"; exit 1 ;; esac
  done
}

make_priv() {
  mkdir -p -- "$BASE"
  PRIV="$(mktemp -d "$BASE/mlps.XXXXXX")"
  chmod 700 "$PRIV"
  mkdir -m 700 "$PRIV/rt" "$PRIV/home" "$PRIV/tmp" "$PRIV/config" "$PRIV/cache" "$PRIV/data"
  RT="$PRIV/rt"
}

# Stat-only checks. Never connects to a socket.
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
  [ "${#real}" -le 90 ] || { echo "path too long for a unix socket: ${#real} bytes"; return 1; }
  local e
  for e in "$rt"/* "$rt"/.[!.]*; do
    [ -e "$e" ] || [ -L "$e" ] || continue
    case "${e##*/}" in
      wayland-*|pipewire-*|pulse|bus|dbus-*) echo "live-named entry present: $e"; return 1 ;;
    esac
  done
}

# Accepts a display number only inside the reserved range, and never the owner's display.
check_display_number() {
  case "$1" in ''|*[!0-9]*) return 1 ;; esac
  [ "$1" -ge 600 ] && [ "$1" -le 699 ] || return 1
  local pnum="${PARENT_DISPLAY#:}"
  pnum="${pnum%%.*}"
  [ -z "$pnum" ] || [ "$1" != "$pnum" ]
}

# Free only if neither a lock, a socket file nor an abstract socket of that number exists.
display_free() {
  local n="$1"
  [ ! -e "$X_TMP/.X$n-lock" ] || return 1
  [ ! -e "$X_TMP/.X11-unix/X$n" ] || return 1
  ! awk -v s="@/tmp/.X11-unix/X$n" '$NF == s { f = 1 } END { exit !f }' /proc/net/unix
}

# $1 env file, $2 runtime dir, $3 expected DISPLAY ("" = absent), $4 "present" or "absent" for the private bus.
# Reads whole files with awk, so no pipe can end early and hide a match (security review SR-CD-4).
check_env_file() {
  local f="$1" rt="$2" disp="$3" bus="$4" bad=0 priv="${2%/rt}"
  if awk '/^(WAYLAND_DISPLAY|WAYLAND_SOCKET|PIPEWIRE_REMOTE|PULSE_SERVER|XDG_SESSION_ID|XDG_SESSION_TYPE)=/ { f = 1 } END { exit !f }' "$f"; then
    echo "forbidden variable set"; bad=1
  fi
  if awk '!/^(PATH|MLP_CALLER_PATH)=/ && (index($0, "/run/user/") || index($0, "/home/")) { f = 1 } END { exit !f }' "$f"; then
    echo "live runtime path or a /home/ path in environment"; bad=1
  fi
  grep -Fxq "XDG_RUNTIME_DIR=$rt" "$f" || { echo "XDG_RUNTIME_DIR is not the private dir"; bad=1; }
  grep -Fxq "XAUTHORITY=$priv/xauth" "$f" || { echo "XAUTHORITY is not the private cookie"; bad=1; }
  grep -Fxq 'GDK_BACKEND=x11' "$f" || { echo "GDK_BACKEND is not x11"; bad=1; }
  grep -Fxq 'QT_QPA_PLATFORM=xcb' "$f" || { echo "QT_QPA_PLATFORM is not xcb"; bad=1; }
  if [ -n "$disp" ]; then
    grep -Fxq "DISPLAY=$disp" "$f" || { echo "DISPLAY is not $disp"; bad=1; }
  elif awk '/^DISPLAY=/ { f = 1 } END { exit !f }' "$f"; then
    echo "DISPLAY must be absent"; bad=1
  fi
  if [ "$bus" = present ]; then
    grep -q '^DBUS_SESSION_BUS_ADDRESS=.' "$f" || { echo "private bus address missing"; bad=1; }
  elif awk '/^DBUS_SESSION_BUS_ADDRESS=/ { f = 1 } END { exit !f }' "$f"; then
    echo "DBUS_SESSION_BUS_ADDRESS must be absent"; bad=1
  fi
  [ "$bad" = 0 ]
}

# The one environment every child gets. An allow-list only: nothing from the owner's session is inherited.
build_session_env() {
  # MLP_CALLER_PATH carries the caller's PATH across the inner modes, which set their own PATH (SR-CD-7).
  SENV=(PATH="$CALLER_PATH" MLP_CALLER_PATH="$CALLER_PATH" LANG=C.UTF-8 HOME="$PRIV/home" TMPDIR="$PRIV/tmp"
    XDG_RUNTIME_DIR="$RT" XDG_CONFIG_HOME="$PRIV/config" XDG_CACHE_HOME="$PRIV/cache" XDG_DATA_HOME="$PRIV/data"
    GDK_BACKEND=x11 QT_QPA_PLATFORM=xcb XAUTHORITY="$PRIV/xauth" MLP_BASE="$BASE"
    DBUS_SYSTEM_BUS_ADDRESS="unix:path=$RT/no-system-bus")
  if [ -n "$XDISPLAY" ]; then SENV+=(DISPLAY="$XDISPLAY"); fi
  if [ -n "$BUS_ADDR" ]; then SENV+=(DBUS_SESSION_BUS_ADDRESS="$BUS_ADDR"); fi
  if [ -n "$RUN_TOKEN" ]; then SENV+=(MLP_RUN_TOKEN="$RUN_TOKEN"); fi
  if [ -n "${CARGO_TARGET_DIR:-}" ]; then SENV+=(CARGO_TARGET_DIR="$CARGO_TARGET_DIR"); fi
  return 0
}

as_session() { /usr/bin/env -i "${SENV[@]}" "$@"; }
as_probe() { /usr/bin/env -i "${SENV[@]}" PATH=/usr/bin:/bin "$@"; }

close_extra_fds() {
  local d fd
  for d in /proc/$BASHPID/fd/*; do
    fd="${d##*/}"
    if [ "$fd" -gt 2 ] && [ "$fd" -ne 255 ]; then eval "exec $fd>&-" 2>/dev/null || true; fi
  done
}

# PIDs whose environment carries this run's token. Reads environ with bash, not a pipe.
token_pids() {
  local d pid kv
  [ -n "$1" ] || return 0
  for d in /proc/[0-9]*; do
    pid="${d#/proc/}"
    [ "$pid" = "$$" ] && continue
    while IFS= read -r -d '' kv; do
      if [ "$kv" = "MLP_RUN_TOKEN=$1" ]; then echo "$pid"; break; fi
    done 2> /dev/null < "$d/environ" || true
  done
}

spawn_group() {
  "$@" &
  PGIDS+=("$!")
}

group_alive() {
  ps -e -o pgid= | awk -v g="$1" '$1 == g { found = 1 } END { exit !found }'
}

cleanup_groups() {
  local g
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -TERM -- "-$g" 2>/dev/null || true; done
  if [ ${#PGIDS[@]} -gt 0 ]; then sleep 0.3; fi
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -KILL -- "-$g" 2>/dev/null || true; done
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do wait "$g" 2>/dev/null || true; done
  PGIDS=()
}

selftest() {
  set -m
  FAILS=0
  validate_inputs
  make_priv
  X_TMP="$PRIV/xt"
  mkdir -m 700 "$X_TMP" "$X_TMP/.X11-unix"
  trap 'cleanup_groups; rm -rf -- "$PRIV"' EXIT
  build_session_env

  check "guard accepts a fresh private runtime dir" guard_runtime_dir "$RT"
  as_session /usr/bin/env > "$PRIV/clean.env"
  check "child environment is private and clean" check_env_file "$PRIV/clean.env" "$RT" "" absent
  WAYLAND_DISPLAY=wayland-0 WAYLAND_SOCKET=7 PIPEWIRE_REMOTE=pipewire-0 \
    DBUS_SESSION_BUS_ADDRESS="unix:path=$LIVE_RT/bus" XDG_RUNTIME_DIR="$LIVE_RT" DISPLAY=:0 \
    XDG_SESSION_ID=1 XDG_SESSION_TYPE=wayland as_session /usr/bin/env > "$PRIV/parent-leak.env"
  check "parent Wayland, bus, display and session variables do not reach a child" \
    check_env_file "$PRIV/parent-leak.env" "$RT" "" absent

  mkdir -m 700 "$PRIV/plant"
  : > "$PRIV/plant/wayland-0"
  expect_fail "guard refuses a planted wayland-0 entry" guard_runtime_dir "$PRIV/plant"
  mkdir -m 755 "$PRIV/open"
  expect_fail "guard refuses a runtime dir that is not 0700" guard_runtime_dir "$PRIV/open"
  expect_fail "guard refuses the live session dir $LIVE_RT" guard_runtime_dir "$LIVE_RT"
  expect_fail "guard refuses a runtime dir outside the base" guard_runtime_dir /tmp

  printf '%s\n' "WAYLAND_DISPLAY=wayland-0" "XDG_RUNTIME_DIR=$LIVE_RT" "DISPLAY=:0" \
    "DBUS_SESSION_BUS_ADDRESS=unix:path=$LIVE_RT/bus" > "$PRIV/leak.env"
  expect_fail "env checker refuses a leaked live environment" check_env_file "$PRIV/leak.env" "$RT" "" absent
  expect_fail "env checker refuses a missing private bus when one is required" \
    check_env_file "$PRIV/clean.env" "$RT" "" present
  expect_fail "env checker refuses a wrong DISPLAY" check_env_file "$PRIV/clean.env" "$RT" ":601" absent

  { cat "$PRIV/clean.env"; for i in $(seq 1 12000); do echo "JUNK_$i=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; done; echo "WAYLAND_DISPLAY=wayland-0"; } > "$PRIV/mid-leak.env"
  expect_fail "env checker refuses a 1 MiB environment with a leak at the end" check_env_file "$PRIV/mid-leak.env" "$RT" "" absent
  { cat "$PRIV/clean.env"; for i in $(seq 1 25000); do echo "JUNK_$i=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; done; echo "WAYLAND_DISPLAY=wayland-0"; } > "$PRIV/big-leak.env"
  expect_fail "env checker refuses a 2 MiB environment with a leak at the end" check_env_file "$PRIV/big-leak.env" "$RT" "" absent
  { cat "$PRIV/clean.env"; for i in $(seq 1 25000); do echo "JUNK_$i=aaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaaa"; done; } > "$PRIV/big-clean.env"
  check "env checker accepts a 2 MiB clean environment" check_env_file "$PRIV/big-clean.env" "$RT" "" absent

  expect_fail "display number 0 (owner display) is refused" check_display_number 0
  expect_fail "display number 5 is refused (below the reserved range)" check_display_number 5
  expect_fail "display number 700 is refused (above the reserved range)" check_display_number 700
  check "display number 600 is accepted" check_display_number 600

  : > "$X_TMP/.X600-lock"
  expect_fail "a decoy lock blocks display 600" display_free 600
  : > "$X_TMP/.X11-unix/X601"
  expect_fail "a decoy socket file blocks display 601" display_free 601
  check "a free display 602 is accepted" display_free 602

  spawn_group sh -c 'sleep 300 & sleep 300'
  local g="${PGIDS[-1]}"
  check "control: spawned process group is alive" group_alive "$g"
  cleanup_groups
  if group_alive "$g"; then say FAIL "cleanup kills spawned process group $g"; FAILS=$((FAILS + 1)); else say PASS "cleanup kills spawned process group $g"; fi

  local neg="neg-$$"
  env MLP_RUN_TOKEN="$neg" sleep 300 &
  local np=$!
  RUN_TOKEN="$neg"
  # The forked child shows the token only after env has exec'd: wait for it instead of racing it.
  for _ in $(seq 1 50); do [ "$(token_pids "$neg" | wc -l)" -eq 1 ] && break; sleep 0.1; done
  check "token scan finds a process with the token (control)" test "$(token_pids "$neg" | wc -l)" -eq 1
  kill -KILL "$np" 2>/dev/null || true
  wait "$np" 2>/dev/null || true
  RUN_TOKEN=""

  if [ "$FAILS" -ne 0 ]; then say FAIL "selftest: $FAILS failures"; return 1; fi
  say PASS "selftest: all controls (no window, no socket connection, no D-Bus call)"
}

write_bus_conf() {
  cat > "$PRIV/bus.conf" <<EOF
<!DOCTYPE busconfig PUBLIC "-//freedesktop//DTD D-BUS Bus Configuration 1.0//EN"
 "http://www.freedesktop.org/standards/dbus/1.0/busconfig.dtd">
<busconfig>
  <type>session</type>
  <listen>unix:path=$RT/bus</listen>
  <policy context="default">
    <allow send_destination="*" eavesdrop="true"/>
    <allow receive_sender="*"/>
    <allow own="*"/>
  </policy>
</busconfig>
EOF
}

# Xvfb without -displayfd: it honours the lock files and fails on a number that is taken.
# -extension GLX: the default start segfaults in libEGL_nvidia when the sandbox has no GPU nodes (measured on UFO,
# 2026-12-17). A crash is handed to the host core handler (apport), so it must not be reached.
start_xvfb() {
  local n i cookie
  cookie="$(mcookie)"
  for n in $(seq 600 699); do
    display_free "$n" && check_display_number "$n" || continue
    rm -f -- "$PRIV/xauth"
    # The cookie goes in on stdin, not in argv, so it does not show in the process list.
    printf 'add :%s . %s\n' "$n" "$cookie" | xauth -f "$PRIV/xauth" source - 2> /dev/null || return 1
    /usr/bin/env -i PATH=/usr/bin:/bin HOME="$PRIV/home" TMPDIR="$PRIV/tmp" XDG_RUNTIME_DIR="$RT" \
      /usr/bin/Xvfb ":$n" -auth "$PRIV/xauth" -nolisten tcp -extension GLX -screen 0 1280x1024x24 > "$PRIV/xvfb.$n.log" 2>&1 &
    XPID=$!
    for i in $(seq 1 50); do
      [ -S "$X_TMP/.X11-unix/X$n" ] && break
      kill -0 "$XPID" 2>/dev/null || break
      sleep 0.1
    done
    if kill -0 "$XPID" 2>/dev/null && XAUTHORITY="$PRIV/xauth" DISPLAY=":$n" xdpyinfo > /dev/null 2>&1; then
      XNUM="$n"; XDISPLAY=":$n"
      say PASS "Xvfb on :$n (pid $XPID, reserved range 600-699)"
      return 0
    fi
    # A server that is alive but does not answer is killed, not waited for.
    kill -TERM "$XPID" 2>/dev/null || true
    wait "$XPID" 2>/dev/null || true
  done
  return 1
}

# Internal modes only run as the children of `run`: pid 1 of their pid namespace is the bwrap reaper. Outside it
# (a manual call on the host) they would act on the owner's processes, so they refuse before anything else.
# Nothing is killed here: when the session exits, the reaper exits and the kernel removes the whole namespace.
require_private_pid_ns() {
  [ "$(cat /proc/1/comm 2> /dev/null || true)" = bwrap ] || { say FAIL "not in the harness pid namespace (pid 1 is not bwrap); refused"; exit 1; }
}

# Runs inside bwrap. Args: PRIV RT -- [cmd...]
session() {
  require_private_pid_ns
  PRIV="$1"; RT="$2"; shift 2
  [ "${1:-}" = -- ] && shift
  ulimit -c 0 2> /dev/null || true
  close_extra_fds
  [ "${MLP_IN_SANDBOX:-}" = 1 ] || { say FAIL "session started outside the sandbox"; exit 1; }
  [ -e "$PRIV/session.ok" ] || { say FAIL "session has no start marker"; exit 1; }
  guard_runtime_dir "$RT" || { say FAIL "guard refused the runtime dir"; exit 1; }
  start_xvfb || { say FAIL "no free display in 600-699, or Xvfb did not start"; exit 1; }
  write_bus_conf
  local rc=0
  dbus-run-session --config-file="$PRIV/bus.conf" -- /usr/bin/bash "$SELF" __client "$PRIV" "$RT" "$XDISPLAY" -- "$@" || rc=$?
  kill -TERM "$XPID" 2>/dev/null || true
  wait "$XPID" 2>/dev/null || true
  if [ ! -e "$X_TMP/.X11-unix/X$XNUM" ] && [ ! -e "$X_TMP/.X$XNUM-lock" ]; then
    say PASS "Xvfb socket and lock removed on exit"
  else
    say FAIL "Xvfb socket or lock left behind"; rc=1
  fi
  exit "$rc"
}

# Runs inside dbus-run-session. Args: PRIV RT DISPLAY -- [cmd...]
client() {
  require_private_pid_ns
  PRIV="$1"; RT="$2"; XDISPLAY="$3"; shift 3
  [ "${1:-}" = -- ] && shift
  close_extra_fds
  BUS_ADDR="${DBUS_SESSION_BUS_ADDRESS:-}"
  [ -n "$BUS_ADDR" ] || { say FAIL "no private bus address"; exit 1; }
  # The run token reaches the command's own environment, so the token scan in on_exit sees its descendants.
  RUN_TOKEN="${MLP_RUN_TOKEN:-}"
  build_session_env
  as_session /usr/bin/env > "$PRIV/client.env"
  local bad=0 owners activatable
  check_env_file "$PRIV/client.env" "$RT" "$XDISPLAY" present && say PASS "session environment is private" || { say FAIL "session environment is not private"; bad=1; }
  grep -Fq "unix:path=$RT/bus" "$PRIV/client.env" && say PASS "D-Bus is the private socket in the runtime dir" || { say FAIL "D-Bus is not the private socket"; bad=1; }
  owners="$(as_probe dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.NameHasOwner string:org.freedesktop.portal.Desktop 2>&1 || true)"
  if printf '%s' "$owners" | grep -q 'boolean false'; then say PASS "D-Bus NameHasOwner portal: false"; else say FAIL "D-Bus NameHasOwner portal: $owners"; bad=1; fi
  activatable="$(as_probe dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListActivatableNames 2>&1 || true)"
  # The bus lists its own name (org.freedesktop.DBus) as activatable; every other name is a service it could start.
  # A failed call is not a pass: the reply must be an array.
  if ! printf '%s\n' "$activatable" | grep -q 'array \['; then say FAIL "ListActivatableNames gave no reply: $activatable"; bad=1
  elif printf '%s\n' "$activatable" | grep 'string "' | grep -qv 'string "org.freedesktop.DBus"'; then say FAIL "private bus lists activatable services"; bad=1
  else say PASS "private bus has no activatable services"; fi
  if as_probe xdpyinfo -display "$XDISPLAY" > /dev/null 2>&1; then say PASS "private X display $XDISPLAY answers"; else say FAIL "private X display $XDISPLAY does not answer"; bad=1; fi
  [ "$bad" = 0 ] || exit 1
  if [ $# -gt 0 ]; then
    local rc=0
    as_session "$@" || rc=$?
    exit "$rc"
  fi
}

on_exit() {
  local rc=$? g left
  # A second signal during cleanup must not cut it short (review 13, N-CD-3).
  trap '' INT TERM HUP
  trap - EXIT
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -TERM -- "-$g" 2>/dev/null || true; done
  sleep 0.5
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do kill -KILL -- "-$g" 2>/dev/null || true; done
  for g in ${PGIDS[@]+"${PGIDS[@]}"}; do wait "$g" 2>/dev/null || true; done
  PGIDS=()
  left="$(token_pids "$RUN_TOKEN" | tr '\n' ' ')"
  if [ -n "$left" ]; then
    say FAIL "leftover processes with the run token, killed: $left"
    for g in $left; do kill -KILL "$g" 2>/dev/null || true; done
    rc=1
  else
    say PASS "no leftover process with the run token"
  fi
  if [ -n "$PRIV" ] && [ -d "$PRIV" ] && [ -z "${MLP_KEEP:-}" ]; then rm -rf -- "$PRIV" || true; fi
  if [ -n "$PRIV" ] && [ -e "$PRIV" ] && [ -z "${MLP_KEEP:-}" ]; then
    say FAIL "temp dir not removed: $PRIV"; rc=1
  elif [ -n "$PRIV" ] && [ -z "${MLP_KEEP:-}" ]; then
    say PASS "temp dir removed"
  fi
  exit "$rc"
}

run_session() {
  set -m
  require_tools
  validate_inputs
  local st
  if st="$("$SELF" selftest 2>&1)"; then
    printf '%s\n' "$st"
  else
    printf '%s\n' "$st"; say FAIL "selftest; no session started"; return 1
  fi
  make_priv
  RUN_TOKEN="$(head -c 12 /dev/urandom | od -An -tx1 | tr -d ' \n')"
  trap on_exit EXIT
  trap 'exit 130' INT TERM HUP
  echo "run token: $RUN_TOKEN"
  echo "private dir: $PRIV"
  : > "$PRIV/session.ok"
  XDISPLAY=""
  BUS_ADDR=""
  build_session_env
  local bw=(bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run --tmpfs /home)
  local p
  [ -d /root ] && bw+=(--tmpfs /root)
  [ -d /var/snap ] && bw+=(--tmpfs /var/snap)
  if [ -n "${MLP_TEST_EXTRA_BIND:-}" ]; then
    echo "WARNING test binds active (MLP_TEST_EXTRA_BIND=$MLP_TEST_EXTRA_BIND): not a production run"
  fi
  for p in ${MLP_TEST_EXTRA_BIND:-}; do bw+=(--bind "$p" "$p"); done
  if [ -n "$CALLER_HOME" ] && [ -d "$CALLER_HOME" ]; then bw+=(--tmpfs "$CALLER_HOME"); fi
  bw+=(--bind "$PRIV" "$PRIV" --unshare-pid --unshare-net --unshare-ipc --unshare-uts --die-with-parent --new-session)
  local rp rc=0
  setpriv --pdeathsig KILL timeout -k 10 "$TIMEOUT" "${bw[@]}" -- \
    /usr/bin/env -i "${SENV[@]}" MLP_IN_SANDBOX=1 /usr/bin/bash "$SELF" __session "$PRIV" "$RT" -- "$@" &
  rp=$!
  PGIDS+=("$rp")
  wait "$rp" || rc=$?
  if [ "$rc" = 124 ]; then say FAIL "timeout after $TIMEOUT s"; fi
  if [ "$rc" = 0 ]; then say PASS "run finished"; else say FAIL "run exit status $rc"; fi
  return "$rc"
}

usage() {
  echo "usage: $0 selftest | run [--] [cmd...]" >&2
}

case "${1:-}" in
  selftest) selftest ;;
  run) shift; [ "${1:-}" = -- ] && shift; run_session "$@" ;;
  __session) shift; session "$@" ;;
  __client) shift; client "$@" ;;
  *) usage; exit 2 ;;
esac
