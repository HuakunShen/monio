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

## Decision recorded here: the OBS bridge
The bridge is only a loopback HTTP+WebSocket server plus a browser-source page, so it should not be re-written in Swift/C#/C++ per OS. Proposal: port it once to Rust in `native/` (feature `obs`), used by the host on every OS; keep the Swift one until the Rust one passes the same OBS demo checks. Needs owner-visible review before the Swift one is removed.

## Order of work for each OS
1. Merge `feat/native-host`; keep the SIMULATED tests green on that OS.
2. P1 (host runs, same protocol, same tests) then P2 (one real window) then P5 (permission refusal), then P3, P4, then P7, then P8, P9, P11.
3. Each step ends with a test run on the real OS and a line here with the result (real or SIMULATED).
