#!/usr/bin/env bash
# usage: profile-check.sh cua|studio   — verify built artifacts against native/profiles/<id>.toml (no artifact may contradict its profile).
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; P="$ROOT/native/profiles/$1.toml"
# Same build root as profile-build.sh: MONIO_BUILD_DIR > CARGO_TARGET_ROOT > in-repo default. Swift products live in <root>/monio-swift.
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"; SB="$BUILD_ROOT/monio-swift"
# App bundles: MONIO_APP_DIR overrides; default is the build root.
APP_DIR="${MONIO_APP_DIR:-$BUILD_ROOT}"
# Minimal TOML subset reader (key = "str" | ["a", "b"]; # comments) so this runs on the system Python 3.9 (no tomllib).
cfg() { python3 - "$P" "$1" <<'PY'
import re,sys,json
for line in open(sys.argv[1]):
    line=line.split("#",1)[0].strip() if not line.strip().startswith('"') else line.strip()
    m=re.match(r'^(\w+)\s*=\s*(.+)$',line)
    if m and m.group(1)==sys.argv[2]:
        v=m.group(2).strip(); print(json.dumps(json.loads(v)) ); break
else: sys.exit("missing key "+sys.argv[2])
PY
}
fail=0
PRODUCTS=$(python3 -c "import json;print(' '.join(json.loads('$(cfg swift_products)')))")
BAD=$(python3 -c "import json;print('|'.join(json.loads('$(cfg deny_markers)')))")
for p in $PRODUCTS; do
  [ -f "$SB/debug/$p" ] || { echo "MISSING $p (build it first)"; fail=1; continue; }
  if [ -n "$BAD" ]; then n=$( { nm -a "$SB/debug/$p" 2>/dev/null; strings -a "$SB/debug/$p"; } | grep -Ec "$BAD" || true); else n=0; fi
  if [ "$n" = 0 ]; then echo "PASS  $1/$p: 0 denied markers"; else echo "FAIL  $1/$p: $n denied markers"; fail=1; fi
done
# Consistency: a profile must not both allow (usage_*) and deny (deny_plist_keys) the same Info.plist key.
for k in $(python3 -c "import json;print(' '.join(json.loads('$(cfg deny_plist_keys)')))"); do
  if grep -q "^usage_$k " "$P"; then echo "FAIL  $1: usage_$k is also denied"; fail=1; fi
done
APP="$APP_DIR/$(python3 -c "import json;print(json.loads('$(cfg app_bundle)'))")"
for k in $(python3 -c "import json;print(' '.join(json.loads('$(cfg deny_plist_keys)')))"); do
  if /usr/libexec/PlistBuddy -c "Print :$k" "$APP/Contents/Info.plist" >/dev/null 2>&1; then echo "FAIL  $1: $APP declares $k"; fail=1; else echo "PASS  $1: $k absent from $(basename "$APP")"; fi
done
exit $fail
