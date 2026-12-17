# Cross-platform parity: what macOS has, what Windows and Linux must have (2026-12-17)

Rule: a capability counts as done on an OS only with its own test on that OS (SIMULATED provider tests do not count as real capture). Where an OS cannot offer something, the host returns a typed refusal (`NOT_COMPILED_IN`, `UNSUPPORTED_ON_PLATFORM`), never a silent no-op. Branches `feat/native-windows` (rog16-windows) and `feat/native-linux` (ufo) are behind `feat/native-host`: merge `feat/native-host` into them first (it now has audio, profiles, the MCP, the typed host dir).

| # | macOS today (verified on `feat/native-host`) | Windows (`feat/native-windows`) | Linux (`feat/native-linux`) |
|---|---|---|---|
| P1 | Host: JSON-RPC over a unix socket, sessions, grants, approver, `kill -9` leaves no listener | transport abstraction W-S0 and 48-instance named-pipe pool W-S1a in progress; no host yet | unix socket host published by bind+rename (done); session probe LS-C and fixtures LS-D done |
| P2 | One window capture (ScreenCaptureKit), frames to many consumers | needs Windows.Graphics.Capture helper | needs X11 (XComposite/XShm) first; Wayland via portal + PipeWire; `x11` is still a placeholder |
| P3 | System audio capture, bounded FIFO per subscriber | needs WASAPI loopback | needs PipeWire/Pulse monitor source |
| P4 | Camera and microphone | needs Media Foundation + WASAPI capture | needs V4L2 or PipeWire + ALSA/Pulse |
| P5 | Permissions: TCC owned by one signed helper, refuse-never-prompt, grants kept across rebuilds | Windows privacy settings for camera/mic, consent state read, never auto-accept | portal consent (Wayland), `video`/`audio` access on X11, same refusal model |
| P6 | MediaHub: one capture per source, many consumers, shared media clock | Rust or per-OS port; same rules | same |
| P7 | OBS bridge: loopback HTTP+WebSocket, browser source, obs-websocket v5 client | needs a bridge on Windows; the macOS one is Swift (`MonioOBSBridge`) | same |
| P8 | Build profiles: cargo features + checker, negative control (`native/profiles/`) | profile must exclude audio/camera/OBS on the CUA build; checker must run on Windows | same on Linux |
| P9 | Native MCP (`monio mcp`, rmcp, stdio + HTTP) over the same host | works once the Rust client can reach the host over the Windows transport | works once P1 host runs capture |
| P10 | Clients: Rust, `bindings/ts`, Swift | Rust client and TS client over the named pipe | Rust and TS over the unix socket |
| P11 | Real-device evidence: camera+mic 30 s, host-shared window through OBS, +2 ms median | none yet | none yet (real X/XWayland/portal runs are BLOCKED) |
| P12 | Host restart and versions (protocol 0.2): random `hostId` per process, host-scoped ids refused by a later host as `stopped`/`hostRestarted`, `protocolVersion`/`minClientVersion` checked at `session.open`, MCP never re-binds (`host/tests/restart_*.rs`, SIMULATED provider, real processes) | same protocol over the named pipe; the same `restart_*` tests must pass on Windows | same protocol; the same `restart_*` tests must pass on Linux |

## Decision recorded here: the OBS bridge
The bridge is only a loopback HTTP+WebSocket server plus a browser-source page, so it should not be re-written in Swift/C#/C++ per OS. Proposal: port it once to Rust in `native/` (feature `obs`), used by the host on every OS; keep the Swift one until the Rust one passes the same OBS demo checks. Needs owner-visible review before the Swift one is removed.

## Order of work for each OS
1. Merge `feat/native-host`; keep the SIMULATED tests green on that OS.
2. P1 (host runs, same protocol, same tests) then P2 (one real window) then P5 (permission refusal), then P3, P4, then P7, then P8, P9, P11.
3. Each step ends with a test run on the real OS and a line here with the result (real or SIMULATED).

## CUA parity and Xross needs: gap table (2026-12-17)

"Today" is what `monio-host` serves now, read from `host/src/server.rs` (methods: `session.*`, `targets.list/pick`, frame subscribe, `audio.subscribe/unsubscribe`, `permissions.check`) and `core/src`. Xross ids are from `xross-dev/docs/product/FEATURES.md`. Plan: each group below is one selectable capability (cargo feature + host grant + MCP tool group), see the design doc in Drive (`19-embedding-and-trimming-design.md`, in progress).

What CUA calls "recording" is two different things; do not mix them: (1) trajectory recording = per-turn folders of action, screenshot and accessibility tree written while an agent works, for debugging and audit (CUA deprecated its replay); (2) Xross XRS-26 "recording" = screen/audio video capture to a file. We need (2) as a consumer of MediaHub; (1) only if Xross computer use (XRS-48, FC-74) wants an audit trail.

