# MonioPicker

Region picker contract for the native-host SDK (S05). Pure logic: Foundation and CoreGraphics only, no AppKit window.

Scope:
- `DisplayGeometry`: points <-> whole pixels per display, mixed DPI, negative origins, y flip.
- `Selection`, `SelectionKind`, `WindowTarget`: what the user picked and which frozen frame it came from.
- `FrozenFrame`, `Shot`, `FrameProvider`: frozen BGRA pixels and the committed result.
- `PickerSession` (actor): freeze, select, commit or cancel, one terminal outcome.

Contract:
1. `begin` freezes every display before selecting starts. Selecting is refused until every frame exists.
2. A provider error or a frame set that does not match the displays fails the session with no partial state.
3. A drag under 3 pt is a click. A click selects the window reported by `setWindowUnderPointer`, if any.
4. A drag is clamped to the display where it started. A region never spans displays.
5. `commit` cuts the Shot from the frame named by `Selection.frameID`, byte for byte.
6. Every terminal transition releases all frames (`retainedFrameCount == 0`).
7. The first terminal outcome wins. Later cancel or commit calls return it unchanged.
8. `cancel` works in every phase. `.timeout` comes from an injectable clock via `checkTimeout`.
9. A window gone at commit fails with `targetGone` and produces no Shot.
10. The Shot is a value. It does not reference the provider or any frame, so it outlives both.
11. Pointer events before `begin` or after a terminal outcome are ignored.
12. A terminal session cannot be begun again. Start a new `PickerSession` for a new run.

Not done here (later lanes):
- S06: the AppKit overlay window, focus, full-screen behaviour, and the picker UI.
- The real capture provider (ScreenCaptureKit frames). Tests use a fake provider.

## Picker UI (S06, `MonioPickerUI` and `monio-picker-demo`)

The AppKit layer sits on this contract. `PickerOverlayController.pick()` freezes every display, then shows one borderless overlay panel per display, dims outside the selection, draws a crosshair and a live pixel size label, and returns `PickerOutcome` (`.shot`, `.cancelled`, `.failed`). Escape cancels, Return commits, and a click on a window commits only when a `WindowCatalog` is supplied. On the terminal state it closes the panels, restores the cursor, and re-activates the app that was frontmost before the pick. `ScreenCaptureKitFrameProvider` checks `CGPreflightScreenCaptureAccess()` and throws `permissionMissing` without ever requesting access.

Status of each part:
- REAL (ran on this Mac): the AppKit panels, the key-event path, the run loop and the window close and cursor and focus restore calls. Six XCTest cases and the demo's `--synthetic` run exercised them with synthetic frames and scripted input, not the real mouse or keyboard.
- SIMULATED (synthetic frames): `SyntheticFrameProvider` (gradient with a coordinate grid) drives the tests and `monio-picker-demo --synthetic`. Its output was checked on a 2x display: a 300x200 point region gave a 600x400 PNG.
- NOT VERIFIED:
  - Real ScreenCaptureKit capture, `CGPreflightScreenCaptureAccess`, and the permission path on real hardware.
  - Multi-display placement, mixed DPI and negative origins on real screens.
  - High-DPI pixel sizes from `SCScreenshotManager` on real hardware.
  - Focus restore with real apps. `NSRunningApplication.activate()` may not bring a previous app forward under macOS cooperative activation.
  - Full-screen spaces and the overlay above the menu bar and Dock.
