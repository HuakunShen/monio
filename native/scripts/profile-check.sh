#!/usr/bin/env bash
# usage: profile-check.sh cua|studio                — verify built artifacts against native/profiles/<id>.toml (no artifact may contradict its profile).
#        profile-check.sh cua --negative-control    — plant a forbidden marker in a copy of a shipped product and show the trim check FAILS.
# R6 trim proof (sections "trim" below), per profile:
#   cua:    no record/display/editor/hook code in the shipped Swift products or in the cua release host (trim_absent,
#           trim_host_absent); the built-but-unshipped record and display helpers must not carry editor code (trim_helpers).
#   studio: the reference-app products DO carry the editor, record and display code (trim_require, "product:marker").
# RPC method-name strings of uncompiled groups and G12 permissions_guide static helper-name strings stay in the host by design (see native/EMBEDDING.md).
set -euo pipefail
ID="$1"; MODE="${2:-}"
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; P="$ROOT/native/profiles/$ID.toml"
# Same build root as profile-build.sh: MONIO_BUILD_DIR > CARGO_TARGET_ROOT > in-repo default. Swift products live in <root>/monio-swift/<config>.
BUILD_ROOT="${MONIO_BUILD_DIR:-${CARGO_TARGET_ROOT:-$ROOT/native/.build-profiles}}"; SB="$BUILD_ROOT/monio-swift"
# Swift config dir: MONIO_SWIFT_CONFIG (default debug, as before; R6 builds use release).
SD="$SB/${MONIO_SWIFT_CONFIG:-debug}"
# Release host of this profile (profile-build.sh writes <root>/monio-profile-<id>/release/monio-host).
HOST="$BUILD_ROOT/monio-profile-$ID/release/monio-host"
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
# arr KEY: space-separated items; re KEY: regex alternation of the items (empty when the list is empty).
arr() { python3 -c 'import json,sys;print(" ".join(json.loads(sys.argv[1])))' "$(cfg "$1")"; }
re()  { python3 -c 'import json,sys;print("|".join(json.loads(sys.argv[1])))' "$(cfg "$1")"; }
count() { { nm -a "$1" 2>/dev/null; strings -a "$1"; } | grep -Ec "$2" || true; }
# absent FILE REGEX LABEL: PASS when no marker matches; MISSING/FAIL otherwise (returns 1).
absent() {
  [ -f "$1" ] || { echo "MISSING $3 ($1, build it first)"; return 1; }
  local n; n=$(count "$1" "$2")
  if [ "$n" = 0 ]; then echo "PASS  $3: 0 markers"; else echo "FAIL  $3: $n markers ($2)"; return 1; fi
}
# present FILE REGEX LABEL: PASS when at least one marker matches; MISSING/FAIL otherwise (returns 1).
present() {
  [ -f "$1" ] || { echo "MISSING $3 ($1, build it first)"; return 1; }
  local n; n=$(count "$1" "$2")
  if [ "$n" != 0 ]; then echo "PASS  $3: $n markers"; else echo "FAIL  $3: 0 markers ($2)"; return 1; fi
}
TRIM_ABSENT=$(re trim_absent)
TRIM_SWIFT="$TRIM_ABSENT"
TRIM_SWIFT_ONLY=$(re trim_swift_absent)
if [ -n "$TRIM_SWIFT_ONLY" ]; then
  if [ -n "$TRIM_SWIFT" ]; then TRIM_SWIFT="$TRIM_SWIFT|$TRIM_SWIFT_ONLY"; else TRIM_SWIFT="$TRIM_SWIFT_ONLY"; fi
fi
TRIM_HOST=$TRIM_ABSENT; [ -n "$(re trim_host_absent)" ] && TRIM_HOST="$TRIM_HOST|$(re trim_host_absent)"

