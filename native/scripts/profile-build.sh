#!/usr/bin/env bash
# usage: profile-build.sh <id>  — build monio-host for a profile from profiles/<id>.toml (its own target dir; doc 16: never --all-features).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; P="$ROOT/native/profiles/$1.toml"
# Build root: MONIO_BUILD_DIR (user override) > CARGO_TARGET_ROOT > in-repo default (git-ignored).
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"
echo "build dir: $BUILD_ROOT/monio-profile-$1"
FEATS=$(python3 - "$P" <<'PY'
import re,sys,json
for l in open(sys.argv[1]):
    m=re.match(r'^cargo_features\s*=\s*(\[.*\])',l.strip())
    if m: print(",".join(json.loads(m.group(1)))); break
PY
)
export CARGO_TARGET_DIR="$BUILD_ROOT/monio-profile-$1"
ARGS=(--manifest-path "$ROOT/native/Cargo.toml" -p monio-native-host --no-default-features)
[ -n "$FEATS" ] && ARGS+=(--features "$FEATS")
cargo tree "${ARGS[@]}" -e features --prefix none 2>/dev/null | grep -E "^monio-native-host" | head -3
cargo build --release --bin monio-host "${ARGS[@]}"
ls -l "$CARGO_TARGET_DIR/release/monio-host" | awk '{print "built", $9, $5, "bytes"}'
echo "audio symbols: $({ nm "$CARGO_TARGET_DIR/release/monio-host" 2>/dev/null || true; } | grep -ci audio || true)"
