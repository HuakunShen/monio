#!/usr/bin/env bash
# Test T1 harness (design 19 §9): process tree, read-only host answers, designated requirement, exit behaviour.
# The app is launched as a bare binary (never through `open`) and kept in a background job of THIS script,
# so the whole run is one foreground command. Evidence goes to $OUT (under BUILD_ROOT).
#
#   OWNER_GRANTED=1 ./scripts/run-t1.sh   additionally records the TCC attribution with `log show` and lets the app
#                                         make ONE capture request, but only if permissions.check already says
#                                         "granted". The owner grants Screen Recording by hand first (see README.md).
#                                         The lead runs this, not the automated worker.
set -uo pipefail

SAMPLE="$(cd "$(dirname "$0")/.." && pwd)"
BUILD_ROOT="${BUILD_ROOT:-/Volumes/Portable2TB/build/monio-s02}"
APP="${APP:-$BUILD_ROOT/EmbeddedHostDemo.app}"
EXE="$APP/Contents/MacOS/EmbeddedHostDemo"
TMP_BASE="${EMBED_TMP_BASE:-/Users/hk/.xross-tmp}"
STAMP="$(date +%Y%m%d-%H%M%S)"
OUT="$BUILD_ROOT/t1-$STAMP"
mkdir -p "$OUT"
export EMBED_TMP_BASE="$TMP_BASE"
export OWNER_GRANTED="${OWNER_GRANTED:-0}"
LOG="$OUT/t1.log"
say() { echo "$*" | tee -a "$LOG"; }
children_of() { ps -ax -o pid=,ppid=,command= | awk -v p="$1" '$2==p' ; }

say "== T1 run $STAMP  OWNER_GRANTED=$OWNER_GRANTED  app=$APP"
say "== designated requirement (codesign -d -r-)"
codesign -d -r- "$APP" 2>&1 | tee -a "$LOG"
say "== signature (codesign -dvv, app)"
codesign -dvv "$APP" 2>&1 | tee -a "$LOG"
for h in monio-host monio-capture-helper; do
  say "== signature ($h)"
  codesign -dvv "$APP/Contents/Helpers/$h" 2>&1 | grep -E "Identifier|Authority|TeamIdentifier|Signature" | tee -a "$LOG"
done

# --- A: launch, wait 3 s, process tree and answers
say "== A: launch the app binary directly"
"$EXE" > "$OUT/app-stdout.jsonl" 2> "$OUT/app-stderr.txt" &
APP_PID=$!
say "app pid=$APP_PID"
sleep 3
say "== process tree 3 s after launch"
ps -o pid,ppid,command -p "$APP_PID" | tee -a "$LOG"
HOST_PID="$(children_of "$APP_PID" | awk '/monio-host/ {print $1; exit}')"
say "host child pid=${HOST_PID:-none}"
[ -n "${HOST_PID:-}" ] && ps -o pid,ppid,command -p "$HOST_PID" | tee -a "$LOG"
HELPER_PID="$([ -n "${HOST_PID:-}" ] && children_of "$HOST_PID" | awk '/monio-capture-helper/ {print $1; exit}')"
say "helper child pid=${HELPER_PID:-none} (child of host)"
[ -n "${HELPER_PID:-}" ] && ps -o pid,ppid,command -p "$HELPER_PID" | tee -a "$LOG"
RT="$(ls -d "$TMP_BASE"/embed-"$APP_PID" 2>/dev/null | head -1)"
say "runtime dir=${RT:-missing}"
[ -n "${RT:-}" ] && ls -ld "$RT" | tee -a "$LOG"
say "== JSON lines from the app (stdout)"
cat "$OUT/app-stdout.jsonl" | tee -a "$LOG"

if [ "$OWNER_GRANTED" = "1" ]; then
  say "== owner-granted: TCC attribution (log show, last 5 min)"
  /usr/bin/log show --last 5m --style compact \
    --predicate 'eventMessage CONTAINS "one.monio" OR eventMessage CONTAINS "monio-host" OR eventMessage CONTAINS "monio-capture-helper" OR (process == "tccd" AND eventMessage CONTAINS "ScreenCapture")' \
    > "$OUT/tcc-log-show.txt" 2>&1
  wc -l "$OUT/tcc-log-show.txt" | tee -a "$LOG"
fi

# --- B: SIGTERM to the app must stop the host and remove the runtime dir
say "== B: kill -TERM app pid $APP_PID"
kill -TERM "$APP_PID"
wait "$APP_PID"; say "app exit status=$?"
if [ -n "${HOST_PID:-}" ]; then
  kill -0 "$HOST_PID" 2>/dev/null && say "host $HOST_PID STILL ALIVE after SIGTERM" || say "host $HOST_PID gone after SIGTERM (kill -0 fails)"
fi
[ -n "${RT:-}" ] && { [ -e "$RT" ] && say "runtime dir STILL PRESENT: $RT" || say "runtime dir removed: $RT"; }
say "== app stderr"
cat "$OUT/app-stderr.txt" | tee -a "$LOG"

# --- C: kill -9 of the app: does the host child survive as an orphan?
say "== C: relaunch, then kill -9 the app"
"$EXE" > "$OUT/app2-stdout.jsonl" 2> "$OUT/app2-stderr.txt" &
APP2_PID=$!
sleep 3
HOST2_PID="$(children_of "$APP2_PID" | awk '/monio-host/ {print $1; exit}')"
RT2="$(ls -d "$TMP_BASE"/embed-"$APP2_PID" 2>/dev/null | head -1)"
say "app2 pid=$APP2_PID host2 pid=${HOST2_PID:-none} runtime=${RT2:-none}"
kill -9 "$APP2_PID"; wait "$APP2_PID" 2>/dev/null; say "app2 killed with -9"
sleep 2
if [ -n "${HOST2_PID:-}" ] && kill -0 "$HOST2_PID" 2>/dev/null; then
  say "ORPHAN: host $HOST2_PID survived the app's death; ppid now: $(ps -o ppid= -p "$HOST2_PID" | tr -d ' ')"
  ps -o pid,ppid,command -p "$HOST2_PID" | tee -a "$LOG"
  kill -TERM "$HOST2_PID" 2>/dev/null   # clean up what this script started
  sleep 1
  kill -0 "$HOST2_PID" 2>/dev/null && say "orphan $HOST2_PID still alive after TERM" || say "orphan cleaned up by this script (TERM)"
else
  say "no orphan: host child is gone after kill -9 of the app"
fi
if [ -n "${RT2:-}" ] && [ -e "$RT2" ]; then
  say "runtime dir left behind by kill -9: $RT2 (removed by this script)"
  rm -rf "$RT2"
fi
say "== evidence dir: $OUT"
