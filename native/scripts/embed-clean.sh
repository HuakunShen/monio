#!/usr/bin/env bash
# M09 clean-consumer check: package the host + client sources, copy them to an EMPTY directory
# with no monio checkout on any path, build/run the Rust and TS samples against the packaged
# host, and print sizes and cold-start timings. Results are SIMULATED (synthetic provider).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"
export CARGO_TARGET_DIR="${CARGO_TARGET_DIR:-${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-native-target}"
WORK="$(mktemp -d "${EMBED_TMP:-${TMPDIR:-/tmp}}/embed.XXXXXX")"   # keep this path short: unix socket limit
trap 'kill ${HOST_PID:-0} 2>/dev/null || true; rm -rf "$WORK"' EXIT

(cd "$ROOT/native" && cargo build --release -p monio-native-host 2>&1 | tail -1)
BIN="$CARGO_TARGET_DIR/release/monio-host"

# --- package: host binary + client/core sources + TS client, nothing else
PKG="$WORK/pkg"; mkdir -p "$PKG/bin" "$PKG/rust" "$PKG/ts"
cp "$BIN" "$PKG/bin/monio-host"; strip "$PKG/bin/monio-host" 2>/dev/null || true
for c in core client; do mkdir -p "$PKG/rust/$c"; cp -R "$ROOT/native/$c/src" "$ROOT/native/$c/Cargo.toml" "$PKG/rust/$c/"; done
cp "$ROOT/bindings/ts/src/index.ts" "$PKG/ts/index.ts"; cp "$ROOT/native/samples/ts/sample.ts" "$PKG/ts/"

# --- consumers live in a separate empty tree and see only $PKG
CONS="$WORK/consumer"; mkdir -p "$CONS/rust/src"
cat > "$PKG/rust/client/Cargo.toml" <<'TOML'
[package]
name = "monio-native-client"
version = "0.0.1"
edition = "2024"
[dependencies]
monio-native-core = { path = "../core" }
serde = { version = "1", features = ["derive"] }
serde_json = "1"
thiserror = "2"
libc = "0.2"
TOML
cat > "$PKG/rust/core/Cargo.toml" <<'TOML'
[package]
name = "monio-native-core"
version = "0.0.1"
edition = "2024"
[dependencies]
serde = { version = "1", features = ["derive"] }
serde_json = "1"
thiserror = "2"
getrandom = "0.3"
hmac = "0.12"
sha2 = "0.10"
TOML
cat > "$CONS/rust/Cargo.toml" <<TOML
[package]
name = "clean-consumer"
version = "0.0.0"
edition = "2024"
[dependencies]
monio-native-client = { path = "$PKG/rust/client" }
monio-native-core = { path = "$PKG/rust/core" }
[workspace]
TOML
cp "$ROOT/native/samples/rust/main.rs" "$CONS/rust/src/main.rs"

# --- start the packaged host, time cold start to "ready"
RT="$WORK/rt"
t0=$(python3 -c 'import time;print(time.time())')
"$PKG/bin/monio-host" --runtime-dir "$RT" --synthetic --approve all --grant screen.read,ui.act 2> "$WORK/host.err" &
HOST_PID=$!
for _ in $(seq 1 500); do grep -q ready "$WORK/host.err" 2>/dev/null && break; sleep 0.01; done
grep -q ready "$WORK/host.err" || { echo "host did not become ready"; cat "$WORK/host.err"; exit 1; }
t1=$(python3 -c 'import time;print(time.time())')

echo "== TS sample (node $(node --version))"
t2=$(python3 -c 'import time;print(time.time())')
(cd "$PKG/ts" && node sample.ts "$RT")
t3=$(python3 -c 'import time;print(time.time())')

echo "== Rust sample"
(cd "$CONS/rust" && CARGO_TARGET_DIR="$WORK/rtarget" cargo run -q --release -- "$RT")

python3 - <<PY
import os
print("== measurements (SIMULATED provider, this machine only)")
print("host binary stripped: %.2f MiB" % (os.path.getsize("$PKG/bin/monio-host")/1048576))
print("host cold start to ready: %.0f ms" % (($t1-$t0)*1000))
print("TS sample end-to-end incl. node startup: %.0f ms" % (($t3-$t2)*1000))
PY
echo "EMBED-CLEAN PASS"
