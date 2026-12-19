---
name: monio-native
description: Embed or call the monio native host (a sidecar for safe window capture, with a Rust client, a pure TypeScript client, a `monio` CLI, a Swift permission/capture/consent layer and a visible "agent cursor" overlay). Use when building an app that needs to read pixels of specific approved windows, show what an AI agent is doing on screen, or port the host to Windows/Linux.
---

# monio native host (sidecar + SDK)

This is separate from the root `monio` crate (global input hooks; see the `monio` skill). Everything here lives in
`native/` (Rust workspace), `bindings/ts/` (TypeScript client) and `swift/` (Apple-only pieces). Read
`native/README.md` first: it carries the honest status table (PASS / FAIL / BLOCKED / UNSUPPORTED / SIMULATED).
Never present a SIMULATED result as a real-machine result.

## Expected usage (the design intent)

1. **A host process owns the dangerous part.** `monio-host` is a headless sidecar. It holds the OS permission
   (macOS Screen Recording), talks to a capture provider, and decides which windows a client may read.
2. **Clients are small and replaceable.** A client connects over a private local socket, opens a session, lists
   targets, asks to pick one, subscribes, and reads frames. Rust client, TS client and the `monio` CLI all do this.
   Write your own in any language from the wire description below.
3. **Approval is policy, not a client right.** The host starts with `--approve none|all|App1,App2`, `--approval-cmd` (per-session), or `--target-approval-cmd` (dynamic per-target; mutually exclusive with `--approve all|Apps`). On Unix both approver paths must be absolute, non-symlink regular files owned by the host user or root and not writable by group/others (`mode & 0o022 == 0`). Swift `HostOptions.targetApproverBinary` passes `--target-approval-cmd`. While any consent dialog is open and for 1.5 s after close, overlays are hidden and `inputinject.send`, `input.act`, `cursor.*`, `annotation.*`, `menu.invoke`, and `window.manage` return retryable `busy` + `consentDialogActive`. Consent-requiring steps are refused inside `batch.run`/`batch.script` with `consentNeeded` + `notBatchable`. In `monio-approver`, `Allow` requires a real hardware mouse click (keyboard, VoiceOver, Switch Control, Screen Sharing, and synthetic events cannot approve). Titles stay hidden until a target is approved.
4. **One session per control connection.** Dropping the connection releases everything (subscriptions, leases).
5. **You may embed and change all of it.** The crates and the Swift targets are small and have no hidden
   dependencies. Copy a crate or a Swift target into your app and modify it. Keep these invariants when you do:
   closed error codes, the auth handshake, session-bound refs, latest-frame-wins (never queue frames), and the
   rule that the host never trusts a client claim about identity.

## What to use for what

| Need | Use |
|---|---|
| Try a running host by hand | `monio --runtime-dir DIR status \| permissions \| targets \| read <index> --out f.png` (built from `native/client`) |
| Read frames from Rust | `monio-native-client`: `Client::connect(dir, name)`, `open_session()`, `targets()`, `pick()`, `subscribe()`, `next_frame()`, `data_channel()` (large frames) |
| Read frames from Node/Bun/Electron | `bindings/ts` (`@monio/native-client`, pure TS, no native addon): `MonioClient.connect({runtimeDir, name})`, `openSession`, `targets`, `pick`, `subscribe`, `sub.next()`; supports `AbortSignal` and `await using` |
| Start a host for tests | `monio-host --runtime-dir DIR --synthetic --approve all --grant screen.read` (SIMULATED three fixture windows) |
| Start a real macOS host | `monio-host --runtime-dir DIR --helper <monio-capture-helper> --approve "App" --grant screen.read` (helper = Swift ScreenCaptureKit; add `--helper-full` for full-resolution frames) |
| Grant permission with a guided UI | `monio-demo-app` / `MonioDemo.app` (`native/scripts/build-demo-app.sh`); permission goes to the app that launches the host |
| Check permission without prompting | Swift `MonioConsent` (read-only preflight; the host answers `permissions.check` from it) |
| Show the agent on screen | Swift `MonioAgentCursor` (see below) |
| Real capture of one window | Swift `MonioCapture` (`MonioWindowStream`), normally used through the helper, not directly |

## Wire protocol (for a new client or a new host)

- Transport: unix socket `DIR/host.sock` (dir 0700, socket 0600), token file `DIR/host.token` (0600). Windows
  named pipes and Linux transport are NOT built yet (see the Windows/Linux section).
- Framing: 4-byte big-endian length, then one JSON-RPC 2.0 message. Zero or oversize length = protocol error.
- Handshake: `host.challenge` -> `serverNonce`; `host.hello` with `clientNonce`, `proof` = HMAC-SHA256(token,
  labelled length-prefixed `client`,serverNonce,clientNonce,name); the host returns `hostProof` and the client MUST
  verify it. Details: `native/DESIGN-auth.md`.
