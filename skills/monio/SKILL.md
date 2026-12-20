---
name: monio
description: Use the Rust monio crate for global input hooks, drag-aware mouse tracking, event simulation, grabbing, channel-based consumption, and optional macros/statistics features; and the native host for screen recording, editing/export, agent demo cursors and embedding monio in an app.
---

# monio

Use this skill when working with the [`monio`](https://crates.io/crates/monio) Rust crate for cross-platform input hooks and simulation.

Always start by checking `examples/*.rs` in the repository for the complete pattern and platform notes.

## Core entry points

- `listen(callback)` / `grab(callback)` for direct callback-based hooks
- `channel::listen_channel` (sync) and `channel::listen_async_channel` (tokio) for non-blocking processing
- `Hook::new()` + `run_async` + `stop` for explicit lifecycle control
- `mouse_*` and `key_*` helpers for event simulation

## Example-guided workflows

### 1) Basic event logging
- File: `examples/basic.rs`
- Use `listen(|event| match event.event_type { ... })` to inspect `KeyPressed`, `MouseDragged`, `MouseMoved`, wheel, clicked, and other events.

### 2) Drag detection
- File: `examples/drag_detection.rs`
- Confirm `MouseDragged` is emitted only while a button is held by tracking `MousePressed` → movement transitions.

### 3) Channel-based hooks
- File: `examples/channel_sync.rs`: background worker via `listen_channel` and timed/non-blocking reads
- File: `examples/channel_async.rs`: async stream via `listen_async_channel`, `tokio::select!`, and heartbeats

### 4) Input simulation
- File: `examples/simulate.rs`
- Use `mouse_move`, `mouse_click`, `key_press`, `key_release`, and `key_tap` for automation scripts.

### 5) Global grab / blocking events
- File: `examples/grab.rs`
- Return `None` from `grab` callback to consume an event; return `Some(event)` to pass through.

### 6) Display and position queries
- File: `examples/display.rs`: `displays`, `primary_display`, `system_settings`
- File: `examples/mouse_position.rs`: `mouse_position`, `display_at_point`

### 7) Recorder + statistics
- File: `examples/recorder.rs` (requires `recorder` feature)
- File: `examples/statistics.rs` (requires `statistics` feature)

### 8) Terminal TUI / richer UI handling
- File: `examples/tui_key_displayer.rs`
- Useful reference for threaded event forwarding and rendering live event state.

### 9) Recording a demo of agent work (native host, MCP)
Goal: a video where a cursor visibly travels to each thing the agent clicks. Pick a cursor mode per call with `cursorMode`.
Build and start a real macOS host first (the person running it must have granted Screen Recording and Accessibility by hand):
```sh
cd native && cargo build -p monio-native-host -p monio-native-client --features monio-native-host/record,monio-native-client/record
for p in monio-capture-helper monio-ui-tree-helper monio-input-helper monio-record-helper; do
  swift build -c release --package-path ../swift --product $p; done
H="$PWD/../swift/.build/release"; mkdir -m 700 /ABS/run /ABS/recordings
target/debug/monio-host --runtime-dir /ABS/run --approve APPNAME \
  --grant screen.read,ui.read,input.control,screen.record \
  --helper $H/monio-capture-helper --ui-tree-helper $H/monio-ui-tree-helper --input-helper $H/monio-input-helper \
  --record-provider real --record-helper $H/monio-record-helper --recordings-dir /ABS/recordings --record-indicator stderr
```
Use a debug host: a release host refuses the `stderr` indicator, and recording needs one. This exact chain has not been
run on a real screen; the virtual mode is verified with simulated providers only.

1. Start the MCP server with the tools the demo needs, for example
   `monio --runtime-dir DIR mcp --tools monio_list_targets,monio_get_window_state,monio_click,monio_drag,monio_move,monio_type_text,monio_record_start,monio_record_stop`
2. `monio_list_targets`, then `monio_record_start {target, cursor: "separate", pointer: "virtual"}`. The video is clean and
   the pointer track is written only from the agent's own actions; the user's real mouse is never recorded.
3. Act as usual: `monio_click`, `monio_drag`, `monio_scroll`, `monio_type_text`. While the recording runs the default mode
   is `virtual`: delivery stays in the background and each result says `track: "written"`. Use `monio_move {target, x, y}`
   to glide the cursor somewhere without clicking (for example to point at a result).
4. `monio_record_stop {recordingId}`. The take is `/ABS/recordings/<id>.rec`. Add the cursor style, click rings, auto
   zoom and a backdrop and export, in the MonioStudio Edit page or headless (section 10).
- `cursorMode: "foreground"` instead drives the REAL pointer and activates the window (like a person). Only when the
  user agrees: the host operator adds `--grant input.control.foreground` and the MCP server is started with
  `--allow-foreground`. Any recording mode (`sampled` pointer) then shows the real movement.
- Never branch on error text: read `code` and `reason` (`virtualPointerNeedsSeparateCursor`, `noVirtualRecording`,
  `notGranted`, `targetNotFrontmost`).

Cursor and zoom problems in screen recordings: see the `monio-debug` skill.

### 10) Edit and export a recording without a GUI (macOS)
```sh
swift build -c release --package-path swift --product monio-render
swift/.build/release/monio-render inspect take.rec
swift/.build/release/monio-render autozoom take.rec          # writes take.edit.json beside the recording
swift/.build/release/monio-render frame take.rec --at 2 --out preview.png
swift/.build/release/monio-render export take.rec --out demo.mp4
swift/.build/release/monio-render mcp --root /ABS/recordings  # stdio MCP for agents
```
It needs no macOS permission and never writes inside a `.rec` folder. Backdrops (`background`, `gradient`,
`backgroundImage`), `cursor` (`style`, `scale`, `clickEffect`, `smoothing`) and `zoomRegion` (`follow`) are fields of
`edit.json`: schema in `swift/Sources/MonioRenderKit/README.md`. There is no Windows or Linux editor.

### 11) Embedding monio in an app
- Input hooks and injection: the `monio` crate (or Swift `MonioInput`) in your process.
- Screen/window capture, recording, accessibility tree, permission status: a private `monio-host` in your app, called
  through the Rust, TypeScript (`bindings/ts`) or Swift (`MonioHostClient`, `MonioHostHandle`) client; feature-detect
  with `host.describe`. Swift-only apps can also link `MonioCapture` and `MonioPermissionKit`.
- Build your own screenshot/recording UI, recording indicator and approval UI.
- Platform and permission table: "Embedding monio in your app" in the repository `README.md`.

## Quick snippets

```rust
use monio::{Event, EventType, listen};

listen(|event: &Event| {
    if event.event_type == EventType::MouseDragged {
        if let Some(mouse) = &event.mouse {
            println!("drag at ({}, {})", mouse.x, mouse.y);
        }
    }
})
```

```rust
use monio::{key_tap, Key};

key_tap(Key::KeyA)?; // emits a full tap
```

