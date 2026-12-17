# Screenshot template

A small macOS app a third party can start from. Flow: start a **private monio host** (`HostHandle`), pick a
**region** with the picker overlay (`MonioPickerUI`), receive the **cropped image** in the app, then hand the
same shot to two consumers: an **annotation view** (rectangle and arrow, export PNG) and a **headless digest**
(size, SHA-256 of pixels, mean colour, 16x16 luminance grid). No Studio, no second recording permission,
no audio or video modules.

## Copy these 5 files

From `Sources/ScreenshotTemplate/` into your app target (each starts with a `COPY ME` comment):

| File | Job |
|---|---|
| `HostBootstrap.swift` | Start the private host through `HostHandle` with the bundled `monio-host` (or `MONIO_HOST_BIN`), report `host.describe`, drop state and show a banner on `.restarted` / `.exited`, stop the child before exit |
| `PermissionGate.swift` | Screen Recording status through `MonioPermissionKit`. It only reads. The one action is "Open Settings". No request call exists in the file |
| `CaptureFlow.swift` | `async pick()` returns a `Shot`: permission granted gives ScreenCaptureKit frames, otherwise the synthetic provider, and the result says which |
| `ShotStore.swift` | The app's own value copy of the `Shot`. It survives the picker, the frames and a host restart |
| `Digest.swift` | Consumer 2, headless: `ScreenshotTemplate --headless-digest <png>` |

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
```

Flags: `--synthetic`, `--auto-select x,y,w,h`, `--out`, `--digest-out`, `--quit-after-pick`,
`--headless-digest <png>`, `--timeout-seconds N`. Exit codes: 0 shot, 2 usage, 3 cancelled, 4 failed,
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
- NOT VERIFIED: see `EVIDENCE.md`.
