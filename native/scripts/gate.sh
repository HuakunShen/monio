#!/usr/bin/env bash
# Full native gate: fmt --check, clippy -D warnings, tests (--no-fail-fast) in two profiles with SEPARATE target dirs:
#   default   CARGO_TARGET_DIR=${MONIO_GATE_DIR}-default   (--workspace, no extra features)
#   featured  CARGO_TARGET_DIR=${MONIO_GATE_DIR}-feat      (--features record,trajectory,display,input-hook,input-inject,menu,cursor,encode,scroll-capture,obs)
# Before each test run it builds `monio` (client bin) and `monio-host` with the SAME feature set, so no test
# runs against a stale binary. After the default build it runs the TypeScript client tests and (on macOS) runs
# Swift MonioHostClientTests + MonioHostHandleTests against the default `monio-host`, builds `monio-record-helper`
# and `monio-encode-helper` into $MONIO_SWIFT_BUILD for the featured Rust suite, and then runs Studio/manifest/helper
# Swift tests against the featured `monio-host`. Exits non-zero on any failure or on a monio-host process left over.
# Env: MONIO_GATE_DIR (default /Volumes/Portable2TB/build/monio-gate), MONIO_GATE_TMPDIR (default /Users/hk/.xross-tmp),
#      MONIO_BUILD_DIR (default /Volumes/Portable2TB/build; used for Swift scratch path),
#      MONIO_SWIFT_BUILD (default ${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift).
set -o pipefail   # no -u: macOS bash 3.2 rejects empty array expansion under -u
ROOT="$(cd "$(dirname "$0")/.." && pwd)"   # native/
REPO="$(cd "$ROOT/.." && pwd)"             # repo root
GATE="${MONIO_GATE_DIR:-/Volumes/Portable2TB/build/monio-gate}"
FEAT="record,trajectory,display,input-hook,input-inject,menu,cursor,encode,scroll-capture,obs"
export TMPDIR="${MONIO_GATE_TMPDIR:-/Users/hk/.xross-tmp}"
mkdir -p "$TMPDIR" || { echo "GATE FAIL: cannot create TMPDIR $TMPDIR"; exit 1; }
SWIFT_BUILD="${MONIO_SWIFT_BUILD:-${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift}"
HELPER="$SWIFT_BUILD/debug/monio-record-helper"
ENCODE_HELPER="$SWIFT_BUILD/debug/monio-encode-helper"
echo "gate: TMPDIR=$TMPDIR SWIFT_BUILD=$SWIFT_BUILD"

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
DEFAULT_HOST="${GATE}-default/debug/monio-host"
if command -v node >/dev/null 2>&1; then
  step "ts test" bash -c 'cd "$1/bindings/ts" && MONIO_HOST_BIN="$2" TMPDIR="$3" node --test test/*.test.ts' _ "$REPO" "$DEFAULT_HOST" "$TMPDIR"
fi
if [ "$(uname -s)" = "Darwin" ] && command -v swift >/dev/null 2>&1; then
  step "swift host tests" env MONIO_HOST_BIN="$DEFAULT_HOST" TMPDIR="$TMPDIR" \
    swift test --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --filter "MonioHostClientTests|MonioHostHandleTests"
  if [ -z "${MONIO_RECORD_HELPER:-}" ]; then
    step "swift build record helper" swift build --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --product monio-record-helper
    if [ -f "$HELPER" ]; then export MONIO_RECORD_HELPER="$HELPER"; fi
  fi
  if [ -z "${MONIO_ENCODE_HELPER:-}" ]; then
    step "swift build encode helper" swift build --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --product monio-encode-helper
    if [ -f "$ENCODE_HELPER" ]; then export MONIO_ENCODE_HELPER="$ENCODE_HELPER"; fi
  fi
  step "swift build cursor helper" swift build --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --product monio-cursor-helper
  step "swift build scroll helper" swift build --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --product monio-scroll-helper
  step "swift build window manage helper" swift build --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" --product monio-window-manage-helper
fi
echo "gate: MONIO_RECORD_HELPER=${MONIO_RECORD_HELPER:-unset} MONIO_ENCODE_HELPER=${MONIO_ENCODE_HELPER:-unset}"

run_profile feat "$FEAT" -p monio-native-core -p monio-native-host -p monio-native-client
FEAT_HOST="${GATE}-feat/debug/monio-host"
if [ "$(uname -s)" = "Darwin" ] && command -v swift >/dev/null 2>&1; then
  step "swift snapshot connKey test" bash -c '
    out=$(env MONIO_HOST_BIN="$1" TMPDIR="$2" swift test --package-path "$3/swift" --scratch-path "$4" \
      --filter "MonioHostClientTests/testDisplaySnapshotV1AndCGImage" 2>&1)
    rc=$?
    printf "%s\n" "$out"
    [ "$rc" -eq 0 ] || exit "$rc"
    printf "%s\n" "$out" | grep -q "Executed 1 test" || { echo "gate: snapshot test did not run" >&2; exit 1; }
    ! printf "%s\n" "$out" | grep -q "Test skipped" || { echo "gate: snapshot test was skipped" >&2; exit 1; }
  ' _ "$FEAT_HOST" "$TMPDIR" "$REPO" "$SWIFT_BUILD"
  step "swift studio & helper tests" env MONIO_HOST_BIN="$FEAT_HOST" TMPDIR="$TMPDIR" \
    swift test --package-path "$REPO/swift" --scratch-path "$SWIFT_BUILD" \
    --filter "MonioStudioTests|MonioRecordManifestTests|MonioRecorderTests|MonioMenuHelperTests|MonioEncodeHelperTests|MonioCursorHelperTests|MonioScrollHelperTests|MonioWindowManageHelperTests|MonioDisplayHelperTests"
fi

# Release foreground gate CLI refusal probes (Item 547 B4-2): separate target dir so debug profiles stay intact.
run_release_fg_probes() {
  export CARGO_TARGET_DIR="${GATE}-release"
  echo "=== release foreground gate probes target=$CARGO_TARGET_DIR"
  step "release build host+cli" cargo build --release -p monio-native-host --bin monio-host -p monio-native-client --bin monio
  local rel_host="${GATE}-release/release/monio-host"
  local rel_cli="${GATE}-release/release/monio"
  local probe_rt
  probe_rt="$(mktemp -d "${TMPDIR}/monio-rel-fg-XXXXXX")" || { echo "    FAIL: mktemp probe_rt"; fail=1; return; }
  step "release host --grant input.control.foreground exits 2" bash -c '
    err=$("$1" --synthetic --grant input.control.foreground 2>&1)
    rc=$?
    [ "$rc" -eq 2 ] || { echo "expected exit 2, got $rc: $err" >&2; exit 1; }
    printf "%s\n" "$err" | grep -q "disabled in release builds" || { echo "unexpected stderr: $err" >&2; exit 1; }
  ' _ "$rel_host"
  step "release cli mcp --allow-foreground exits 2" bash -c '
    err=$("$1" --runtime-dir "$2" mcp --tools monio_list_targets,monio_click --allow-foreground 2>&1)
    rc=$?
    [ "$rc" -eq 2 ] || { echo "expected exit 2, got $rc: $err" >&2; exit 1; }
    printf "%s\n" "$err" | grep -q "disabled in release builds" || { echo "unexpected stderr: $err" >&2; exit 1; }
  ' _ "$rel_cli" "$probe_rt"
  rm -rf "$probe_rt"
}
run_release_fg_probes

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
