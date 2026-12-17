# Monio Studio (`monio-studio`)

The full reference app (J-1), evolved from `MonioSampleApp` (which is unchanged and still builds). A sidebar app on
`MonioDesignKit` (glass cards, vibrancy, Liquid Glass on macOS 26 with material fallback) that takes all permission state
from `MonioPermissionKit`. Every page is a view over existing library code.

## Pages (Command-1 to Command-7, menu "Go")

1. **Overview**: host status (`MonioHostClient` connects to a runtime dir you choose or `MONIO_HOST_DIR`, then `host.describe`), permission summary chip, capture mode, quick actions.
2. **Permissions**: one row per `MonioPermission` (Allowed, Denied, Not asked, Couldn't check). "Open Settings" opens the pane. "Ask" appears only for a permission that is `notDetermined`; it is the one explicit user action, refresh never asks. Status refreshes on app activation. A card shows bundle id, path, signing id, team, CDHash and the stale-grant warning (`RunningBundleIdentity`). "Show drag helper" reuses `DragToAuthorizePanel`.
3. **Capture**: `Select region` runs `MonioPickerUI`. ScreenCaptureKit frames only when Screen Recording is granted; otherwise synthetic frames with a visible badge and an Open Settings button. The result card shows size, Copy PNG and Save PNG. The PNG is encoded at commit, so it outlives the picker session.
4. **Sources**: video and audio pickers and live preview (hub, camera, mic, window, host window, host audio), level meter.
5. **OBS**: publish a Browser Source URL, copy it, add or retarget the Browser Source through obs-websocket. The password is never stored (`MONIO_OBS_PASSWORD` may pre-fill it).
6. **MCP / Embedding**: `claude mcp add ...` commands and `mcpServers` JSON for stdio and HTTP, each with Copy; `host.describe` groups (available, backendUnavailable, notCompiledIn) when connected. The HTTP bearer token is a placeholder: the server prints the real one once on stderr.
7. **About / Evidence**: version, build, macOS, material, and a REAL / SIMULATED / NOT RUN table computed from live state.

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
| Host status, MCP | `HostStatusModel.swift`, `HostDescribeSummary.swift`, `MCPConfig.swift` |
| Sources, OBS | `MediaModel.swift` (only if you want the OBS bridge) |

You link `MonioDesignKit`, `MonioPermissionKit` and whichever of `MonioPickerUI`, `MonioHostClient` you use. Nothing in the
glue copies capture, permission or protocol code.

## Tests

`swift test --scratch-path ... --filter MonioStudioTests`: 29 XCTest cases for pure logic and models: page routing and
shortcuts, option parsing, permission row mapping (Ask only for `notDetermined`), MCP config JSON and command lines,
`host.describe` parsing, evidence rows, stale-grant warning, capture result keeps the shot after the session ends.
The target uses Swift language mode 5 (as a package line) to avoid strict-concurrency friction with the Sample's sources.

## REAL, SIMULATED, NOT VERIFIED

- REAL: the build, the 29 tests, offscreen renders of all pages in light and dark (inspected), a live launch (window id printed, stays up), permission reads through the system probe (free reads only).
- SIMULATED: capture on a machine without Screen Recording uses synthetic frames (badged in the UI). Nothing here uses a simulated provider silently.
- NOT VERIFIED: the live look of vibrancy and Liquid Glass (see above); the macOS 13 to 25 fallback on an older OS; "Ask" dialogs (never clicked); the real region pick by mouse; OBS publishing and scene control against a running OBS; camera, mic and window preview with a real source chosen; host connection against a running `monio-host`; the drag helper over System Settings; Light/Dark switching of a running system.
