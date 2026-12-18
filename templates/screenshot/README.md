# Screenshot template

A small macOS app a third party can start from. Flow: start a **private monio host** (`HostHandle`), pick a
**region** with the picker overlay (`MonioPickerUI`), receive the **cropped image** in the app, then hand the
same shot to three consumers (table below): an **annotation view** (rectangle and arrow, export PNG), a
**headless digest** (size, SHA-256 of pixels, mean colour, 16x16 luminance grid) and a **headless OCR**
(Apple Vision text recognition, on device). No Studio, no second recording permission, no audio or video modules.

| Consumer | Input | Output | Flag / file | Permission |
|---|---|---|---|---|
| 1. Annotation (UI) | the shot | PNG with rectangle and arrow | `AnnotateView.swift` | none |
| 2. Digest (headless) | the shot, or `--headless-digest <png>` | `digest.json` | `--digest-out`, `Digest.swift` | none |
| 3. OCR (headless) | the shot, or `--headless-ocr <png>` | `ocr.json` (`OCRResult`) | `--ocr-out`, `OCRConsumer.swift` | none (Vision reads pixels the app holds) |

OCR result: `lines` (each `text`, `confidence` 0...1, `box`), `fullText` (lines joined by newline),
`languageHint` (`en-US` by default), `durationMs`. Box convention: `x, y, width, height` normalized to 0...1 of the
image size, **top-left origin** (`y = 0` is the top row). Vision reports bottom-left boxes; `OCRConsumer` flips
them. Lines are ordered top-to-bottom, then left-to-right. OCR uses `VNRecognizeTextRequest` at the accurate level,
`recognitionLanguages` `en-US`, language correction on. Images under 8 px on a side are refused with
`OCRError.imageTooSmall`.

## Copy these 5 files (+ 1 optional)

From `Sources/ScreenshotTemplate/` into your app target (each starts with a `COPY ME` comment):

| File | Job |
|---|---|
| `HostBootstrap.swift` | Start the private host through `HostHandle` with the bundled `monio-host` (or `MONIO_HOST_BIN`), report `host.describe`, drop state and show a banner on `.restarted` / `.exited`, stop the child before exit |
| `PermissionGate.swift` | Screen Recording status through `MonioPermissionKit`. It only reads. The one action is "Open Settings". No request call exists in the file |
| `CaptureFlow.swift` | `async pick()` returns a `Shot`: permission granted gives ScreenCaptureKit frames, otherwise the synthetic provider, and the result says which |
| `ShotStore.swift` | The app's own value copy of the `Shot`. It survives the picker, the frames and a host restart |
| `Digest.swift` | Consumer 2, headless: `ScreenshotTemplate --headless-digest <png>` |
| `OCRConsumer.swift` (optional) | Consumer 3, headless: `ScreenshotTemplate --headless-ocr <png> --ocr-out <json>`. Imports `Vision`, no network, no permission API |

`AnnotateView.swift` is consumer 1 (optional UI). `AppModel.swift`, `RootView.swift`, `Options.swift` and
`main.swift` are this template's own shell (window, flags); replace them with your app.

## What to link

Only these products of the monio `swift` package (see `Package.swift`):
`MonioHostHandle`, `MonioHostClient`, `MonioPicker`, `MonioPickerUI`, `MonioPermissionKit`, `MonioDesignKit`.
Nothing from `MonioStudio`. The dependency is a relative path (`../../swift`); in your own project point it at
a monio checkout. macOS 14 or newer (ScreenCaptureKit stills).

## How to bundle the host

The host is a separate Rust binary. Build it, then put it next to your executable:

```sh
cd native && cargo build --release -p monio-native-host --bin monio-host   # use CARGO_TARGET_DIR on the external volume
mkdir -p YourApp.app/Contents/Helpers
cp <target>/release/monio-host YourApp.app/Contents/Helpers/monio-host
```

`HostBootstrap.locateHostBinary()` looks at `MONIO_HOST_BIN`, then `Contents/Helpers/monio-host`. Sign nested
code first, then the app (`scripts/empty-dir-run.sh` ad-hoc signs; use your identity for a real build). An
`Info.plist` needs `NSScreenCaptureUsageDescription`. Start the host from your own process (no `open`, no
LaunchServices) so the grant belongs to your app.

## Run it

