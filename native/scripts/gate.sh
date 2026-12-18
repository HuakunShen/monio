#!/usr/bin/env bash
# Full native gate: fmt --check, clippy -D warnings, tests (--no-fail-fast) in two profiles with SEPARATE target dirs:
#   default   CARGO_TARGET_DIR=${MONIO_GATE_DIR}-default   (--workspace, no extra features)
#   featured  CARGO_TARGET_DIR=${MONIO_GATE_DIR}-feat      (--features record,trajectory,display,input-hook,input-inject)
# Before each test run it builds `monio` (client bin) and `monio-host` with the SAME feature set, so no test
# runs against a stale binary. Exits non-zero on any failure or on a monio-host process left over by this run.
# Env: MONIO_GATE_DIR (default /Volumes/Portable2TB/build/monio-gate), MONIO_GATE_TMPDIR (default /Users/hk/.xross-tmp),
#      MONIO_BUILD_DIR (default /Volumes/Portable2TB/build; used to find the Swift record helper).
set -o pipefail   # no -u: macOS bash 3.2 rejects empty array expansion under -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"   # native/
GATE="${MONIO_GATE_DIR:-/Volumes/Portable2TB/build/monio-gate}"
FEAT="record,trajectory,display,input-hook,input-inject"
export TMPDIR="${MONIO_GATE_TMPDIR:-/Users/hk/.xross-tmp}"
mkdir -p "$TMPDIR" || { echo "GATE FAIL: cannot create TMPDIR $TMPDIR"; exit 1; }
HELPER="${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift/debug/monio-record-helper"
if [ -z "${MONIO_RECORD_HELPER:-}" ] && [ -f "$HELPER" ]; then export MONIO_RECORD_HELPER="$HELPER"; fi
echo "gate: TMPDIR=$TMPDIR MONIO_RECORD_HELPER=${MONIO_RECORD_HELPER:-unset}"

fail=0
pre_hosts=$(pgrep -x monio-host || true)

step() { local name=$1; shift; echo "--- $name: $*"; if "$@"; then echo "    ok: $name"; else echo "    FAIL: $name"; fail=1; fi; }

cd "$ROOT" || exit 1
step "fmt" cargo fmt --all -- --check

run_profile() { # $1 = profile name, $2 = feature list ("" = default), $3.. = package selection
  local name=$1 feat=$2; shift 2
  local fargs=() ; [ -n "$feat" ] && fargs=(--features "$feat")
  export CARGO_TARGET_DIR="${GATE}-${name}"
  echo "=== profile $name (features: ${feat:-none}) target=$CARGO_TARGET_DIR"
  step "$name clippy" cargo clippy "$@" --all-targets "${fargs[@]}" -- -D warnings
  step "$name build host" cargo build -p monio-native-host --bin monio-host "${fargs[@]}"
  step "$name build cli" cargo build -p monio-native-client --bin monio "${fargs[@]}"
  step "$name test" cargo test "$@" --no-fail-fast "${fargs[@]}"
}

run_profile default "" --workspace
run_profile feat "$FEAT" -p monio-native-core -p monio-native-host -p monio-native-client

# Only ORPHANS (parent pid 1) that were not there before count as leaks: hosts that another session or lane
# started in the meantime have live parents. Allow a few seconds for a clean shutdown first.
sleep 5
post_hosts=""
for p in $(pgrep -x monio-host || true); do
  [ "$(ps -o ppid= -p "$p" 2>/dev/null | tr -d ' ')" = "1" ] && post_hosts="$post_hosts $p"
done
leaked=""
for p in $post_hosts; do case " $pre_hosts " in *" $p "*) ;; *) leaked="$leaked $p";; esac; done
if [ -n "$leaked" ]; then echo "FAIL: leaked monio-host pids:$leaked"; fail=1; else echo "ok: no leaked monio-host"; fi

if [ "$fail" = 0 ]; then echo "GATE PASS"; else echo "GATE FAIL"; fi
exit "$fail"
