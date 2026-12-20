---
name: monio
description: Use the Rust monio crate for global input hooks, drag-aware mouse tracking, event simulation, grabbing, channel-based consumption, and optional macros/statistics features.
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

## Screen recording: cursor and zoom troubleshooting

Recordings are `<id>.rec/` folders with `manifest.json`, `video.mp4` and, for the `separate` and `both` cursor modes, `pointer.json`. The confirm commands below only read those files. `<rec>` is the recording folder.

Cursor modes: `embedded` (default for RPC and MCP) keeps the cursor in the video pixels. `separate` (Studio default) records a clean video and a pointer track, and the cursor is drawn at export. `both` keeps the cursor in the video and also records the track for auto zoom.

Zoom edits: a zoom you change by hand (start, end, scale, focus) becomes `manual`. "Generate from clicks" skips any generated zoom that overlaps a manual one, so it does not stack a new zoom over an edited one. Use "Remove automatic zooms" to clear only the generated ones.

### The exported video has no cursor
- Symptom: the video file you play or share has no pointer, or the Studio export shows no cursor.
- Cause: a `separate` recording was taken straight from `video.mp4`, which never contains the cursor, or it was exported by a Studio build that predates the pointer track.
- Confirm: `grep -o '"cursorInVideo"[^,}]*' <rec>/manifest.json`. `false` means the cursor is not in the pixels.
- Fix: open the recording in the current MonioStudio Edit page and export there. The raw `video.mp4` is never edited. Do not change `cursorInVideo` by hand.

### "Generate from clicks" made no zooms
- Symptom: the Zoom card has no automatic regions after Generate from clicks.
- Cause: the pointer track has no clicks, or the pointer stayed on another display during the whole take, so no sample is visible.
- Confirm: `/usr/bin/python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); s=d.get("samples") or []; print("clicks:", len(d.get("clicks") or []), "visible samples:", sum(1 for x in s if x.get("visible") is not False))' <rec>/pointer.json`. Zero clicks, or zero visible samples, explains it.
- Fix: record again with clicks inside the captured display or window. Clicks outside the target are not recorded by design. If there are zooms you edited by hand, they stay as they are.

### The cursor controls are disabled
- Symptom: Show cursor, Shape and Size are greyed out on the Edit page.
- Cause: the recording has the cursor in its video pixels (`cursorInVideo` is `true` or missing), so its shape and size cannot change.
- Confirm: `grep -o '"cursorInVideo"[^,}]*' <rec>/manifest.json`. A missing key or `true` means embedded.
- Fix: record again with the cursor mode `separate` or `both`. An existing embedded recording stays as it is.

### The cursor is always an arrow
- Symptom: the cursor is an arrow everywhere, including over text and links, while Shape is Auto.
- Cause: this macOS version returned no cursor shape, or the take was recorded before cursor kinds were written. Kinds are stored only when they are not an arrow, so a plain arrow looks the same as an unknown shape.
- Confirm: `/usr/bin/python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print("kinds:", sorted({x.get("kind") or "arrow" for x in d.get("samples") or []}))' <rec>/pointer.json`. Only `arrow` means the shape was not read.
- Fix: choose the shape by hand (Hand or Dot) in the Shape picker. Recording again on the same macOS version confirms whether the shape reader works there.

### The cursor is in the wrong place after the window was resized while recording
- Symptom: after a window was resized during a take, the cursor and zooms drift from the target.
- Cause: known limit. The pointer is mapped with the window bounds read during the take, and how the capture scales a window that is resized mid-take is not verified. The track stores the size at the start only, so the mapping can be wrong after a resize.
- Confirm: `grep -o '"space"[^}]*}' <rec>/pointer.json` shows the size at the start only.
- Fix: none yet. Record with the window at its final size, or record the display instead.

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