```sh
scripts/empty-dir-run.sh      # copy to a new empty dir, build, test, assemble, run, assert; prints PASS or FAIL
```

By hand, from the assembled bundle:

```sh
YourApp/Contents/MacOS/ScreenshotTemplate --synthetic --auto-select 100,100,300,200 \
  --out shot.png --digest-out digest.json --quit-after-pick
YourApp/Contents/MacOS/ScreenshotTemplate --headless-digest shot.png
YourApp/Contents/MacOS/ScreenshotTemplate --synthetic --auto-select 100,100,300,200 \
  --out shot.png --ocr-out ocr.json --quit-after-pick
YourApp/Contents/MacOS/ScreenshotTemplate --headless-ocr shot.png --ocr-out ocr-headless.json
```

Flags: `--synthetic`, `--auto-select x,y,w,h`, `--out`, `--digest-out`, `--ocr-out`, `--quit-after-pick`,
`--headless-digest <png>`, `--headless-ocr <png>`, `--timeout-seconds N`. `--ocr-out` runs in the scripted
(`--auto-select` / `--quit-after-pick`) flow after the pick; `--headless-ocr` needs no UI and no host. Exit codes: 0 shot, 2 usage, 3 cancelled, 4 failed,
5 Screen Recording missing, 6 host failed to start. `--quit-after-pick` prints one JSON line.
`MONIO_RUNTIME_ROOT` chooses the short private directory for the host socket.

## Coordinate convention (pinned by tests)

`--auto-select x,y,w,h` is in **AppKit global points with a bottom-left origin**: (0,0) is the lower-left corner
of the primary display, y grows upward, units are points (not pixels). `x,y` is the region's lower-left corner.
The template scripts a press at `(x, y)`, a drag to `(x+w, y+h)`, a release, then Return.
The picker maps this to display pixels (top-left origin, rows top-down) with
`DisplayGeometry.globalRectToPixelRect`: `pixelX = (x - frame.minX) * scale`,
`pixelY = (frame.maxY - (y + h)) * scale`, size `w*scale x h*scale`.
Example on a 1440x900 pt display at 2x: `100,100,300,200` becomes pixels `x=200, y=1200, 600x400`. On the real
run (primary display 1692 pt tall) the same input gave `y=2784`, and the synthetic grid labels in the PNG start at
`200,2800`. The earlier demo run's `--auto-select 100,100` in AppKit points with a bottom-left origin is
confirmed from `PickerOverlayController.send` and `PickerSession` (frames are top-down BGRA; the y flip is in
`DisplayGeometry`). `CoordinateConventionTests` pin the parse, the pointer inputs, the geometry and a real
`PickerSession` crop against the frame's own pixels.

## REAL vs SIMULATED

- REAL: the host is a real child process started through `HostHandle` (token on fd 3, killed and reaped on stop);
  the picker overlay panels, key path, run loop and focus restore are real AppKit; unit tests run real
  `PickerSession` commits and a real host start and stop.
- SIMULATED: the frames. `--synthetic` (or no Screen Recording grant) uses `SyntheticFrameProvider`, and the
  app says so (`source: synthetic`). The host runs `--synthetic` in that mode. The scripted pointer input goes to the
  session, not the mouse.
- OCR, REAL: Apple Vision text recognition runs on this Mac on the fixture PNG (generated with CoreText at test time)
  and on the frames of the synthetic run. Its result is the real `VNRecognizeTextRequest` output.
- OCR, SIMULATED: the frames of every OCR run here come from `SyntheticFrameProvider` (`--synthetic`), so the text
  OCR reads is the synthetic grid label (`x,y` numbers) and the fixture text, not a real screen.
- NOT VERIFIED: a real ScreenCaptureKit region with real screen text (the Kunkun scenario in
  `2026-12-18-xross-kunkun-explore/03-kunkun-capture-ocr.md`). It needs the owner's Screen Recording grant. Owner-run
  command (the owner runs it, the agent does not): the same template without `--synthetic`, for example
  `YourApp/Contents/MacOS/ScreenshotTemplate --auto-select 100,100,300,200 --out shot.png --ocr-out ocr.json --quit-after-pick`,
  then read `ocr.json`. Also NOT VERIFIED here: multi-display OCR, non-English languages, rotated text, and the
  Intel / macOS 14 to 25 Vision output.
- NOT VERIFIED: see `EVIDENCE.md`.