- Methods: `host.health`, `session.open|stop|close`, `permissions.check`, `targets.list|pick`,
  `capture.subscribe|next|latest|unsubscribe|dataChannel`, `action.commit`.
- Frames: small ones are base64 in the JSON result; large ones go through a data channel (second connection to the
  same socket, `data.attach {kind, subscription|snapshotId, ticket, proof}` with a `connKey`-keyed HMAC-SHA256
  holder proof and protocol `0.3`+ feature `data.attach.connKey.v1`, then `data.read`/`data.readAudio`/`data.readSnapshot`
  returns a JSON header plus raw bytes). Details: `native/DESIGN-data-channel.md`.
- Errors carry a closed code, a stage, a retry hint and a next step. Branch on the code, never on message text.
- Pixel format on macOS: PNG (default) or full-resolution frames with `--helper-full`. For high-performance
  streaming the planned direction is a raw-BGRA format first, then IOSurface sharing for same-machine Swift clients
  (zero copy); both are NOT built.

## Agent cursor overlay (Swift `MonioAgentCursor`)

A click-through, non-activating panel that shows where an agent is acting. It never moves the real pointer, takes
focus or changes window order, and it is a visual aid, never an authorization signal. API (main actor):

```swift
let cursor = AgentCursor()
cursor.show(at: Pt(x, y))                       // global points, y down from the top-left of the primary display
cursor.move(to: Pt(x, y)) { /* arrived */ }     // planned Bezier arc, min-jerk speed, Fitts-law duration
cursor.click(at: Pt(x, y)) { }                  // glide, press, ripple ring centred on the tip
cursor.set(state: .thinking)                    // a named preset...
cursor.apply(CursorAppearance(color: .hex(0x38C98B), label: "Saved", glyph: .check, animation: .none)) // ...or any parameters
cursor.motion.style = .springSettle             // .arc (default) | .springSettle | .straight
```

Parameters (all independent): `color`, `label` (status pill under the cursor), `glyph`
(none, pause, exclamation, check, cross, question, dot), `animation` (none, pulse, shake, rings). The states
(idle, moving, clicking, typing, scrolling, dragging, listening, thinking, paused, error, done) are only presets.
Motion maths is in `CursorMotion.swift` (pure, unit tested, no AppKit) so other platforms can port it. Try it:
`monio-cursor demo | states | show --color FF7246 --label Working --glyph check --anim pulse --click`.

## Windows and Linux ports

The protocol, the host core (`native/core`, `native/host`) and both clients are platform-neutral except the unix
socket, the peer identity check (macOS audit token) and the capture provider. A port needs: a transport (named pipe
on Windows with a user-only ACL; unix socket on Linux), a peer identity check, a capture provider (Windows
Graphics Capture / DXGI; Linux PipeWire via the xdg-desktop-portal, with its own consent dialog), a permission
model mapped to that OS, and the same acceptance tests labelled honestly. Design documents belong in the project
Drive folder, not in this repo. Keep the same RPC surface so existing clients keep working.

## Verify what you build

- Rust: `cd native && cargo test --workspace` (set `CARGO_TARGET_DIR` off the system disk), `cargo clippy --workspace --all-targets -- -D warnings`.
- TS: `cd bindings/ts && node --test test/*.test.ts` (node >= 22.18).
- Swift: `cd swift && swift test` (cursor motion, consent).
- Real capture e2e (needs Screen Recording granted to the launching app): `native/scripts/real-capture-e2e.sh`.
- Clean consumer: `native/scripts/embed-clean.sh` copies the artefacts to an empty dir and runs Rust and TS samples.

## Known gaps (do not assume they work)

Windows and Linux; raw/zero-copy frames; TS backpressure; stable Developer ID TCC persistence; per-session
approval semantics (approval currently applies per display name for the whole host); handshake pid binding;
`monio-cursor` and the cursor library are not wired to host protocol methods yet and were not independently reviewed.

## Media and OBS (macOS, phase 1; optional modules)
Separate SwiftPM targets so a CUA-only consumer never links them (`native/scripts/slim-check.sh` proves it):
`MonioMediaCore` (tracks, clock, hub, test sources), `MonioMic`, `MonioCamera`, `MonioScreenTrack`, `MonioSystemAudio`, `MonioOBSBridge` (the only target that opens a listener).
Try it: `native/scripts/build-sample-app.sh`, open `MonioSample.app`, grant Camera / Microphone / Screen Recording, pick sources, click Publish to OBS,
paste the URL into an OBS Browser Source (tick "Control audio via OBS"). Headless: `monio-obs-demo` publishes synthetic bars + tone.
Security: loopback only, token in URL fragment, Host/Origin checks, listener open only while published. Design and reasons: `native/DESIGN-obs-bridge.md`.
Sharing is in-process only (preview, meter, OBS bridge); the Rust host does not yet fan media out. Camera/mic/system audio are unverified without TCC grants.
