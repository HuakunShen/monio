# Screenshot template: evidence

Date 2026-12-18, macOS 27.2.1 (26B131), arm64, Swift 6.4.2. Branch `feat/studio-s07`.
Nothing here requested a permission, clicked a dialog or touched TCC.

## REAL / SIMULATED / NOT VERIFIED

- REAL: a real `monio-host` child process started through `HostHandle` (pid reported, gone after exit); the real
  AppKit overlay panels and run loop; real `PickerSession` commits in tests; the empty-directory build and test.
- SIMULATED: frames (`SyntheticFrameProvider`) and the host's `--synthetic` provider; pointer input is scripted into
  the session, not the mouse.
- NOT VERIFIED: a real ScreenCaptureKit region (needs the owner's Screen Recording grant); TCC attribution for a
  signed bundle (design 19 T1; the bundle here is ad-hoc signed); multi-display, mixed DPI and negative origins;
  Intel and macOS 14 to 25 (Liquid Glass fallback path); the SwiftUI window (built and type-checked, not shown or
  screenshotted: the run is accessory and windowless, and no GUI was driven); the interactive Escape and Return
  keys with a real keyboard; host restart handling against a real restart (state logic is unit-tested with injected
  events, `testHostExitDropsStateButNotShots`).

## Steps and results

1. Read: HostHandle README and API, PickerOverlayController, FrameProviders, PickerDemo `main.swift`, MonioPicker
   README and geometry, PermissionKit README, DesignKit README, Studio sources, `samples/embedded-host-macos/scripts/build-app.sh`,
   `native/EMBEDDING.md`, Drive doc 20 (Templates) and task S07 in 21.
2. Package: `Package.swift` with one relative path dependency (`../../swift`) and the six allowed products only.
3. Sources written: HostBootstrap, PermissionGate, CaptureFlow, ShotStore, AnnotateView, Digest (+ shell: AppModel, RootView, Options, main).
4. `swift build` in the repo copy: first failed (RED): `PermissionGate` default argument called a main-actor init from a
   nonisolated context. Fixed with an optional probe created inside the main-actor init. Build then complete.
5. `swift test` (repo copy, scratch `/Volumes/Portable2TB/build/monio-s07-dev`), first run: 20 tests, 4 failures
   (RED): the digest pin was a placeholder, and the rectangle pixel was (255,72,59) instead of (255,46,46) because an
   sRGB stroke colour was converted into the device-RGB bitmap. Fix: a device-RGB colour in the device-RGB context.
   Pin set to the computed SHA-256 `de8713a2...05c5` of the fixed 40x30 pattern. Second run: 20 tests, 0 failures, 1 skipped
   (the real-host test needs `MONIO_HOST_BIN`).
6. Rust host build: `CARGO_TARGET_DIR=/Volumes/Portable2TB/build/monio-s07-cargo cargo build --release -p monio-native-host --bin monio-host`, 28 crates, 5.6 s.
7. `scripts/empty-dir-run.sh` (below). Result PASS on the first run. Output dir:
   `/Volumes/Portable2TB/build/monio-s07-empty/20261218-011201/` (kept: shot.png, digest.json, headless-digest.json, run.log, swift-test.log, the app bundle and the copy).
   Scratch build dir and the runtime dirs were removed after the green run.

## Tests (20, `ScreenshotTemplateTests`)

DigestTests (4): determinism and pinned SHA, solid colour mean and luminance grid, bad sizes, PNG digest equals pixel digest.
AnnotateTests (5): PNG bytes non-empty, rectangle pixels at expected positions (edges red, inside and outside untouched, y top-down),
arrow touches its line, fit mapping round trip, model undo and draft.
CoordinateConventionTests (3): parse and pointer inputs, bottom-left points to top-down pixels (1440x900 at 2x: `100,100,300,200` to `200,1200,600x400`),
real `PickerSession` crop equals the frame's own pixels at (200,1200) and (799,1599).
ShotStoreTests (2): bytes kept after the session released its frames; bytes kept after a real host is stopped and its pid is gone (ran in the empty dir with `MONIO_HOST_BIN` set).
ShellTests (6): PermissionGate never requests, source choice, option parsing, host binary lookup, host exit/restart drops state but keeps shots, describe summary.
In the empty-dir copy: `Executed 20 tests, with 0 failures`, 0 skipped.

## Empty-dir run (verbatim, tail of run.log)

```
--- run: --synthetic --auto-select 100,100,300,200 (primary display scale 2x, expect 600x400)
stdout: {"digest":"\/Volumes\/Portable2TB\/build\/monio-s07-empty\/20261218-011201\/digest.json","height":400,"hostGeneration":1,"hostGroups":["core","screen","audio-system","input-control","ui-tree","ui-act","window"],"hostPid":54174,"hostVersion":"0.0.1","outcome":"shot","png":"\/Volumes\/Portable2TB\/build\/monio-s07-empty\/20261218-011201\/shot.png","selectionPixels":{"height":400,"width":600,"x":200,"y":2784},"selectionPoints":{"height":200,"width":300,"x":100,"y":100},"sha256":"4612925da3a2e4d2b278db1cb7687bddae43649baddeccc7243742da8e7569d2","source":"synthetic","sourceDetail":"SYNTHETIC frames (--synthetic)","width":600}
host pid reported by the app: 54174

================ SUMMARY ================
PASS  copy + rewrite path dependency
PASS  monio-host built
PASS  swift build (scratch inside the empty dir)
PASS  swift test in the empty dir (rc=0, skipped=0)
PASS  app assembled with Helpers/monio-host (ad-hoc signed)
PASS  app exit code 0 (got 0)
PASS  shot.png exists
PASS  shot.png is 600x400 (sips says 600x400)
PASS  digest.json has all fields
PASS  headless digest of shot.png equals digest.json
PASS  host child pid 54174 was a real pid (>1)
PASS  host child 54174 is gone after the app exited
PASS  no monio-host process left for this runtime root
output kept: /Volumes/Portable2TB/build/monio-s07-empty/20261218-011201
RESULT: PASS
```

The reported selection came back as points x=100,y=100,300x200 and pixels x=200,y=2784,600x400 (implies a 1692 pt tall primary display at 2x)
((1692 - 300) * 2 = 2784), which confirms the bottom-left, point-based convention documented in README.md.
The PNG (600x400) shows the synthetic grid labels starting at 200,2800, i.e. cut from that frame position.

## R11-OCR (2026-12-18): consumer 3, screenshot then Apple Vision OCR

REAL: Apple Vision `VNRecognizeTextRequest` (accurate, en-US, language correction) on this Mac, on a fixture PNG drawn
with CoreText at test time and on the frames of the synthetic run. SIMULATED: every frame here is `SyntheticFrameProvider`
(grid labels and fixture text), not a real screen. NOT VERIFIED: a real ScreenCaptureKit region with real screen text
(the Kunkun scenario): it needs the owner's Screen Recording grant. Owner-run command: the same template without
`--synthetic`, `--auto-select 100,100,300,200 --out shot.png --ocr-out ocr.json --quit-after-pick`.

RED: the stub `OCRConsumer` (returns no lines) failed `testBoxesAreInsideTheImageAndOrderedTopToBottom` (XCTAssertFalse,
no lines), and the stub binary without `--headless-ocr` handling fell through to `app.run()` and hung. The hung runs were
killed (own pids only); the subprocess test now has a 60 s hard timeout, and the script's headless call runs under a
perl `alarm` of 60 s.

GREEN: `swift test --filter OCRTests` (scratch `/Volumes/Portable2TB/build/monio-ocr-swift`): `Executed 14 tests, with 0 failures
(0 unexpected)`, 0 skipped. Test list: fixture words with confidence > 0.5; boxes inside the image, top-left convention and
top-to-bottom order; blank image gives zero lines; under 8 px refused (`imageTooSmall`); deterministic twice; JSON round
trip; headless CLI subprocess over the PNG equals in-process; PNG file equals pixels; region crop through the template's
`PickerSession` (second line only); numeric grid label read from synthetic frames; the same through the real synthetic
host (`MONIO_HOST_BIN`, host pid gone after stop); stored shot equals raw pixels; wrong byte count refused; flag parsing.

NEGATIVE CONTROL: removing the y flip (`y: Double(b.maxY)`) made `testBoxesAreInsideTheImageAndOrderedTopToBottom` fail
(`0.805 is not less than 0.5`, `0.33 is not greater than 0.5`) and `testFixtureFindsTheExpectedWords` stayed green. Flip restored.

Empty-dir run (verbatim, PASS, output `/Volumes/Portable2TB/build/monio-s07-empty/20261218-100700`), the OCR lines:

```
PASS  swift test in the empty dir (rc=0, skipped=0)           (Executed 34 tests, 0 failures)
PASS  ocr.json (in-app OCR of the shot) parses and has the fields
PASS  headless OCR of shot.png exits 0 (got 0)
PASS  headless OCR has the same lines as the in-app OCR
RESULT: PASS
```

The OCR of the synthetic 600x400 shot read the six grid labels (`200,280`, `400,280`, `600,280`, `200,300`, `400,300`,
`600,300`, with some stray characters after them) with confidence 1, at top-left boxes (y 0.06 and 0.56). The headless
OCR of the PNG gave the same lines. The first OCR call took about 29 s (Vision model warm-up), so the durations in
`ocr.json` are not a speed claim.
