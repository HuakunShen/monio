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
