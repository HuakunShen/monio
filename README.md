<p align="center">
  <a href="https://huakunshen.github.io/monio/">
    <img src="assets/monio-hero.webp" alt="Monio: a precision keyboard and mouse connected by luminous input trails" width="100%" />
  </a>
</p>

<h1 align="center">monio</h1>

<p align="center"><strong>Listen. Intercept. Simulate. Replay.</strong></p>

<p align="center">
  A cross-platform native keyboard &amp; mouse input toolkit for Rust.<br />
  Global hooks, true drag detection, event injection, recording, and more.
</p>

<p align="center">
  <a href="https://crates.io/crates/monio"><img alt="crates.io" src="https://img.shields.io/crates/v/monio?style=flat-square&label=crates.io&color=3da874" /></a>
  <a href="https://docs.rs/monio"><img alt="docs.rs" src="https://img.shields.io/docsrs/monio?style=flat-square&color=3da874" /></a>
  <a href="LICENSE"><img alt="Apache 2.0" src="https://img.shields.io/badge/license-Apache--2.0-182920?style=flat-square" /></a>
  <a href="https://deepwiki.com/HuakunShen/monio"><img alt="DeepWiki" src="https://deepwiki.com/badge.svg" /></a>
</p>

<p align="center">
  <a href="https://huakunshen.github.io/monio/"><strong>🌐 Interactive website</strong></a>
  &nbsp;·&nbsp;
  <a href="https://docs.rs/monio">API docs</a>
  &nbsp;·&nbsp;
  <a href="https://crates.io/crates/monio">Rust crate</a>
  &nbsp;·&nbsp;
  <a href="https://github.com/HuakunShen/monio-napi">Node.js / Electron bindings</a>
  &nbsp;·&nbsp;
  <a href="swift/README.md">Swift package</a>
</p>

---

| **01 · Observe** | **02 · Intercept** | **03 · Simulate** | **04 · Replay** |
| :--- | :--- | :--- | :--- |
| Listen to global keyboard, mouse, scroll, and supported gestures. | Grab input and selectively prevent events from reaching other apps. | Inject keyboard and mouse events, including relative pointer motion. | Record macros and analyze input statistics with optional features. |

### Platform support

| Platform | Backend | Status / notes |
| :--- | :--- | :--- |
| **macOS** | Core Graphics event taps | Native hooks and simulation; Accessibility permission required |
| **Windows** | Low-level input hooks | Native hooks and simulation; some injections may require elevation |
| **Linux · X11** | XRecord, XGrab, XI2, XTest | Default Linux backend; system X11 libraries required |
| **Linux · Wayland** | evdev / uinput | Supported via opt-in `evdev` feature; requires device permissions |
| **HarmonyOS PC / 2-in-1** | Input Kit + Display Manager | Linked & emulator-tested (`MateBook Pro` 2-in-1); live monitor/hook capture awaits signed ACL permissions |

