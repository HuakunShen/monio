# Changelog

## Unreleased

Native screen recording and the MonioStudio editor (macOS). The `monio` crate API is unchanged.

- Recording: a `cursor` option (`embedded` default, `separate`, `both`) on `record.start` and `monio_record_start`. `separate` and `both` write a `pointer.json` track (pointer positions, clicks, and the cursor kind over text or links) at `pointerHz` (30 to 125, default 120), and the video then carries no cursor. If the pointer cannot be read, the recording falls back to `embedded` and the reply says so (`cursorFallback`). Keys are never recorded.
- Manifest: additive keys only (`cursorInVideo` on the video track; `coordinateSpace`, `space`, `sampleHz`, `clicks`, `visible` and `kind` in the pointer track). Schema versions stay at 1.
- Editor: `cursor` (shape, size, show or hide) and `zoomRegion` (start, end, scale, focus; `auto` or `manual`) edit operations. Auto zoom is generated from clicks; a generated zoom that overlaps a zoom the user has edited is skipped.
- Export and preview: the cursor is drawn at export when the video has none. Preview and export share one render plan, so the preview frame is the frame that export writes.
- MonioStudio: the Record page has an "Editable cursor and auto zoom" option (on by default). The Edit page has Cursor and Zoom cards.
- Editor: gradient and image backdrops (`gradient`, `backgroundImage` render settings) with a Studio Backdrop card.
- New `monio-render` CLI and root-confined stdio MCP server (`mcp --root DIR`): inspect, edit, auto zoom, preview and export a recording without a GUI. It needs no macOS permission.
- Recording: a `separate`-cursor take now defaults to the screen's native pixel size.
- Editor: optional click rings and cursor smoothing (`clickEffect`, `smoothing` on `cursor`) and zooms that pan with the pointer (`follow` on `zoomRegion`); "Demo look" and generated auto zooms turn them on, and older projects render as before. The Backdrop card can use an installed desktop picture.
- Agent demo cursor modes: input calls take `cursorMode` (`background` default, `virtual`, `foreground`), and a new MCP tool `monio_move` (off unless named). `record.start` / `monio_record_start` take `pointer: "virtual"` (with `cursor: "separate"`): the agent's own clicks, drags, scrolls and moves are written into the pointer track as eased paths while delivery stays in the background, and the real pointer is not sampled. `foreground` activates the window and moves the real pointer like a person would; it needs the host grant `input.control.foreground` and `monio mcp --allow-foreground`, and stops with `targetNotFrontmost` when another window covers the target. Old clients see no change.
- Not verified on a real machine: the foreground mode, and the full `monio mcp` virtual-pointer chain on a real screen recording. MonioStudio's Record page records synthetic frames only. The recording editor is macOS only.
- Troubleshooting for these features is in `skills/monio-debug/SKILL.md`.

## 0.3.0

- Complete the HarmonyOS PC/2-in-1 backend (`target_env = "ohos"`): add display enumeration (`displays`, `primary_display`, `display_at_point`), global `display_id` offset resolution in `mouse_position`, phased `scroll`, `media_key`, `MouseWheel` / `MouseDragged` / relative motion simulation, and explicit `Error::NotSupported` boundaries.
- Add `monio::capabilities()`, `InputCapabilities`, `CaptureScope`, and `InjectionAuthorization` for compile-time backend capability and injection-authorization introspection.
- Add a cross-platform GPUI example app under `examples/gpui-app/` (isolated Cargo workspace, `gpui-component` 0.9.0, Desktop + HarmonyOS).
- Scope `futures-util` to Linux `target_os` dependencies to eliminate unused-dependency warnings on non-Linux targets.

## 0.2.0

- Fix macOS synthetic dragging: pointer moves now emit the appropriate drag event while a simulated mouse button is held. Track click counts for repeated clicks.
- Add relative pointer motion/capture and input-origin metadata, with platform-specific behavior and limitations documented in the input provenance handoff.
- Add macOS text input, phased scrolling, trackpad gestures, and media-key simulation.
- Add an experimental HarmonyOS PC/2-in-1 backend. It is compile-checked, not device-tested.

### Migrating from 0.1.x

- `Event` has an `origin` field. Prefer constructors; update struct literals with `InputOrigin::Unknown` when provenance is unavailable.
- `MouseData` has an optional `relative` field. Update struct literals with `None` when relative motion is unavailable.
- `Error` adds `RelativePointerCaptureAlreadyActive`; exhaustive matches must handle the new variant.
- Backend capabilities are not identical. Consult the platform documentation before relying on provenance, pointer capture, or experimental platform support.

### Packaging

- Include the full Apache-2.0 license and restrict the crate archive to library source, examples, assets, and relevant documentation.
