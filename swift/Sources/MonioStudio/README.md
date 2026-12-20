# Monio Studio (`monio-studio`)

The full reference app (J-1), evolved from `MonioSampleApp` (which is unchanged and still builds). A sidebar app on
`MonioDesignKit` (glass cards, vibrancy, Liquid Glass on macOS 26 with material fallback) that takes all permission state
from `MonioPermissionKit`. Every page is a view over existing library code.

Studio is a REFERENCE CONSUMER of the SDK pieces (`MonioHostHandle`, `MonioHostClient`, `MonioPickerUI`, `MonioPermissionKit`,
`MonioRecordManifest`, `MonioEditorCore`, `MonioEditorRender`). Third parties never need Studio: copy the glue you want.

## Pages (Command-1 to Command-9, menu "Go")

1. **Overview**: the host card and a Grants section. The card owns ONE `monio-host` child through a `HostHandle`: Start host, Restart, Stop, generation, host id, host protocol, pid, and the `host.describe` groups (available, backendUnavailable with the host's reason, notCompiledIn). The binary is `MONIO_HOST_BIN`, else `<App>.app/Contents/Helpers/monio-host`, else the card says "Host binary not found" (typed, not a crash). `--synthetic` starts the host with `--synthetic --approve all` (SIMULATED data); without it the host serves real providers and Studio passes `--approve none`. **No `--grant` is passed by default.** The Grants section lists screen read, record, system audio, microphone, input hook and input inject, all OFF, each labelled with its risk; only the ones you switch on are passed, and only at the next start or restart. `.restarted` and `.exited` events show a banner and drop every session, ticket and recording id. A "host started elsewhere" row keeps the old token-file attach (`MONIO_HOST_DIR`). Nothing starts by itself: the host starts when you press Start host.
2. **Permissions**: one row per `MonioPermission` (Allowed, Denied, Not asked, Couldn't check). "Open Settings" opens the pane. "Ask" appears only for a permission that is `notDetermined`; it is the one explicit user action, refresh never asks. Status refreshes on app activation. A card shows bundle id, path, signing id, team, CDHash and the stale-grant warning (`RunningBundleIdentity`). "Show drag helper" reuses `DragToAuthorizePanel`.
3. **Capture**: `Select region` runs `MonioPickerUI`. ScreenCaptureKit frames only when `MonioPermissionKit` reports Screen Recording granted AND "Real when allowed" is chosen; otherwise synthetic frames, badged SIMULATED. The result card shows size, Copy PNG, Save PNG and an annotate view (rectangle and arrow, undo, clear, export PNG; copied from `templates/screenshot/AnnotateView.swift`, not imported). The PNG is encoded at commit, so it outlives the picker session. Save and export use save panels that are disabled in automated runs (`--render-png`, `--auto-quit-seconds`).
4. **Record**: window picker, an in-window indicator bar (pulsing dot, `RECORDING` / `PAUSED`, elapsed time; there is no menu bar item), Start / Pause / Resume / Stop, host state, limits, and every refusal as a sentence (`RefusalText.swift`: indicatorMissing, storageUnavailable, consentNeeded, alreadyRecording, diskLow, ...). All calls are the host's `record.*` RPCs through the client of the handle. After Stop the recording is released (`record.release`) and the `.rec` path and manifest summary are shown, with Open in Edit. The recordings folder is created by Studio in Application Support (mode 0700) and passed as `--recordings-dir`; it is also the only place a recording goes. The source is the host's helper with SYNTHETIC frames: a real source needs the host's command line to select it, which it cannot yet (see Record source below). **Nothing records, traces or hooks until you press a button**; opening the page makes no call.
5. **Edit**: Open recording... (a `.rec` folder), manifest summary, the Backdrop card (padding, corners, shadow, colour, gradient presets drawn from code, an image or an installed desktop picture copied next to the recording, Demo look), the Cursor and Zoom cards (click ripple, smoothing, follow), trim / cut / speed over `MonioEditorCore` with undo and redo and the resolved duration, validation problems, and Export... through `MonioEditorRender` into a file you choose (never overwrites). The recording is read only.
6. **Sources**: video and audio pickers and live preview (hub, camera, mic, window, host window, host audio), level meter.
7. **OBS**: publish a Browser Source URL, copy it, add or retarget the Browser Source through obs-websocket. The password is never stored (`MONIO_OBS_PASSWORD` may pre-fill it).
8. **MCP / Embedding**: the exact `monio --runtime-dir DIR mcp [--tools a,b]` command with a tick list of tools (equal to `native/capabilities.toml`, tested), `claude mcp add ...` commands and `mcpServers` JSON for stdio and HTTP, each with Copy. Input hook and input inject are never MCP tools, and the page says so. The HTTP bearer token is a placeholder: the server prints the real one once on stderr. A host Studio owns keeps its token in memory, so a separate `monio mcp` process cannot connect to it (the page says so).
9. **About / Evidence**: version, build, macOS, material, and a REAL / SIMULATED / NOT RUN table computed from live state.

## Run

```sh
swift run --scratch-path /Volumes/Portable2TB/build/monio-studio-swift monio-studio
monio-studio --page permissions --appearance dark          # start on a page, force appearance
monio-studio --page capture --appearance light --render-png out.png   # offscreen render, then exit
monio-studio --print-window-id --auto-quit-seconds 5       # live window for a smoke check
```

`--render-png` draws the page into a bitmap from a window that is never shown (no Screen Recording needed). Behind-window
vibrancy, Liquid Glass and the blur of the accent blooms are not drawn offscreen, so a render shows layout, text and spacing,
not the live look. Window: transparent titlebar, hidden title, minimum 900x600, Reduce Transparency and Increase Contrast
respected by the kit.

## Copying the glue into your app

| Need | Copy |
|---|---|
| Window chrome and background | `RootView.swift` (the `MonioAppBackground` + `.monioWindowChrome()` shell), `StudioApp.swift` (window, Go menu) |
| Permission UI | `PermissionRowUI.swift` (pure mapping), the `PermissionRowView` in `OverviewAndPermissionsPages.swift`, `EvidenceRow.swift` (`DragTarget`) |
| Region screenshot | `CaptureResultModel.swift` (`CaptureModel`) and `CapturePage` in `OtherPages.swift` |
| Own a host (start, restart, banner, grants) | `HostAbstractions.swift`, `HostLaunchPlan.swift`, `HostStatusModel.swift`, `HostCardViews.swift` (same shapes as `templates/screenshot/HostBootstrap.swift`) |
| Record | `RecordController.swift`, `RefusalText.swift`, `RecordPage.swift` |
| Edit and export | `EditModel.swift`, `EditPage.swift` |
| Host description, MCP | `HostDescribeSummary.swift`, `MCPConfig.swift` |
| Sources, OBS | `MediaModel.swift` (only if you want the OBS bridge) |

You link `MonioDesignKit`, `MonioPermissionKit` and whichever of `MonioPickerUI`, `MonioHostClient` you use. Nothing in the
glue copies capture, permission or protocol code.

## Record source

`RecordSourcePlan` decides the source: real only when the user asked for it, Screen Recording is granted, and the host can
select a real source from its command line. `monio-host` can start the record helper only with `--source synthetic` today
(`HelperRecorder::with_source` is a library call), so the plan always yields synthetic and the page badges it SIMULATED. The rule
is tested so it is ready when the host exposes the choice. Studio never calls a permission request API for this.

## Host indicator

The host refuses to record without an indicator (`indicatorMissing`). The only CLI indicator is `--record-indicator stderr`,
for tests and debug builds (a release host refuses it). A DEBUG build of Studio passes it; a release Studio does not, so a
release host reports the group `backendUnavailable` with `indicatorMissing` and the Record page says so. Studio's own
in-window indicator is always shown while a recording is live.

## Tests

`swift test --scratch-path ... --filter MonioStudioTests`: the 29 J-1 cases (two of them updated for nine pages) plus the J-2
cases, all permission free and without driving a GUI:
- host card state machine with a fake host (typed missing binary, start, describe, restart banner, exit banner, stop, grants
  default off and exact `--grant` / record flags, runtime dir private and short);
- the recording controller against a call-counting client (lifecycle, elapsed time without pauses, refusals, host-side end,
  host drop);
- zero start calls: every page is rendered and its appearance hooks fired, and the client sees only `host.describe`;
- refusal text: the `ErrorCode` list and every `reason` are derived from `native/core/src/error.rs`, the host and core sources
  and the docs at test time, and each must have a sentence;
- the edit model with a fake exporter, MCP tool list equal to `native/capabilities.toml`, capture source plan, annotation
  renderer pixels, and offscreen renders of the new pages in light and dark (PNG must not be one colour).
One more test starts the REAL `monio-host` and the REAL record helper (SYNTHETIC frames) and drives a whole recording through
the controller; it is skipped unless `MONIO_HOST_BIN` (built with `--features record`) and `MONIO_RECORD_HELPER` are set.
The target uses Swift language mode 5 (as a package line) to avoid strict-concurrency friction with the Sample's sources.

## REAL, SIMULATED, NOT VERIFIED

- REAL: the build, the tests, offscreen renders of the pages in light and dark, permission reads through the system probe (free reads only), a real `monio-host` child through `HostHandle` with the real `monio-record-helper` recording a complete `.rec` that the Edit model opens (when the env vars are set).
- SIMULATED: capture without Screen Recording or with Synthetic chosen (badged); every recording frame and tone (the helper's synthetic source); `--synthetic` host data.
- NOT VERIFIED: the live look of vibrancy and Liquid Glass; real ScreenCaptureKit region pick and any real-screen recording; the real export of an edited video through the Edit page (the exporter is tested on its own in `MonioEditorRenderTests`; Studio's tests use a fake); save, open and export panels (disabled in automated runs, never clicked); the macOS 13 to 25 fallback; "Ask" dialogs; OBS against a running OBS; a host with a release-mode indicator installed by its owner; the Hook and Inject grants (the host refuses them without an owner policy, which Studio does not supply).