# Negative control: copy a shipped product, plant the first forbidden marker in the copy, and require the check to FAIL.
if [ "$MODE" = "--negative-control" ]; then
  [ -n "$TRIM_SWIFT" ] || { echo "NEGATIVE CONTROL needs a profile with trim_absent (cua)"; exit 1; }
  NC=$(mktemp -d "${TMPDIR:-/tmp}/monio-trim-nc.XXXXXX"); trap 'rm -rf "$NC"' EXIT
  set -- $(arr swift_products); FIRST=$1
  PLANT=$(arr trim_absent | cut -d' ' -f1)
  [ -f "$SD/$FIRST" ] || { echo "MISSING $SD/$FIRST (build it first)"; exit 1; }
  cp "$SD/$FIRST" "$NC/$FIRST"
  # Plant inside a string that `strings` already sees: Apple strings ignores bytes appended after the last segment
  # and header bytes, so overwrite the start of one visible string (in the copy only; the copy is never run).
  python3 -I - "$NC/$FIRST" "$PLANT" <<'PY'
import subprocess,sys
path,marker=sys.argv[1],sys.argv[2].encode()
data=bytearray(open(path,'rb').read())
for s in subprocess.run(['strings','-a',path],capture_output=True).stdout.split(b'\n'):
    if len(s)>=len(marker) and bytes(data).count(s)==1:
        i=data.find(s); data[i:i+len(marker)]=marker; break
else: sys.exit("no strings-visible run to plant into")
open(path,'wb').write(bytes(data))
PY
  if absent "$NC/$FIRST" "$TRIM_SWIFT" "negative control $ID/$FIRST (planted $PLANT)" >/dev/null; then
    echo "NEGATIVE CONTROL BROKEN: planted $PLANT was not detected"; exit 1
  fi
  echo "NEGATIVE CONTROL OK: planted $PLANT in a copy of $FIRST and the trim check FAILED as required"; exit 0
fi

fail=0
PRODUCTS=$(arr swift_products)
BAD=$(re deny_markers)
for p in $PRODUCTS; do
  [ -f "$SD/$p" ] || { echo "MISSING $p (build it first)"; fail=1; continue; }
  if [ -n "$BAD" ]; then n=$(count "$SD/$p" "$BAD"); else n=0; fi
  if [ "$n" = 0 ]; then echo "PASS  $ID/$p: 0 denied markers"; else echo "FAIL  $ID/$p: $n denied markers"; fail=1; fi
done
# Consistency: a profile must not both allow (usage_*) and deny (deny_plist_keys) the same Info.plist key.
for k in $(arr deny_plist_keys); do
  if grep -q "^usage_$k " "$P"; then echo "FAIL  $ID: usage_$k is also denied"; fail=1; fi
done
APP="$APP_DIR/$(python3 -c "import json;print(json.loads('$(cfg app_bundle)'))")"
for k in $(arr deny_plist_keys); do
  if /usr/libexec/PlistBuddy -c "Print :$k" "$APP/Contents/Info.plist" >/dev/null 2>&1; then echo "FAIL  $ID: $APP declares $k"; fail=1; else echo "PASS  $ID: $k absent from $(basename "$APP")"; fi
done

# trim: R6 record/display/editor/hook proof on the real artifacts (see header).
if [ -n "$TRIM_SWIFT" ]; then
  for p in $PRODUCTS; do absent "$SD/$p" "$TRIM_SWIFT" "trim $ID/$p" || fail=1; done
fi
if [ -n "$TRIM_HOST" ]; then
  absent "$HOST" "$TRIM_HOST" "trim $ID host (release monio-host)" || fail=1
fi
HELPER_RE=$(re trim_helpers_absent)
for h in $(arr trim_helpers); do
  if [ -n "$HELPER_RE" ]; then absent "$SD/$h" "$HELPER_RE" "trim $ID helper $h (no editor code)" || fail=1; fi
done
for pm in $(arr trim_require); do
  prod=${pm%%:*}; mk=${pm#*:}
  present "$SD/$prod" "$mk" "trim $ID $prod carries $mk" || fail=1
done
exit $fail
