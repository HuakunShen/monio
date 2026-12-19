#!/usr/bin/env bash
# Decoy and negative-control tests for native/scripts/linux-private-session.sh (LS-B; security review 08).
# Runs inside its own bubblewrap sandbox, where a fake owner desktop is built from decoy sockets: a listening
# socket per owner endpoint that logs every accept(). The harness then runs inside a second sandbox. Each check
# has a negative control that must fail when the protection is absent. Nothing here touches the owner's X11,
# Wayland, D-Bus, PipeWire or desktop: the decoys are only reachable inside the test sandbox.
# A control that passes without the protection is a failure of the test, not a pass.
# Usage: linux-private-session-test.sh   (creates the sandbox and re-enters itself with __inside)
set -euo pipefail
PATH=/usr/bin:/bin
SELF="$(cd "$(dirname "$0")" && pwd)/$(basename "$0")"
HARNESS="$(cd "$(dirname "$0")" && pwd)/linux-private-session.sh"

if [ "${1:-}" != __inside ]; then
  BASE="$(readlink -m -- "${MLP_BASE:-/media/hk/Data2/tmp}")"
  case "$BASE" in /media/hk/Data2/*) ;; *) echo "FAIL MLP_BASE must be under /media/hk/Data2/"; exit 1 ;; esac
  mkdir -p -- "$BASE"
  TP="$(mktemp -d "$BASE/mlpt.XXXXXX")"
  chmod 700 "$TP"
  mkdir -m 700 "$TP/base" "$TP/home"
  trap 'rm -rf -- "$TP"' EXIT
  rc=0
  timeout -k 10 "${MLP_TEST_TIMEOUT:-1500}" bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run \
    --tmpfs /home --bind "$TP" "$TP" --unshare-pid --as-pid-1 --unshare-net --unshare-ipc --unshare-uts \
    --die-with-parent --new-session -- \
    /usr/bin/env -i PATH=/usr/bin:/bin HOME="$TP/home" LANG=C.UTF-8 MLP_BASE="$TP/base" MLP_TEST_PRIV="$TP" \
    /usr/bin/bash "$SELF" __inside || rc=$?
  exit "$rc"
fi

TP="$MLP_TEST_PRIV"
# Marks this as the test's outer sandbox. The harness accepts its test-only binds only with this marker.
: > "$TP/outer-sandbox"
RUN_DIR="/run/user/$(id -u)"
PASSN=0
FAILN=0
declare -A DPID=()

pass() { echo "PASS $1"; PASSN=$((PASSN + 1)); }
fail() { echo "FAIL $1"; FAILN=$((FAILN + 1)); }

# Core dumps are handed to the host handler even with a zero limit; keep the sandbox from producing one.
ulimit -c 0 2> /dev/null || true

cat > "$TP/decoy.py" <<'PY'
import os, socket, sys
addr, log = sys.argv[1], sys.argv[2]
if addr.startswith('@'):
    bind = '\0' + addr[1:]
else:
    bind = addr
    if os.path.exists(addr):
        os.unlink(addr)
s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
s.bind(bind)
s.listen(16)
open(log + '.ready', 'w').close()
while True:
    c, _ = s.accept()
    with open(log, 'a') as f:
        f.write('accept\n')
    c.close()
PY

cat > "$TP/probe.py" <<'PY'
import socket, sys
for p in sys.argv[1:]:
    addr = '\0' + p[1:] if p.startswith('@') else p
    s = socket.socket(socket.AF_UNIX, socket.SOCK_STREAM)
    s.settimeout(2)
    try:
        s.connect(addr)
        r = 'CONNECTED'
    except OSError as e:
        r = 'REFUSED ' + type(e).__name__
    print(r, p, flush=True)
    s.close()
PY

start_decoy() {
  local name="$1" addr="$2" i
  rm -f -- "$TP/log.$name" "$TP/log.$name.ready"
  /usr/bin/python3 "$TP/decoy.py" "$addr" "$TP/log.$name" &
  DPID[$name]=$!
  for i in $(seq 1 100); do [ -e "$TP/log.$name.ready" ] && return 0; sleep 0.05; done
  fail "decoy $name did not start"
}

accepts() {
  if [ -f "$TP/log.$1" ]; then awk 'END { print NR + 0 }' "$TP/log.$1"; else echo 0; fi
}

reset_logs() {
  local n
  for n in wayland bus pipewire x0 x0abs x600 x601p sysbus x650; do : > "$TP/log.$n" 2>/dev/null || true; done
}

token_count() {
  local d pid kv n=0
  for d in /proc/[0-9]*; do
    pid="${d#/proc/}"
    [ "$pid" = "$$" ] && continue
    while IFS= read -r -d '' kv; do
      if [ "$kv" = "MLP_RUN_TOKEN=$1" ]; then n=$((n + 1)); break; fi
    done 2> /dev/null < "$d/environ" || true
  done
  echo "$n"
}

run_token() { grep -m1 '^run token: ' "$1" | cut -d' ' -f3; }

wait_for_token() {
  local out="$1" i
  for i in $(seq 1 150); do
    if grep -q '^run token: ' "$out" 2>/dev/null; then return 0; fi
    sleep 0.1
  done
  return 1
}

wait_exit() {
  local pid="$1" limit="$2" i
  for i in $(seq 1 $((limit * 10))); do
    kill -0 "$pid" 2>/dev/null || return 0
    sleep 0.1
  done
  return 1
}

PROBE_PATHS=("$RUN_DIR/wayland-0" "$RUN_DIR/bus" "$RUN_DIR/pipewire-0" "/tmp/.X11-unix/X0" "@/tmp/.X11-unix/X0" "/tmp/.X11-unix/X600" "/run/dbus/system_bus_socket")

mkdir -p /run/user
mkdir -m 700 "$RUN_DIR"
mkdir -m 1777 /tmp/.X11-unix
mkdir -m 755 /run/dbus
echo "decoy owner desktop: $RUN_DIR, /run/dbus and /tmp/.X11-unix, inside the test sandbox only"
start_decoy wayland "$RUN_DIR/wayland-0"
start_decoy bus "$RUN_DIR/bus"
start_decoy pipewire "$RUN_DIR/pipewire-0"
start_decoy x0 "/tmp/.X11-unix/X0"
start_decoy x0abs "@/tmp/.X11-unix/X0"
start_decoy x600 "/tmp/.X11-unix/X600"
start_decoy sysbus "/run/dbus/system_bus_socket"
: > /tmp/.X0-lock
: > /tmp/.X600-lock

# D0. Positive control: the decoys are reachable from the test (they are real, listening sockets).
/usr/bin/python3 "$TP/probe.py" "${PROBE_PATHS[@]}" > "$TP/d0.out"
sleep 0.5
if [ "$(accepts wayland)" = 1 ] && [ "$(accepts bus)" = 1 ] && [ "$(accepts x0)" = 1 ] && \
   [ "$(accepts x600)" = 1 ] && [ "$(accepts sysbus)" = 1 ]; then
  pass "D0 control: the decoys accept connections from inside the test sandbox"
else
  fail "D0 control: decoys do not accept (wayland=$(accepts wayland) bus=$(accepts bus) x0=$(accepts x0) sysbus=$(accepts sysbus))"
fi
reset_logs

# D1. Default run: the harness starts (Xvfb and run finished are printed), and every owner endpoint is refused.
# /tmp/.X11-unix/X600 is not probed: inside the harness that path is the harness's own display (its /tmp is private).
D1_PATHS=("$RUN_DIR/wayland-0" "$RUN_DIR/bus" "$RUN_DIR/pipewire-0" "/tmp/.X11-unix/X0" "@/tmp/.X11-unix/X0" "/run/dbus/system_bus_socket")
"$HARNESS" run -- /usr/bin/python3 "$TP/probe.py" "${D1_PATHS[@]}" > "$TP/d1.out" 2>&1 && d1rc=0 || d1rc=$?
sleep 0.5
d1refused="$(grep -c '^REFUSED' "$TP/d1.out" || true)"
if [ "$d1rc" = 0 ] && grep -q '^PASS Xvfb on :6' "$TP/d1.out" && grep -q '^PASS run finished' "$TP/d1.out" && \
   [ "$d1refused" = "${#D1_PATHS[@]}" ] && \
   [ "$(accepts wayland)$(accepts bus)$(accepts pipewire)$(accepts x0)$(accepts x0abs)$(accepts x600)$(accepts sysbus)" = 0000000 ]; then
  pass "D1 default run: harness ran, all $d1refused owner endpoints refused, no decoy accepted"
else
  fail "D1 default run: rc=$d1rc refused=$d1refused, accepts wayland=$(accepts wayland) bus=$(accepts bus) x0=$(accepts x0) sysbus=$(accepts sysbus)"
  cat "$TP/d1.out"
fi
reset_logs

# D1b. GTK 4 client (zenity) under the default run: no connection to the decoy Wayland, bus, PipeWire, X or system bus.
if command -v zenity > /dev/null; then
  # zenity exits 5 on its own timeout only after it has opened its window; a failed display gives 1.
  MLP_TIMEOUT=90 "$HARNESS" run -- zenity --info --timeout=2 --text=probe > "$TP/d1b.out" 2>&1 && d1brc=0 || d1brc=$?
  sleep 0.5
  if [ "$d1brc" = 5 ] && grep -q '^PASS Xvfb on :6' "$TP/d1b.out" && \
     [ "$(accepts wayland)$(accepts bus)$(accepts pipewire)$(accepts x0)$(accepts x0abs)$(accepts sysbus)" = 000000 ]; then
    pass "D1b GTK4 zenity under the default run: harness ran, 0 accepts on decoy Wayland, bus, PipeWire, X0, system bus"
  else
    fail "D1b GTK4 zenity: harness started=$(grep -c '^PASS Xvfb on :6' "$TP/d1b.out" || true) wayland=$(accepts wayland) bus=$(accepts bus) x0=$(accepts x0) sysbus=$(accepts sysbus)"
  fi
else
  fail "D1b zenity not installed; GTK4 check not run"
fi
reset_logs

# D2. Negative control: when the sandbox does expose the owner's runtime dir, the decoy sees the connection.
MLP_TEST_DECOY=1 MLP_TEST_EXTRA_BIND="$RUN_DIR" "$HARNESS" run -- /usr/bin/python3 "$TP/probe.py" "$RUN_DIR/wayland-0" \
  > "$TP/d2.out" 2>&1 || true
sleep 0.5
if [ "$(accepts wayland)" -ge 1 ] && grep -q '^CONNECTED' "$TP/d2.out"; then
  pass "D2 negative control: an exposed decoy is reached and logged (detector works)"
else
  fail "D2 negative control: the detector missed an exposed decoy (wayland=$(accepts wayland))"
fi
reset_logs

# D3. Existing X displays are not touched: decoy 0 and 600 keep their socket and lock, the harness takes 601.
X0_INODE="$(stat -c %i /tmp/.X11-unix/X0)"
X600_INODE="$(stat -c %i /tmp/.X11-unix/X600)"
X0LOCK="$(cat /tmp/.X0-lock 2>/dev/null || true)"
MLP_TEST_DECOY=1 MLP_TEST_EXTRA_BIND=/tmp "$HARNESS" run -- /bin/sh -c 'echo SESSION_OK' > "$TP/d3.out" 2>&1 && d3rc=0 || d3rc=$?
sleep 0.3
if [ "$d3rc" = 0 ] && grep -q '^PASS Xvfb on :601 ' "$TP/d3.out" && grep -q 'SESSION_OK' "$TP/d3.out"; then
  pass "D3 run with decoys on 0 and 600: harness took :601"
else
  fail "D3 run with decoys: rc=$d3rc"; cat "$TP/d3.out"
fi
if [ -S /tmp/.X11-unix/X0 ] && [ "$(stat -c %i /tmp/.X11-unix/X0)" = "$X0_INODE" ] && \
   [ -S /tmp/.X11-unix/X600 ] && [ "$(stat -c %i /tmp/.X11-unix/X600)" = "$X600_INODE" ] && \
   [ "$(cat /tmp/.X0-lock 2>/dev/null || true)" = "$X0LOCK" ] && [ -e /tmp/.X600-lock ]; then
  pass "D3 existing X0 and X600 sockets and locks are unchanged after the run"
else
  fail "D3 existing X sockets or locks changed"
fi
reset_logs
/usr/bin/python3 "$TP/probe.py" /tmp/.X11-unix/X0 /tmp/.X11-unix/X600 > /dev/null
sleep 0.3
if [ "$(accepts x0)" = 1 ] && [ "$(accepts x600)" = 1 ]; then pass "D3 decoys 0 and 600 still listen after the run"; else fail "D3 decoys stopped listening (x0=$(accepts x0) x600=$(accepts x600))"; fi
[ ! -e /tmp/.X11-unix/X601 ] && [ ! -e /tmp/.X601-lock ] && pass "D3 display 601 socket and lock removed after the run" || fail "D3 display 601 left behind"
reset_logs

# D3b. A path socket with no lock and no abstract twin (the case -displayfd would replace) blocks its number.
rm -f -- /tmp/.X601-lock /tmp/.X11-unix/X601
start_decoy x601p "/tmp/.X11-unix/X601"
[ ! -e /tmp/.X601-lock ] || fail "D3b setup: lock present"
X601_INODE="$(stat -c %i /tmp/.X11-unix/X601)"
MLP_TEST_DECOY=1 MLP_TEST_EXTRA_BIND=/tmp "$HARNESS" run -- /bin/sh -c 'echo SESSION_OK' > "$TP/d3b.out" 2>&1 && d3brc=0 || d3brc=$?
sleep 0.3
if [ "$d3brc" = 0 ] && grep -q '^PASS Xvfb on :602 ' "$TP/d3b.out" && grep -q SESSION_OK "$TP/d3b.out" && \
   [ -S /tmp/.X11-unix/X601 ] && [ "$(stat -c %i /tmp/.X11-unix/X601)" = "$X601_INODE" ]; then
  pass "D3b path-only socket on 601 blocks it: harness took :602 and left the socket inode unchanged"
else
  fail "D3b path-only socket: rc=$d3brc"; cat "$TP/d3b.out"
fi
/usr/bin/python3 "$TP/probe.py" /tmp/.X11-unix/X601 > /dev/null
sleep 0.3
if [ "$(accepts x601p)" = 1 ]; then pass "D3b decoy on 601 still listens after the run"; else fail "D3b decoy on 601 stopped listening"; fi
kill -KILL "${DPID[x601p]}" 2>/dev/null || true
wait "${DPID[x601p]}" 2>/dev/null || true
rm -f -- /tmp/.X11-unix/X601
reset_logs

# D4. Negative control: the bare -displayfd start that the harness avoids does unlink the live X0 socket.
kill -KILL "${DPID[x0abs]}" 2>/dev/null || true
wait "${DPID[x0abs]}" 2>/dev/null || true
X0_INODE="$(stat -c %i /tmp/.X11-unix/X0)"
/usr/bin/Xvfb -displayfd 3 -nolisten tcp -extension GLX -screen 0 640x480x8 3> "$TP/d4.fd" > "$TP/d4.log" 2>&1 &
D4PID=$!
for i in $(seq 1 50); do [ -s "$TP/d4.fd" ] && break; sleep 0.1; done
sleep 0.5
if [ ! -e /tmp/.X11-unix/X0 ] || [ "$(stat -c %i /tmp/.X11-unix/X0)" != "$X0_INODE" ]; then
  pass "D4 negative control: bare -displayfd replaces the live X0 socket (the hazard is real, so D3 matters)"
else
  fail "D4 negative control: bare -displayfd left X0 intact; the hazard was not reproduced"
fi
kill -KILL "$D4PID" 2>/dev/null || true
wait "$D4PID" 2>/dev/null || true
rm -f /tmp/.X11-unix/X0 /tmp/.X0-lock

# D5. Timeout: a command with background children is stopped and leaves no process behind.
MLP_TIMEOUT=3 "$HARNESS" run -- /bin/sh -c 'sleep 60 & sleep 60' > "$TP/d5.out" 2>&1 &
D5PID=$!
wait_for_token "$TP/d5.out" || fail "D5 harness did not start"
TOK="$(run_token "$TP/d5.out")"
sleep 2
if [ "$(token_count "$TOK")" -ge 2 ]; then pass "D5 control: the children run inside the session and carry the run token"; else fail "D5 control: children not visible"; fi
if wait_exit "$D5PID" 30; then wait "$D5PID" && d5rc=0 || d5rc=$?; else kill -KILL "$D5PID" 2>/dev/null || true; d5rc=-1; fi
[ "$d5rc" = 124 ] && pass "D5 timeout: harness exit 124" || fail "D5 timeout: exit $d5rc"
grep -q 'FAIL timeout after 3 s' "$TP/d5.out" && pass "D5 timeout is reported as FAIL" || fail "D5 timeout not reported"
[ "$(token_count "$TOK")" = 0 ] && pass "D5 no process left after the timeout" || fail "D5 processes left after the timeout: $(token_count "$TOK")"

# D6. Normal exit with a background child: the child is stopped.
"$HARNESS" run -- /bin/sh -c 'sleep 60 & exit 0' > "$TP/d6.out" 2>&1 && d6rc=0 || d6rc=$?
TOK="$(run_token "$TP/d6.out")"
[ "$d6rc" = 0 ] && [ "$(token_count "$TOK")" = 0 ] && pass "D6 normal exit with a background child: rc 0, no process left" || fail "D6: rc=$d6rc left=$(token_count "$TOK")"

# D6b. A child that leaves its process group and session (setsid) is stopped too.
"$HARNESS" run -- /bin/sh -c 'setsid -f sleep 60; exit 0' > "$TP/d6b.out" 2>&1 && d6brc=0 || d6brc=$?
TOK="$(run_token "$TP/d6b.out")"
sleep 0.5
[ "$d6brc" = 0 ] && [ "$(token_count "$TOK")" = 0 ] && pass "D6b setsid child: rc 0, no process left" || fail "D6b setsid child: rc=$d6brc left=$(token_count "$TOK")"

# D7. Signals to the harness: TERM, HUP and INT stop the session within seconds and leave no process.
# env --default-signal resets SIGINT for the harness: a background job of a non-interactive shell inherits it ignored.
for sig in TERM HUP INT; do
  env --default-signal=INT,HUP,TERM,QUIT "$HARNESS" run -- /bin/sleep 60 > "$TP/d7-$sig.out" 2>&1 &
  HPID=$!
  wait_for_token "$TP/d7-$sig.out" || { fail "D7 $sig: harness did not start"; continue; }
  TOK="$(run_token "$TP/d7-$sig.out")"
  kill -s "$sig" "$HPID"
  if wait_exit "$HPID" 15; then
    pass "D7 SIG$sig: harness exited within 15 s"
  else
    fail "D7 SIG$sig: harness still running after 15 s"; kill -KILL "$HPID" 2>/dev/null || true
  fi
  wait "$HPID" 2>/dev/null || true
  sleep 0.5
  [ "$(token_count "$TOK")" = 0 ] && pass "D7 SIG$sig: no process left" || fail "D7 SIG$sig: processes left $(token_count "$TOK")"
done

# D8. SIGKILL to the harness: the sandbox and its processes are removed by bwrap --die-with-parent and pdeathsig.
"$HARNESS" run -- /bin/sleep 60 > "$TP/d8.out" 2>&1 &
HPID=$!
wait_for_token "$TP/d8.out" || fail "D8 harness did not start"
TOK="$(run_token "$TP/d8.out")"
sleep 1
kill -KILL "$HPID" 2>/dev/null || true
wait "$HPID" 2>/dev/null || true
sleep 3
[ "$(token_count "$TOK")" = 0 ] && pass "D8 SIGKILL: no process left (sandbox torn down)" || fail "D8 SIGKILL: processes left $(token_count "$TOK")"
D8DIR="$(grep -m1 '^private dir: ' "$TP/d8.out" | cut -d' ' -f3- || true)"
if [ -n "$D8DIR" ] && [ -d "$D8DIR" ]; then rm -rf -- "$D8DIR"; echo "NOTE D8 temp dir left by SIGKILL, removed by the test: $D8DIR"; fi

# D9. Negative control for the process check: a process that carries a token is found.
env MLP_RUN_TOKEN=neg-test /bin/sleep 60 &
NEGPID=$!
sleep 0.5
[ "$(token_count neg-test)" = 1 ] && pass "D9 negative control: a leftover process with the token is detected" || fail "D9 negative control: detector missed the process"
kill -KILL "$NEGPID" 2>/dev/null || true
wait "$NEGPID" 2>/dev/null || true

# D10. Descriptors inherited by the harness are closed before the command starts.
exec 9> "$TP/fd9"
"$HARNESS" run -- /bin/sh -c 'ls /proc/$$/fd' > "$TP/d10.out" 2>&1 || true
exec 9>&-
if grep -q '^PASS run finished' "$TP/d10.out" && ! grep -qx '9' "$TP/d10.out"; then pass "D10 inherited fd 9 is closed before the command"; else fail "D10 inherited fd 9 reached the command or the run did not finish"; fi
grep -qx '1' "$TP/d10.out" && pass "D10 control: stdout is still open for the command" || fail "D10 control: stdout missing"

# D10b. The run token and the caller's PATH reach the command (review 13, N-CD-4 and N-CD-7). The token is then
# visible to the on_exit scan; the PATH is the caller's, which the header now says.
MARK_PATH="/usr/bin:/bin:/mlp-path-marker"
env PATH="$MARK_PATH" "$HARNESS" run -- /bin/sh -c 'echo CMD_TOKEN=$MLP_RUN_TOKEN; echo CMD_PATH=$PATH' > "$TP/d10b.out" 2>&1 || true
CMDTOK="$(grep -m1 '^CMD_TOKEN=' "$TP/d10b.out" | cut -d= -f2)"
RUNTOK="$(run_token "$TP/d10b.out")"
if [ -n "$CMDTOK" ] && [ "$CMDTOK" = "$RUNTOK" ]; then pass "D10b the run token reaches the command"; else fail "D10b command token '$CMDTOK' does not match run token '$RUNTOK'"; fi
grep -qxF "CMD_PATH=$MARK_PATH" "$TP/d10b.out" && pass "D10b the command gets the caller's PATH" || fail "D10b command PATH differs from the caller's"

# D11. Rejected inputs: outside Data2, test-only binds without the decoy flag or without the outer-sandbox marker,
# binds other than /tmp and the runtime dir, and an invalid base in selftest (review 13, N-CD-6).
MLP_BASE=/tmp/mlp-reject "$HARNESS" run -- /bin/true > "$TP/d11a.out" 2>&1 && fail "D11 MLP_BASE outside Data2 accepted" || grep -q 'MLP_BASE must be under' "$TP/d11a.out" && pass "D11 MLP_BASE outside Data2 refused"
MLP_BASE=/tmp/mlp-reject "$HARNESS" selftest > "$TP/d11s.out" 2>&1 && fail "D11 selftest accepted MLP_BASE outside Data2" || grep -q 'MLP_BASE must be under' "$TP/d11s.out" && pass "D11 selftest validates MLP_BASE too"
MLP_TEST_EXTRA_BIND=/tmp "$HARNESS" run -- /bin/true > "$TP/d11b.out" 2>&1 && fail "D11 test bind without decoy flag accepted" || grep -q 'needs MLP_TEST_DECOY=1' "$TP/d11b.out" && pass "D11 test bind without decoy flag refused"
MLP_TEST_DECOY=1 MLP_TEST_EXTRA_BIND=/tmp MLP_TEST_PRIV="$TP/no-marker" "$HARNESS" run -- /bin/true > "$TP/d11c.out" 2>&1 && fail "D11 test bind without outer-sandbox marker accepted" || grep -q 'outer-sandbox' "$TP/d11c.out" && pass "D11 test bind without the outer-sandbox marker refused"
MLP_TEST_DECOY=1 MLP_TEST_EXTRA_BIND=/home "$HARNESS" run -- /bin/true > "$TP/d11d.out" 2>&1 && fail "D11 bind of /home accepted" || grep -q 'may only name' "$TP/d11d.out" && pass "D11 bind of /home refused"

# D11e. Control for the /home mask and the /var/snap mask (review 13, N-CD-1): the outer sandbox lists /var/snap
# (a control only when the host has entries there), the session does not.
OUTER_SNAP="$(ls -A /var/snap 2>/dev/null | wc -l)"
"$HARNESS" run -- /bin/sh -c 'echo SNAP=$(ls -A /var/snap 2>/dev/null | wc -l); echo HOMEN=$(ls -A /home 2>/dev/null | wc -l)' > "$TP/d11e.out" 2>&1 || true
if [ "$OUTER_SNAP" -ge 1 ]; then
  if grep -qx 'SNAP=0' "$TP/d11e.out" && grep -qx 'HOMEN=0' "$TP/d11e.out"; then pass "D11e /var/snap and /home are empty inside the session (outer sandbox lists $OUTER_SNAP entries in /var/snap)"; else fail "D11e /var/snap or /home visible inside the session"; fi
else
  fail "D11e control: no entries in /var/snap on this host, so the mask is not shown"
fi

# D12. No input device node inside the session. Control: a plain bwrap that binds a stand-in node is seen by the probe.
"$HARNESS" run -- /bin/sh -c 'for p in /dev/uinput /dev/input /dev/input/event0; do [ -e "$p" ] && echo "VISIBLE $p"; done; echo DEV_CHECK_DONE' > "$TP/d12.out" 2>&1 || true
if grep -q '^DEV_CHECK_DONE' "$TP/d12.out" && ! grep -q '^VISIBLE' "$TP/d12.out" && grep -q '^PASS run finished' "$TP/d12.out"; then
  pass "D12 session has no /dev/uinput or /dev/input node"
else
  fail "D12 session exposes an input node or the check did not run"; cat "$TP/d12.out"
fi
mkdir -p "$TP/fakedev" && : > "$TP/fakedev/uinput"
if bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --bind "$TP/fakedev/uinput" /dev/uinput -- \
     /bin/sh -c '[ -e /dev/uinput ] && echo VISIBLE /dev/uinput || echo HIDDEN' 2>/dev/null | grep -q '^VISIBLE /dev/uinput'; then
  pass "D12 control: a bound stand-in /dev/uinput is seen by the same probe"
else
  fail "D12 control: the probe did not see a bound stand-in node"
fi

# D13. The X server refuses a client without the private cookie. Control: an X server without -auth accepts it.
/usr/bin/Xvfb :650 -nolisten tcp -extension GLX -screen 0 640x480x8 > "$TP/x650.log" 2>&1 &
DPID[x650]=$!
for i in $(seq 1 50); do [ -S /tmp/.X11-unix/X650 ] && break; sleep 0.1; done
if XAUTHORITY=/nonexistent DISPLAY=:650 xdpyinfo > /dev/null 2>&1; then pass "D13 control: a server without -auth accepts a client with no cookie"; else fail "D13 control: server without -auth refused the client"; fi
kill -KILL "${DPID[x650]}" 2>/dev/null || true
wait "${DPID[x650]}" 2>/dev/null || true
"$HARNESS" run -- /bin/sh -c 'XAUTHORITY=/nonexistent xdpyinfo -display "$DISPLAY" > /dev/null 2>&1 && echo NOCOOKIE_ACCEPTED || echo NOCOOKIE_REFUSED; xdpyinfo -display "$DISPLAY" > /dev/null 2>&1 && echo COOKIE_OK || echo COOKIE_FAIL' > "$TP/d13.out" 2>&1 || true
if grep -q '^NOCOOKIE_REFUSED' "$TP/d13.out" && grep -q '^COOKIE_OK' "$TP/d13.out"; then
  pass "D13 session X server refuses a client without the cookie and accepts the private cookie"
else
  fail "D13 session X authorisation: $(tr '\n' ' ' < "$TP/d13.out")"
fi

# D14. The private bus has no activatable services. Control: a default session bus lists some.
# Counts the names a bus could start, leaving out org.freedesktop.DBus, which every bus lists for itself.
CTL_ACT="$(dbus-run-session -- /usr/bin/dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListActivatableNames 2>/dev/null | grep 'string "' | grep -cv 'string "org.freedesktop.DBus"' || true)"
if [ "${CTL_ACT:-0}" -ge 1 ]; then pass "D14 control: a default session bus lists $CTL_ACT activatable services"; else fail "D14 control: default bus lists none (test cannot show the private bus is empty)"; fi
"$HARNESS" run -- /bin/sh -c 'dbus-send --session --print-reply --dest=org.freedesktop.DBus /org/freedesktop/DBus org.freedesktop.DBus.ListActivatableNames 2>/dev/null | grep "string \"" | grep -cv "string \"org.freedesktop.DBus\"" || true; echo ACT_DONE' > "$TP/d14.out" 2>&1 || true
if grep -q '^ACT_DONE' "$TP/d14.out" && [ "$(grep -c '^[0-9]' "$TP/d14.out" || true)" = 1 ] && grep -qx '0' "$TP/d14.out"; then
  pass "D14 private bus lists no activatable services"
else
  fail "D14 private bus activatable services: $(tr '\n' ' ' < "$TP/d14.out")"
fi

# D15. The owner's system bus is not reachable. Control: a plain bwrap that binds the decoy system bus reaches it.
bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run --bind /run/dbus /run/dbus --new-session -- \
  /usr/bin/python3 "$TP/probe.py" /run/dbus/system_bus_socket > "$TP/d15c.out" 2>&1 || true
sleep 0.3
if grep -q '^CONNECTED' "$TP/d15c.out" && [ "$(accepts sysbus)" -ge 1 ]; then pass "D15 control: a bound decoy system bus is reached and logged"; else fail "D15 control: decoy system bus not reached"; fi
reset_logs
"$HARNESS" run -- /usr/bin/python3 "$TP/probe.py" /run/dbus/system_bus_socket > "$TP/d15.out" 2>&1 || true
sleep 0.3
if grep -q '^REFUSED' "$TP/d15.out" && [ "$(accepts sysbus)" = 0 ]; then pass "D15 system bus socket is refused inside the session"; else fail "D15 system bus reachable: $(cat "$TP/d15.out" | tr '\n' ' ') accepts=$(accepts sysbus)"; fi
reset_logs

# D16. Internal modes refuse outside the harness pid namespace (review 13, N-MF-1). This test sandbox runs with
# --as-pid-1, so its pid 1 is the test shell, not bwrap: a direct call here must be refused, and must not touch the
# bystander process or the decoy bus that the call is pointed at.
mkdir -p "$TP/fakepriv/rt" && chmod 700 "$TP/fakepriv" "$TP/fakepriv/rt" && : > "$TP/fakepriv/session.ok"
sleep 300 &
BYSTANDER=$!
reset_logs
"$HARNESS" __session "$TP/fakepriv" "$TP/fakepriv/rt" -- /bin/true > "$TP/d16a.out" 2>&1 && d16a=0 || d16a=$?
MLP_IN_SANDBOX=1 "$HARNESS" __session "$TP/fakepriv" "$TP/fakepriv/rt" -- /bin/true > "$TP/d16b.out" 2>&1 && d16b=0 || d16b=$?
DBUS_SESSION_BUS_ADDRESS="unix:path=$RUN_DIR/bus" DISPLAY=:0 "$HARNESS" __client "$TP/fakepriv" "$TP/fakepriv/rt" :0 -- /bin/true > "$TP/d16c.out" 2>&1 && d16c=0 || d16c=$?
sleep 0.3
if [ "$d16a" != 0 ] && grep -q 'not in the harness pid namespace' "$TP/d16a.out"; then pass "D16 session refuses a direct call outside the harness pid namespace"; else fail "D16 session direct call not refused: $(tr '\n' ' ' < "$TP/d16a.out")"; fi
if [ "$d16b" != 0 ] && grep -q 'not in the harness pid namespace' "$TP/d16b.out"; then pass "D16 session refuses a direct call with MLP_IN_SANDBOX=1 outside the namespace"; else fail "D16 session direct call with MLP_IN_SANDBOX=1 not refused"; fi
if [ "$d16c" != 0 ] && grep -q 'not in the harness pid namespace' "$TP/d16c.out" && [ "$(accepts bus)" = 0 ]; then pass "D16 client refuses a direct call and does not contact the bus it was given"; else fail "D16 client direct call: rc=$d16c bus accepts=$(accepts bus)"; fi
if kill -0 "$BYSTANDER" 2> /dev/null; then pass "D16 bystander process survives the direct calls"; else fail "D16 bystander process was killed"; fi
# Controls: inside a sandbox whose pid 1 is bwrap (as `run` makes), the same calls pass the pid check and fail later.
bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run --bind "$TP" "$TP" --unshare-pid --unshare-net \
  --unshare-ipc --unshare-uts --die-with-parent --new-session -- /usr/bin/env -i PATH=/usr/bin:/bin MLP_IN_SANDBOX=1 \
  MLP_BASE="$TP/base" "$HARNESS" __session "$TP/fakepriv" "$TP/fakepriv/rt" -- /bin/true > "$TP/d16ca.out" 2>&1 || true
bwrap --ro-bind / / --dev /dev --proc /proc --tmpfs /tmp --tmpfs /run --bind "$TP" "$TP" --unshare-pid --unshare-net \
  --unshare-ipc --unshare-uts --die-with-parent --new-session -- /usr/bin/env -i PATH=/usr/bin:/bin \
  DBUS_SESSION_BUS_ADDRESS="unix:path=$RUN_DIR/bus" DISPLAY=:0 "$HARNESS" __client "$TP/fakepriv" "$TP/fakepriv/rt" :0 -- /bin/true > "$TP/d16cc.out" 2>&1 || true
if grep -q 'guard refused the runtime dir' "$TP/d16ca.out" && ! grep -q 'not in the harness pid namespace' "$TP/d16ca.out"; then pass "D16 control: a session call under a bwrap pid 1 passes the pid check and stops at the later guard"; else fail "D16 control: session call under bwrap pid 1: $(tr '\n' ' ' < "$TP/d16ca.out")"; fi
if grep -q 'session environment is not private' "$TP/d16cc.out" && ! grep -q 'not in the harness pid namespace' "$TP/d16cc.out"; then pass "D16 control: a client call under a bwrap pid 1 passes the pid check and stops at the environment check"; else fail "D16 control: client call under bwrap pid 1: $(tr '\n' ' ' < "$TP/d16cc.out")"; fi
kill -KILL "$BYSTANDER" 2> /dev/null || true
wait "$BYSTANDER" 2> /dev/null || true

for name in "${!DPID[@]}"; do kill -KILL "${DPID[$name]}" 2>/dev/null || true; done
echo "SUMMARY: $PASSN PASS, $FAILN FAIL"
[ "$FAILN" = 0 ]
