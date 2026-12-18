#!/usr/bin/env bash
# SLIM proof: the products a CUA-only consumer ships must contain no camera, microphone, system-audio, recorder,
# OBS-bridge or listener code. Builds them, then scans symbols/strings. Positive control: the Sample must contain them.
set -euo pipefail
ROOT="$(cd "$(dirname "$0")/../.." && pwd)"; SB=${MONIO_BUILD_DIR:-/Volumes/Portable2TB/build}/monio-swift
(cd "$ROOT/swift" && swift build --scratch-path "$SB" --product monio-capture-helper --product monio-demo-app --product monio-approver --product monio-sample-app 2>&1 | tail -1)
BAD='MonioMediaCore|MonioMic|MonioCamera|MonioSystemAudio|MonioOBSBridge|MonioScreenTrack|AVCaptureDeviceInput|AVCaptureVideoDataOutput|AVAudioEngine|NWListener|NSCameraUsageDescription|NSMicrophoneUsageDescription'
fail=0
for p in monio-capture-helper monio-demo-app monio-approver; do
  n=$( { nm -a "$SB/debug/$p" 2>/dev/null; strings -a "$SB/debug/$p"; } | grep -Ec "$BAD" || true)
  if [ "$n" = 0 ]; then echo "PASS  $p: 0 media/listener markers"; else echo "FAIL  $p: $n markers"; fail=1; fi
done
c=$( { nm -a "$SB/debug/monio-sample-app" 2>/dev/null; strings -a "$SB/debug/monio-sample-app"; } | grep -Ec "$BAD" || true)
if [ "$c" -gt 0 ]; then echo "PASS  control: monio-sample-app has $c markers (scan works)"; else echo "FAIL  control found nothing: scan is broken"; fail=1; fi
ls -l "$SB/debug/monio-capture-helper" "$SB/debug/monio-sample-app" | awk '{print $5, $9}'
exit $fail