**Support varies by feature and backend.** See [Platform Notes](#platform-notes) for limitations, permissions, and setup details.

**Get started:** `cargo add monio` · [Read the quick start](#quick-start) · [Explore the examples](#examples)

## Features

- **Cross-platform**: macOS, Windows, Linux (X11/evdev), and HarmonyOS PC/2in1
- **Proper drag detection**: Distinguishes `MouseDragged` from `MouseMoved` events
- **Event grabbing**: Block events from reaching other applications (global hotkeys)
- **Remote pointer capture**: Explicitly decouple macOS mouse motion from the local cursor
- **Async/Channel support**: Non-blocking event receiving with std or tokio channels
- **Event recording & playback**: Record and replay macros (requires `recorder` feature)
- **Input statistics**: Analyze typing speed, mouse distance, etc. (requires `statistics` feature)
- **Display queries**: Get monitor info, DPI scale, system settings (multi-monitor support)
- **Rust API**: Native platform bindings behind one cross-platform interface
- **Event simulation**: Programmatically generate absolute or relative keyboard and mouse events
- **Text input**: Commit arbitrary strings, including what an input method produces (macOS)
- **Trackpad input**: Phased two-axis scrolling, pinch, rotate and smart zoom (macOS; phased scrolling also on HarmonyOS)
- **Media keys**: Volume, brightness and playback, with the system's on-screen overlay (macOS, HarmonyOS)
- **Thread-safe**: Atomic state tracking for reliable button/modifier detection

## The Problem This Solves

Most input hooking libraries report all mouse movement as `MouseMoved`, even when buttons are held down. This makes implementing drag-and-drop, drawing applications, or gesture recognition difficult.

**Monio** tracks button state globally and emits `MouseDragged` events when movement occurs while any mouse button is pressed:

![Monio drag lifecycle: press, drag, drag, release](assets/monio-drag-detection.svg)

Unlike a plain mouse-move hook, you can distinguish a deliberate drag from an ordinary pointer movement.

## Installation

Add to your `Cargo.toml`:

```toml
[dependencies]
monio = "0.2"
```

### Feature Flags

```toml
# Default (X11 on Linux)
monio = "0.2"

# Async channel support with Tokio
monio = { version = "0.2", features = ["tokio"] }

# Event recording and playback (macro scripts)
monio = { version = "0.2", features = ["recorder"] }

# Input statistics collection
monio = { version = "0.2", features = ["statistics"] }

# All features
monio = { version = "0.2", features = ["tokio", "recorder", "statistics"] }

# Linux: evdev support (works on X11 AND Wayland)
monio = { version = "0.2", features = ["evdev"], default-features = false }

# Linux: Wayland portal/libei proof-of-concept dependencies
monio = { version = "0.2", features = ["wayland-portal"], default-features = false }
```

Linux X11 builds require the X11, Xi, and Xtst development packages:

```bash
# Debian/Ubuntu build host
sudo apt install libx11-dev libxi-dev libxtst-dev
```

The default Linux binary is dynamically linked to `libX11.so.6`,
`libXi.so.6`, and `libXtst.so.6`. Desktop distributions normally already
install the runtime libraries. A `.deb`/`.rpm` should declare them as runtime
dependencies; a self-contained application format may bundle them. XI2 itself
is an X-server extension, not a separate application the user must start.

### AI agent skill

Install the monio skill so agents can provide usage guidance from this repo:

```bash
npx skills add https://github.com/HuakunShen/monio/skills --skill monio
```

### Swift package (Apple platforms)

`swift/` holds **MonioInput**, a native Apple input layer — capture, injection,
display enumeration and self-injection provenance — that is a sibling of the
Rust crate rather than a binding to it. The two share a contract (the same
neutral key vocabulary, the same provenance scheme), not code, so a Swift head
and a Rust head on the same Mac agree key for key. See
[`swift/README.md`](swift/README.md).

### Native host: sidecar, clients and agent cursor (`native/`, `bindings/ts/`)

For apps that need to read pixels of specific, approved windows (and show what an AI agent is doing), this repo also
holds a cua-style **sidecar**: `monio-host` (Rust, headless) with a Rust client, a pure TypeScript client, a `monio`
command-line client, a Swift ScreenCaptureKit helper, permission and approval UI, and a Swift **agent cursor**
overlay (click-through, glowing, with states, status text, glyphs, motion and click effects). It is designed to be
embedded or copied into your app and changed freely. Start with [`native/README.md`](native/README.md) (status,
honest results) and the `monio-native` skill:

```bash
npx skills add https://github.com/HuakunShen/monio/skills --skill monio-native
```

Quick try (macOS): build, start a host with simulated windows, then use the CLI.

```bash
cd native && cargo build --workspace
target/debug/monio-host --runtime-dir /tmp/mh --synthetic --approve all --grant screen.read &
target/debug/monio --runtime-dir /tmp/mh targets
target/debug/monio --runtime-dir /tmp/mh read 0 --out frame.bin
cd ../swift && swift run monio-cursor demo      # the agent cursor
```

Windows and Linux providers (`native/windows`, `native/linux`) cover only part of the capability groups; see
[`native/PARITY.md`](native/PARITY.md). The recording editor described below is macOS only.

### Screen recordings, editor and agent demos (macOS)

- **Record** (host group `record`, off by default): `cursor` is `embedded` (default over RPC/MCP), `separate` (clean video
  plus a `pointer.json` track; MonioStudio's default) or `both`. Keys are never recorded.
- **Edit and export**: a drawn cursor (shape, size, show/hide), click rings, cursor smoothing, automatic zoom from clicks
  and follow zoom, and a colour, gradient, image or desktop-picture backdrop. Trim, cut, speed, crop and annotations too.
  Use the MonioStudio Edit page (`swift run --package-path swift monio-studio`), the `MonioEditorCore` /
  `MonioEditorRender` libraries, or the headless CLI and stdio MCP server
  [`monio-render`](swift/Sources/MonioRenderKit/README.md):

  ```bash
  swift build -c release --package-path swift --product monio-render
  swift/.build/release/monio-render autozoom take.rec
  swift/.build/release/monio-render export take.rec --out demo.mp4
  swift/.build/release/monio-render mcp --root /ABSOLUTE/PATH/recordings
  ```

- **Agent demos** (MCP): input tools take `cursorMode`. `background` (default) does not move the real pointer. `virtual`
  keeps delivery in the background and writes an eased cursor path into a recording started with
  `pointer: "virtual"`; `monio_move` moves only that drawn cursor. `foreground` activates the window and moves the real
  pointer; it needs the host grant `input.control.foreground` and `monio mcp --allow-foreground`. Commands are in
  [`native/README.md`](native/README.md).

Status: the virtual and foreground modes are covered by tests with simulated providers. The full `monio mcp` virtual
chain on a real screen recording and the foreground path have not been run on a real machine. MonioStudio's Record page
currently records synthetic frames only. There is no Windows or Linux recording editor.

## Embedding monio in your app

Pick the lowest layer that covers the need. On macOS, permissions belong to the app macOS holds responsible for the
process; that a spawned host or helper is charged to your bundle is not verified, so test it in your signed build.

| Need | Use | Platforms and permission |
| :--- | :--- | :--- |
| Global input listen, grab, inject | Rust crate `monio` in your process, or Swift product `MonioInput` | Crate: table above. Swift: macOS 13+. macOS needs Accessibility |
| Click, type, scroll in one approved window (agents) | Host RPC `input.act` | macOS (others: `native/PARITY.md`). Accessibility |
| Window frames | Host `targets.*` and frame subscription, or Swift `MonioCapture` | macOS; the host also has Linux X11. Screen Recording |
| Display or region screenshot | Host group `display` (`display.capture`, `display.snapshot`) | macOS, Linux X11. Screen Recording on macOS |
| Screen recording | Host group `record` (`record.start` ...) with `monio-record-helper`. `MonioRecorder` is only the file writer: you feed it buffers | macOS. Screen Recording, Microphone |
| Edit and export a recording | Swift `MonioEditorCore` + `MonioEditorRender`, or `monio-render` as a subprocess | macOS. No permission |
| Accessibility tree | Host RPC `ui.snapshot`, `ui.element` (group `ui-tree`); there is no Swift library product | macOS (others: `native/PARITY.md`). Accessibility |
| Permission status | Host RPC `permissions.check`, or Swift `MonioPermissionKit` (`MonioConsent` for read-only checks) | macOS; other systems report not applicable or unsupported |

- **Host clients**: Rust `monio-native-client` (`native/client`), TypeScript `bindings/ts` (Node 22.18+), Swift
  `MonioHostClient`. `HostHandle` in each (Swift product `MonioHostHandle`) starts and restarts a private `monio-host`
  from your app bundle. These are used from a checkout (a path dependency such as `.package(path: ".../monio/swift")`);
  call `host.describe` first and feature-detect.
- **Recording indicator**: the host refuses to record without one. The `monio-host` command line offers only a
  debug-build `stderr` indicator, so a shipping app installs its own through `RecordConfig.indicator` of
  `monio-native-host`.
- **Build yourself**: your screenshot and recording UI, the recording indicator and controls, window approval, and where
  files go (`record.release` hands a finished recording to you). `MonioPickerUI` (region selection) and
  `MonioPermissionGuide` are optional pieces; MonioStudio and the sample apps are reference code.

More on trimming builds and host lifetime: [`native/EMBEDDING.md`](native/EMBEDDING.md).

## Ecosystem

| Project | What it provides |
| :--- | :--- |
| **[monio-napi](https://github.com/HuakunShen/monio-napi)** | Node.js N-API bindings for using Monio from JavaScript/TypeScript, including Electron apps |
| **[MonioInput for Swift](swift/README.md)** | A native Apple input layer sharing Monio's key vocabulary and provenance contract (a sibling implementation, not Rust bindings) |
| **[tauri-plugin-user-input](https://github.com/kunkunsh/tauri-plugin-user-input)** | Global keyboard and mouse hooks exposed to Tauri desktop apps |

The Rust library is published as **[monio on crates.io](https://crates.io/crates/monio)**. For interactive visual explanations and demos, visit the **[Monio website](https://huakunshen.github.io/monio/)**.

## Quick Start

### Listening for Events

```rust
use monio::{listen, Event, EventType};

fn main() {
    listen(|event: &Event| {
        match event.event_type {
            EventType::KeyPressed => {
                if let Some(kb) = &event.keyboard {
                    println!("Key pressed: {:?}", kb.key);
                }
            }
            EventType::MouseDragged => {
                if let Some(mouse) = &event.mouse {
                    println!("Dragging at ({}, {})", mouse.x, mouse.y);
                }
            }
            EventType::MouseMoved => {
                if let Some(mouse) = &event.mouse {
                    println!("Moved to ({}, {})", mouse.x, mouse.y);
                }
            }
            _ => {}
        }
    }).expect("Failed to start hook");
}
```

### Grabbing Events (Block Keys/Mouse)

Use `grab()` to intercept events and optionally prevent them from reaching other applications.
Return `None` to consume an event, or `Some(event)` to pass it through.

```rust
use monio::{grab, Event, EventType, Key};

fn main() {
    grab(|event: &Event| {
        // Block the F1 key
        if event.event_type == EventType::KeyPressed {
            if let Some(kb) = &event.keyboard {
                if kb.key == Key::F1 {
                    println!("Blocked F1!");
                    return None; // Consume - don't pass to other apps
                }
            }
        }
        Some(event.clone()) // Pass through
    }).expect("Failed to start grab");
}
```

**Platform Support for Grabbing:**

| Platform      | Grab Support | Notes                                               |
| ------------- | ------------ | --------------------------------------------------- |
| macOS         | ✅ Full      | Via CGEventTap                                      |
| Windows       | ✅ Full      | Via low-level hooks                                 |
| Linux/X11     | ✅ Active    | XGrab + XI2 RawMotion and gesture replay            |
| Linux/Wayland | ✅ evdev     | Privileged device access; compositor compatibility varies |

On Windows, ordinary `listen()` keeps reporting absolute motion with
`mouse.relative == None`. During `grab()`, Monio combines
`WH_KEYBOARD_LL`/`WH_MOUSE_LL` suppression with mouse Raw Input. Conventional
relative mice and touchpads therefore report absolute `x`/`y` plus unclipped
raw deltas in `mouse.relative`; `MouseDragged` still follows held-button
state. Passing such an event replays the captured delta with privately tagged
relative `SendInput`, while consuming it leaves the local pointer suppressed.
`mouse_move_relative()` also uses native signed relative `SendInput`.

Windows Raw Input registration is process-global per device class. A grab
temporarily owns this process's mouse registration and restores the prior
registration on exit; it does not take Raw Input away from other processes.
Use the physical diagnostic for screen-edge, drag, and local pass-through
acceptance:

```powershell
cargo run --example windows_relative_grab_detection -- --pass-through
```

For a CrossFlow/Synergy-style product, run the native Rust agent in every
logged-in interactive user session, not as an interactive session-0 service.
Windows hooks are scoped to a desktop/session, `SendInput` is limited by UIPI
against higher-integrity targets, and lock/UAC secure desktops are outside the
normal desktop capture path. The product must treat those transitions as
explicit release/reconnect states. The host executable should declare
`PerMonitorV2` DPI awareness in its application manifest so low-level-hook,
cursor, and display coordinates share one physical screen coordinate space;
Monio does not mutate this process-global application policy from a library.

On Linux/X11, ordinary `listen()` keeps reporting absolute motion.
`grab()` requires XI2 2.1+ and attaches raw relative deltas to
`mouse.relative`. Those deltas come from XI2 raw motion rather than being
derived from cursor coordinates that may be clipped at a screen edge. Native
edge behavior passed on GNOME X11; validate other X11 environments separately:

```rust
use monio::{Event, EventType, grab};

grab(|event: &Event| {
    if matches!(event.event_type, EventType::MouseMoved | EventType::MouseDragged)
        && let Some(relative) = event.mouse.as_ref().and_then(|mouse| mouse.relative)
    {
        println!("relative: {}, {}", relative.delta_x, relative.delta_y);
        return None; // consume locally while forwarding to a remote computer
    }
    Some(event.clone())
})?;
# Ok::<(), monio::Error>(())
```

### Channel-Based Listening (Non-Blocking)

For background processing, use channels instead of callbacks:

```rust
use monio::channel::listen_channel;
use monio::EventType;
use std::time::Duration;

fn main() {
    // Start hook with bounded channel (capacity 100)
    let (handle, rx) = listen_channel(100).expect("Failed to start hook");

    // Process events without blocking
    loop {
        match rx.recv_timeout(Duration::from_millis(100)) {
            Ok(event) => {
                if event.event_type == EventType::KeyPressed {
                    println!("Key pressed!");
                }
            }
            Err(_) => {
                // Timeout - do other work
            }
        }
    }
}
```

With Tokio (requires `tokio` feature):

```rust
use monio::channel::listen_async_channel;

#[tokio::main]
async fn main() {
    let (handle, mut rx) = listen_async_channel(100).unwrap();

    while let Some(event) = rx.recv().await {
        println!("{:?}", event.event_type);
    }
}
```

### Simulating Events

```rust
use monio::{
    key_tap, mouse_click, mouse_move, mouse_move_relative, Button, Key,
};

fn main() -> monio::Result<()> {
    // Move mouse to position
    mouse_move(100.0, 200.0)?;

    // Or move by an offset
    mouse_move_relative(20.0, -10.0)?;

    // Click
    mouse_click(Button::Left)?;

    // Type a key
    key_tap(Key::KeyA)?;

    Ok(())
}
```

### Typing Text (macOS)

`simulate`, `key_tap` and friends inject key *positions*, resolved through the
active layout. That cannot express what an input method commits: there is no key
position for `好`. `type_text` is a separate entry point for committed text.

```rust
monio::type_text("你好 🌍")?;
```

### Scrolling, Gestures & Media Keys (macOS)

Trackpad-shaped input, which a wheel notch cannot describe:

```rust
use monio::{
    magnify, media_key, rotate, scroll, smart_magnify,
    GesturePhase, MediaKey, ScrollPhase,
};

fn main() -> monio::Result<()> {
    // Two-axis scroll carrying its gesture phase, which is what drives
    // rubber-banding, snapping and smooth versus stepped scrolling.
    scroll(0.0, -12.0, ScrollPhase::Began)?;
    scroll(0.0, -30.0, ScrollPhase::Changed)?;
    scroll(0.0, 0.0, ScrollPhase::Ended)?;

    // Pinch and twist. Neither carries coordinates: the application zooms
    // around the pointer, so move the cursor first to zoom somewhere specific.
    magnify(0.1, GesturePhase::Changed)?;
    rotate(15.0, GesturePhase::Changed)?;
    smart_magnify()?; // the two-finger double tap

    // Injecting the key rather than setting the level is what draws the
    // on-screen overlay — often a remote user's only acknowledgement.
    media_key(MediaKey::VolumeUp)?;

    Ok(())
}
```

A scroll phase is a label, not a motor: marking events as momentum does not make
the system generate any, so a caller that wants a flick to keep going has to
keep sending.

| API | macOS | Windows | X11 | Wayland |
| --- | --- | --- | --- | --- |
| `type_text` | ✅ | ❌ | ❌ | unsolved — libei has no text protocol |
| `scroll` with phases | ✅ | ❌ | ❌ | ❌ |
| `magnify` / `rotate` / `smart_magnify` | ✅ | ❌ | ❌ | ❌ |
| `media_key` | ✅ | ❌ | ❌ | ❌ |

Unimplemented platforms return `Error::NotSupported` naming what the
implementation would need, rather than silently dropping the call. The
`monio::text`, `monio::scroll`, `monio::gesture` and `monio::media` module docs
carry the per-platform detail.

### Using the Hook Struct (Non-blocking)

```rust
use monio::{Hook, Event};
use std::thread;
use std::time::Duration;

fn main() -> monio::Result<()> {
    let hook = Hook::new();

    // Start in background thread
    hook.run_async(|event: &Event| {
        println!("{:?}", event.event_type);
    })?;

    // Do other work...
    thread::sleep(Duration::from_secs(10));

    // Stop the hook
    hook.stop()?;

    Ok(())
}
```

### Display & System Properties

Query display information and system settings:

```rust
use monio::{displays, primary_display, system_settings};

fn main() -> monio::Result<()> {
    // Get all displays
    let all_displays = displays()?;
    for display in all_displays {
        println!("Display {}: {}x{} @ {:?}Hz",
            display.id,
            display.bounds.width,
            display.bounds.height,
            display.refresh_rate
        );
    }

    // Get primary display
    let primary = primary_display()?;
    println!("Primary scale factor: {}", primary.scale_factor);

    // Get system settings
    let settings = system_settings()?;
    println!("Double-click time: {:?}ms", settings.double_click_time);

    Ok(())
}
```

### Recording & Playback (Macros)

Record user actions and replay them later (requires `recorder` feature):

```rust
use monio::recorder::{EventRecorder, Recording};
use std::time::Duration;

fn main() -> monio::Result<()> {
    // Record for 5 seconds
    println!("Recording for 5 seconds...");
    let recording = EventRecorder::record_for(Duration::from_secs(5))?;
    recording.save("macro.json")?;

    // Playback with original timing
    println!("Replaying...");
    let recording = Recording::load("macro.json")?;
    recording.playback()?;

    // Or playback at 2x speed
    recording.playback_with_speed(2.0)?;

    Ok(())
}
```

### Input Statistics

Collect and analyze input patterns (requires `statistics` feature):

```rust
use monio::statistics::StatisticsCollector;
use std::time::Duration;

fn main() -> monio::Result<()> {
    println!("Collecting statistics for 60 seconds...");

    let stats = StatisticsCollector::collect_for(Duration::from_secs(60))?;

    println!("{}", stats.summary());
    println!("Typing speed: {:.1} keys/min", stats.keys_per_minute());
    println!("Mouse distance: {:.0} pixels", stats.total_mouse_distance);

    if let Some((key, count)) = stats.most_frequent_key() {
        println!("Most pressed key: {:?} ({} times)", key, count);
    }

    if stats.needs_break(Duration::from_secs(30)) {
        println!("You've been typing for 30+ seconds. Consider taking a break!");
    }

    Ok(())
}
```

## Event Types

| Event Type      | Description                                 |
| --------------- | ------------------------------------------- |
| `HookEnabled`   | Hook started successfully                   |
| `HookDisabled`  | Hook stopped                                |
| `KeyPressed`    | Key pressed down                            |
| `KeyReleased`   | Key released                                |
| `KeyTyped`      | Character typed (after dead key processing) |
| `MousePressed`  | Mouse button pressed                        |
| `MouseReleased` | Mouse button released                       |
| `MouseClicked`  | Button press + release without movement     |
| `MouseMoved`    | Mouse moved (no buttons held)               |
| `MouseDragged`  | Mouse moved while button held               |
| `MouseWheel`    | Scroll wheel rotated                        |

### Input provenance

Every `Event` includes an `origin: InputOrigin`. Treat
`InputOrigin::Unknown` as an honest lack of evidence, not as proof that the
event came from physical hardware.

On macOS and Windows, every event injected through Monio's simulation API
carries a random process-session tag. macOS stores it in
`CGEventField::EventSourceUserData` and also validates
`CGEventField::EventSourceUnixProcessID`. Windows stores a 32-bit tag in
`KEYBDINPUT::dwExtraInfo` or `MOUSEINPUT::dwExtraInfo` and accepts it only when
the low-level hook also reports `LLKHF_INJECTED` or `LLMHF_INJECTED`.

The Linux evdev backend creates one process-scoped uinput device before
capture enumeration and retains the exact character-device number of its
`/dev/input/event*` node. Listen mode classifies events from that live device
as `ThisMonioSession`; grab mode excludes the device to prevent pass-through
events from feeding back into the grab loop. Device names are not used as
identity:

```rust
use monio::Event;

fn handle(event: &Event) {
    if event.is_from_this_monio_session() {
        // Monio injected this event in the current process session.
        // Do not re-transmit it as local input.
        return;
    }

    // The event is untagged or its origin is otherwise unknown.
}
```

This is a non-authenticating feedback-loop marker for Monio's own injected
input, not a security or authorization boundary. It does not prove that an
untagged event is physical: another program may synthesize an untagged event,
and privileged, Accessibility-authorized, or suitably positioned software may
be able to imitate source metadata. Other Linux devices remain `Unknown`. The
X11 backend instead keeps one process-scoped XTest client and has XRecord
correlate that client's `XTestFakeInput` requests with the resulting device
events in server order. It can therefore classify Monio's own XTest key,
button, wheel, and pointer events without access to `/dev/input` or
`/dev/uinput`. Requests from other X11 clients and unmatched events remain
`Unknown`.

HarmonyOS Input Kit monitor/hook callbacks do not expose evidence sufficient
to identify this Monio process as the injector. All captured HarmonyOS events
therefore remain `InputOrigin::Unknown`; simultaneous capture and
retransmission must not assume that self-injected events can be filtered.

Run the native macOS, Windows, or Linux/X11 diagnostic. macOS requires
Accessibility permission:

```bash
cargo run --example synthetic_input_detection
```

The command exits unsuccessfully unless the synthesized keyboard and mouse
events are all observed as `Injected { injector: ThisMonioSession }`.

For the platform mechanisms, current verification status, unresolved
hypotheses, and native experiment requirements, see
[`docs/input-provenance-cross-platform-handoff.md`](docs/input-provenance-cross-platform-handoff.md).

## Platform Notes

### Cross-platform relative pointer API

CrossFlow can consume one event shape without platform-specific branches:

```rust
if let Some(mouse) = &event.mouse
    && let Some(relative) = mouse.relative
{
    route_pointer_delta(relative.delta_x, relative.delta_y);
}
```

`MouseData::x/y` remain available as absolute compatibility coordinates.
macOS `listen()` and `grab()`, Linux evdev, and Linux X11 `grab()` populate
`MouseData::relative`. Linux X11 `listen()` and the current Windows low-level
hook leave it as `None`. `mouse_move_relative()` is the matching
platform-neutral injection API.

For a remote-active CrossFlow source, own cursor decoupling separately from the
hook:

```rust
use monio::{Event, EventType, Hook, RelativePointerCapture};

let capture = RelativePointerCapture::acquire()?;
let hook = Hook::new();
hook.grab_async(|event: &Event| {
    if matches!(event.event_type, EventType::MouseMoved | EventType::MouseDragged)
        && let Some(relative) = event.mouse.as_ref().and_then(|mouse| mouse.relative)
    {
        route_pointer_delta(relative.delta_x, relative.delta_y);
    }

    None // the active remote route owns local input
})?;

// When the route returns local:
capture.release()?;
hook.stop()?;
# Ok::<(), monio::Error>(())
# fn route_pointer_delta(_: f64, _: f64) {}
```

`RelativePointerCapture` is process-exclusive and RAII-based. On macOS it
saves the cursor position, hides the cursor, and disassociates physical mouse
motion from the visible cursor. Explicit release, `Drop`, and hook/channel
shutdown all attempt to re-associate, restore, and show the cursor. Generic
`grab()` never enables this behavior implicitly.

On Linux the lease is a no-op: X11 `grab()` already obtains XI2 RawMotion and
evdev already receives kernel `REL_X/REL_Y`. The lease does not start a hook;
the caller still chooses the appropriate capture backend. On Windows
acquisition returns `Error::NotSupported` because the current low-level hook
does not expose cursor-independent deltas; Raw Input remains future work.

See `examples/crossflow_relative_capture.rs` for a bounded diagnostic that
automatically restores local input after five seconds.

### macOS

Requires **Accessibility permissions**. Mouse motion retains the Core Graphics
absolute location and publishes `MouseEventDeltaX/Y` through
`MouseData::relative`. Relative injection retains its absolute target and sets
the same delta fields. `RelativePointerCapture` provides the explicit
cursor-disassociation lifecycle needed by an unbounded CrossFlow capture
session; it is not activated by generic `grab()`.

The tap does not probe TCC to report a permission state. When
`CGEventTapCreate` actually fails, the backend calls
`AXIsProcessTrustedWithOptions` with the prompt option, which posts the standard
dialog and registers the calling binary with TCC — so a head inside an
`.app` bundle gets a Privacy & Security entry without anyone dragging a Mach-O
out of `Contents/MacOS/`.

macOS also implements the simulation surface no other backend has yet:
`type_text`, phased `scroll`, `magnify`/`rotate`/`smart_magnify`, and
`media_key`.

### Windows

No special permissions required for hooking. Simulation may require the app to be running as Administrator in some contexts.

### HarmonyOS PC/2in1

The backend targets HarmonyOS PC/2in1 (`libohinput.so` + `libnative_display_manager.so`) and uses:

- `ohos.permission.INPUT_MONITORING` for keyboard, mouse, and axis monitoring;
- `ohos.permission.HOOK_KEY_EVENT` for keyboard suppression/pass-through;
- **Injection authorization**: on API 20–25, `OH_Input_RequestInjection` / `OH_Input_QueryAuthorizedStatus` / `OH_Input_CancelInjection` is the active **user-consent runtime authorization** flow (`"Allow to use your screen?"`); starting in API 26.0.0, callers holding `ohos.permission.CONTROL_DEVICE` can inject directly without prompting. It does not request `ohos.permission.INTERCEPT_INPUT_EVENT`.

**Runtime `OH_Input_RequestInjection` behavior (verified on `MateBook Pro` 2-in-1 emulator, API 24)**:

- Calling `OH_Input_RequestInjection(callback)` standalone (without a prior `Inject*` call) returns `Ok(())` and immediately presents the system `"Allow to use your screen?"` consent dialog.
- Clicking `Deny` delivers `0` (`UNAUTHORIZED`) to the callback, `OH_Input_QueryAuthorizedStatus` returns `Ok(())` with `status = 0` (`UNAUTHORIZED`), and calling `OH_Input_RequestInjection` again re-prompts cleanly.
- Authorization is **ephemeral per process** (it does not persist across `aa force-stop` / app restarts). Calling `OH_Input_CancelInjection()` immediately resets `OH_Input_QueryAuthorizedStatus` to `UNAUTHORIZED (0)`, and a subsequent `OH_Input_RequestInjection` in the same process prompts again.
- If another running app still holds injection authorization, `OH_Input_RequestInjection` returns `3900008` (`INPUT_INJECTION_AUTHORIZED_OTHERS`) without preempting it.

**Global coordinate units**:

`monio`'s `displays().bounds`, `mouse_position()`, and `mouse_move()` on HarmonyOS all use **global physical pixels (`px`)** with origin `(0, 0)` at the primary display's top-left corner (`mouse_position()` maps `OH_Input_GetPointerLocation`'s `display_id` + display-local `px` onto the matching display's `bounds`). Callers must **not** multiply by `scale_factor` or pass UI logical pixels directly.

`grab()` can consume keyboard events. Returning `Some(_)` dispatches the
original native keyboard event; it cannot rewrite it. Mouse and wheel events
are delivered to the handler for observation, but `None` cannot consume them.
Pointer position, display enumeration, primary-display lookup, display-at-point,
phased scrolling, mouse wheel simulation, relative mouse movement, and media
keys are supported; system input settings, `RelativePointerCapture`, pinch/rotate
gestures, and `type_text()` return `Error::NotSupported`.

The backend has been cross-compiled, linked with the HarmonyOS NDK, and
verified on the `MateBook Pro` 2-in-1 emulator (HarmonyOS 6.1.1 / API 24) for
display queries, user-consent key injection, scroll, media keys, unsupported
boundaries, and `PermissionDenied` classification. Live `INPUT_MONITORING` /
`HOOK_KEY_EVENT` capture and API 26 `CONTROL_DEVICE` direct injection still
require a signed app profile on a target device. See
[`docs/harmonyos-pc-input-backend.md`](docs/harmonyos-pc-input-backend.md) for
the SDK split, evidence, exact limitations, and native acceptance matrix.

### Linux

Two backends are available:

**X11 (default)**: Uses XRecord for listen-only capture, active
`XGrabKeyboard`/`XGrabPointer` sessions plus XI2 RawMotion for `grab()`, and
XTest for simulation and key/motion replay. Pointer-button pass-through uses
X11's synchronous grab plus `ReplayPointer`, so the receiving application owns
the complete gesture. It works only on X11 and requires no `input` group or
`/dev/uinput` access. `grab()` fails explicitly if the X server does not
support XI2 2.1 or newer.

`MouseData::x/y` remain absolute screen coordinates. In X11 grab mode,
`MouseData::relative` contains raw `delta_x/delta_y`; in ordinary XRecord
listen mode it is `None`. Use `mouse_move_relative()` or pass the captured
event to `simulate()` on a remote target to replay relative motion.

When an X11 grab handler passes a pointer press, Monio yields that complete
pointer gesture to the receiving application and reacquires the pointer after
the application's implicit X11 grab ends. The handler may therefore not receive
intermediate motion or release events for a gesture it chose to pass. Returning
`None` consistently suppresses keyboard, button, wheel, and pointer-motion
events, which is the recommended mode while a CrossFlow source is controlling
another computer.

**evdev**: Reads directly from `/dev/input/event*` devices. Works on both X11 and Wayland!

```bash
# Use evdev backend (for Wayland support)
cargo build --features evdev --no-default-features
```

evdev coalesces `REL_X/REL_Y` from one `SYN_REPORT` frame into one Monio
movement event with both tracked absolute `x/y` and `MouseData::relative`.

**evdev permissions**: Requires membership in the `input` group and access to
`/dev/uinput`. The injector is created before capture so its exact identity is
available for provenance classification:

```bash
sudo usermod -aG input $USER
echo 'KERNEL=="uinput", GROUP="input", MODE="0660"' | sudo tee /etc/udev/rules.d/99-uinput.rules
sudo udevadm control --reload-rules
sudo udevadm trigger --name-match=uinput
# Log out and back in for changes to take effect
```

#### Wayland evdev compatibility

On **Wayland**, `grab()` pass-through behavior depends on the compositor and
libinput environment:

- **Blocking** uses the kernel's exclusive evdev grab and prevents consumed
  events from reaching the compositor.
- **Pass-through** re-injects allowed events through Monio's uinput device.
  Whether the compositor accepts that virtual device must be validated on the
  target desktop.

When Monio grabs an evdev device, it intercepts events before the compositor's
input stack sees them. Pass-through requires re-injection through a uinput
virtual device, and compositor policy for those events varies.

Native testing on GNOME 46 with libinput 1.25 verified selective keyboard
blocking plus keyboard, pointer-click, pointer-motion, and drag pass-through.
This result disproves the earlier claim that pass-through failure is a
fundamental Wayland limitation, but it is not a guarantee for every compositor.

Validate pass-through on the target compositor before relying on it.

#### Wayland portal proof of concept

The optional `wayland-portal` feature supplies the pure-Rust `ashpd` and `reis`
dependencies used by the native InputCapture diagnostic. It does not yet
replace `listen()` or `grab()` with a production portal backend.

On GNOME 46, the diagnostic has natively verified permission, zones, a
right-edge pointer barrier, relative pointer motion, keyboard, buttons,
discrete wheel events, capture release, and target-side RemoteDesktop/EIS
injection:

```bash
cargo run --no-default-features --features wayland-portal,x11 \
  --example wayland_input_capture_detection

# Also test target injection, feedback, and injected barrier activation
cargo run --no-default-features --features wayland-portal,x11 \
  --example wayland_input_capture_detection -- --inject-self-test
```

The diagnostic uses a small XWayland window only to give the portal permission
dialog a stable parent. A desktop application should pass its own native
Wayland window identifier. Input transport remains native InputCapture/EIS.

GNOME 46 target injection can activate an armed InputCapture barrier, and a
physically activated capture session can echo injected keyboard and pointer
events. A CrossFlow target must therefore disable its own InputCapture session
before accepting an inbound control lease. Do not infer physical provenance
from the EIS device type: GNOME reports captured local input as `Virtual`.
The diagnostic's disabled/enabled control verified that the same injected
edge crossing does not activate a disabled session and does activate an
enabled one.

## Examples

```bash
# Basic event logging
cargo run --example basic

# Drag detection demo
cargo run --example drag_detection

# Event simulation
cargo run --example simulate

# macOS/Windows/Linux X11 self-injection provenance
cargo run --example synthetic_input_detection

# Event grabbing (block specific keys)
cargo run --example grab

# X11 relative grab diagnostic (temporarily grabs input for at most 10 seconds)
cargo run --features x11 --example x11_relative_grab_detection

# Wayland InputCapture/EIS diagnostic (permission prompt, right-edge barrier)
cargo run --no-default-features --features wayland-portal,x11 \
  --example wayland_input_capture_detection

# Display information
cargo run --example display

# Channel-based (sync)
cargo run --example channel_sync

# Channel-based (async with tokio)
cargo run --example channel_async --features tokio

# Record and playback macros (requires recorder feature)
cargo run --example recorder --features recorder -- record macro.json
cargo run --example recorder --features recorder -- playback macro.json

# Input statistics (requires statistics feature)
cargo run --example statistics --features statistics
```
