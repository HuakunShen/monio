# monio-display-helper (group `display`, G7)

One-shot screenshot of a whole display or a region, for `monio-host --display-helper PATH` (cargo feature `display`).
Line JSON over stdio (protocol in `DisplayCore.swift`). Nothing is captured until a `capture` command arrives, nothing is
written to disk, and the Screen Recording permission is only READ (`CGPreflightScreenCaptureAccess`): without it the
helper answers `consentNeeded` (reason `screenRecordingNotGranted`) before any capture API is touched. It never requests,
prompts or edits a permission.

## Region convention

`region` = `{x, y, w, h}` in whole PIXELS of the display's bitmap, local to the display, origin top-left (y down). It is not
in points and does not depend on the display's global position. A 2x Retina display of 1440x900 points has 2880x1800
pixels; a secondary display left of the primary has a negative global x but its own region still starts at (0, 0). A region
not fully inside the display is refused (`regionOutsideDisplay`), never clamped. ScreenCaptureKit's `sourceRect` takes
display-local POINTS, so the helper divides the pixel region by the display scale (`RegionMath.sourceRectPoints`).

## Status

- SIMULATED (swift test, fake capturer): region math, Retina and fractional scale, negative-origin display, refusals,
  maxBytes loop, protocol, preflight-before-capture, static source scans. `swift test --filter MonioDisplay`.
- REAL ScreenCaptureKit capture: NOT RUN by the agent. Owner-run commands below.

## Owner-run real checks

These need Screen Recording granted to the process that runs them (the Terminal app, or the built helper binary added in
System Settings > Privacy & Security > Screen & System Audio Recording). Nothing here asks for it.

```
cd swift
swift build --scratch-path /Volumes/Portable2TB/build/monio-display-swift --product monio-display-helper
# 1. real test through XCTest (skipped unless MONIO_REAL_SCK=1 and the grant exists):
MONIO_REAL_SCK=1 swift test --scratch-path /Volumes/Portable2TB/build/monio-display-swift --filter RealDisplayCaptureTests
# 2. by hand over the line protocol (first list the display ids, then ask for a 64x64 region):
H=/Volumes/Portable2TB/build/monio-display-swift/debug/monio-display-helper
printf '{"id":1,"cmd":"displays"}\n{"id":2,"cmd":"trusted"}\n' | $H
printf '{"id":3,"cmd":"capture","displayId":"<ID>","region":{"x":0,"y":0,"w":64,"h":64},"format":"png","maxBytes":180000}\n' | $H | head -c 300
# 3. through the host and the Rust example (REAL path):
#    monio-host --runtime-dir DIR --helper <monio-capture-helper> --display-helper $H --approve all --grant screen.display.read
#    cargo run -p monio-native-client --example display_shot -- DIR --region 0,0,64,64 --out /Volumes/Portable2TB/tmp/shot.png
```

Expected without the grant: step 3 prints `display.capture refused: ConsentNeeded reason=Some("screenRecordingNotGranted")`
and no system prompt appears.