| # | CUA feature | monio today | Xross needs it? | Plan (group) |
|---|---|---|---|---|
| G1 | List apps and windows (pid, window id, geometry, on-screen) | macOS: `window.list` RPC + `monio_list_windows` (group `window`, capability `window.list`); titles only for approved windows. SIMULATED tests pass; REAL `monio-window-helper` (CGWindowList) built, NOT RUN. Windows/Linux: none | yes: XRS-25 single-window control, FC-39 | `window` |
| G2 | Accessibility tree of a window with element tokens, snapshots, stale-token refusal (`get_window_state`) | macOS: `ui.snapshot` / `ui.element` RPC + `monio_get_window_state` (group `ui-tree`, capability `ui.read`), approved windows only, replacement + `staleElementToken`. SIMULATED tests pass; REAL AX helper run by hand on the fixture window (6 elements); host-integrated REAL path NOT RUN. Windows (UIA) / Linux (AT-SPI): none | yes: XRS-48, FC-74 computer use | `ui-tree` per OS: macOS AX, Windows UIA, Linux AT-SPI |
| G3 | Click, double/right click, drag, scroll by element or pixel, background (no raise, no real pointer) | macOS: `input.act` (group `input-control`, capability `input.control`; foreground only with `input.control.foreground` + `allowForeground`) and MCP `monio_click`/`monio_scroll`/`monio_drag` (off unless named). SIMULATED tests pass. REAL (helper over stdio, fixture only): click by token landed with another app frontmost, pointer and front app unchanged; **pixel click via `CGEventPostToPid` did not land** in the inactive AppKit fixture (reported `unverifiable`); scroll, drag, double/right click NOT RUN; foreground fallback NOT RUN. Windows/Linux: none | yes: XRS-5 remote input, XRS-25, FC-40 | `desktop.input` background first, foreground fallback, refusal when an OS cannot (Wayland) |
| G4 | Type text, key, hotkey, set value | macOS: `input.act` ops `type`, `key`, `set_value`; MCP `monio_type_text`, `monio_press_key`, `monio_set_value` (off unless named); secure fields refused. SIMULATED tests pass. REAL (fixture only): type by token landed (via the AX value fallback: posted keys did not reach the inactive window), set value landed, secure type/set refused; key/hotkey NOT RUN. Windows/Linux: none | yes: same as G3 | `desktop.input` |
| G5 | Delivery ladder and effect verification (`confirmed`/`unverifiable`, escalation hint) | every `input.act` result has `delivery {mode: ax|pid-event|foreground, effect: confirmed|unverifiable}`; `foregroundRequired` refusal is the escalation hint. SIMULATED tests pass; REAL fixture run: `confirmed` only where the value was re-read, `unverifiable` for AX press and posted events (including the pixel click that did not land) | yes: computer use must know if an action landed | part of G2/G3 result schema |
| G6 | Application menu invocation | none | later (XRS-48 nice to have) | `desktop.menu`, defer |
| G7 | Display screenshot (`get_desktop_state`) and zoom | window frames only; no display capture verified | yes: XRS-26 screenshot, FC-39 screen share | `capture.display` |
| G8 | Agent cursor overlay | cursor-motion crate and a cursor tool exist on the Linux branch (not merged) | optional: XRS-48 live preview | `desktop.cursor`, optional |
| G9 | Trajectory recording (see above) | SIMULATED only: `trajectory.start/stop/state` (`export`/`discard` are RPCs, not MCP tools) write a per-turn folder (action.json, optional after.png, complete manifest) over the SIMULATED window, UI-tree and input providers; redaction, retention and `.partial` recovery tested (R7/R8). MCP `monio_trajectory_*` off unless named. The after.png path reuses the window frame path, so it is REAL only where a real window helper runs (not run in R8). Windows/Linux: none | maybe: audit for FC-74 | `audit.trajectory`, optional |
| G10 | Video/audio recording to file | SIMULATED only: `record.*` lifecycle, indicator, limits, refusal matrix, manifest and `.partial` recovery over the synthetic recorder (placeholder bytes, valid manifest). MCP `monio_record_*` off unless named. NOT built: the REAL helper `monio-record-helper` (slice R4, not merged), a ScreenCaptureKit recording source, and crash readability of fragmented MP4/M4A (R3 open). Windows/Linux: none | yes: XRS-26 | `record.file` as MediaHub consumer; only started by an explicit call |
| G11 | Session labels, batching (`run_steps`, `run_script`) | sessions yes; no batching | later | `batch`, defer |
| G12 | Permission check and grant flow (`permissions grant`) | `permissions.check` only | yes: first-run for any embedder | headless `permissions grant` command, per OS |
| G13 | Browser tools over CDP | none | not required; interoperate with cua-driver if wanted | out of scope, document interop |
| G14 | Global input hook, grab and simulate (monio's original library) | macOS: groups `input-hook` (`inputhook.start/stop/state/poll`, caps `input.hook.listen`, `input.hook.listen.keys`, `input.hook.grab`) and `input-inject` (`inputinject.send/state`, caps `input.inject`, `input.inject.keys`), cargo features off by default, mandatory owner policy file, indicator, key redaction, secure-input suppression, escape chord, watchdog; NO MCP tools. SIMULATED tests pass (`host/tests/inputhook_*.rs`); REAL macOS provider (monio CGEventTap/CGEventPost) compiled, NOT RUN. Windows/Linux: `backendUnavailable` + `platformNotImplemented` | yes: XRS-34 CrossFlow, FC-36 | `input.hook` / `input.inject`, strict grants, never in the default profile |
| G15 | Audio capture of system output; output routing | system audio capture on macOS; no routing | XRS-15 remote audio routing (Could) | capture exists; routing later |
| G16 | Encoding for remote screen/audio streams (H.264/Opus) | none (frames are JPEG/PCM) | yes: FC-39, FC-46 | `encode` group, per-OS hardware where available |
| G17 | Scrolling capture | none | XRS-26 (Idea) | later |
| G18 | Camera, microphone | done (macOS) | not an Xross feature in the inventory; keep as optional group | `capture.camera`, `capture.mic` |
| G19 | Clipboard, files, shelf | not monio | Xross has its own | out of scope |

Priority for Xross (decided here, no owner question needed): G1, G3, G4, G5 together with G2 first (single-window control and computer use depend on them), then G7 and G10 (screenshot, recording), then G14 (CrossFlow), G16 (streaming), G12 in parallel with all of them. Windows and Linux get the same group names; an OS that cannot offer a group returns a typed refusal.
