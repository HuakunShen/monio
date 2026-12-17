# monio native host (sidecar + SDK) — first slice

Separate Cargo workspace; the root `monio` crate and `swift/MonioInput` are untouched
(root `Cargo.toml` `include` does not package `native/`). Design source: Drive
`projects/monio/2026-12-17-native-host-sdk` (design proposal v0.1, not measured results).

| Crate | Role |
|---|---|
| `core` | protocol types, 4-byte length framing, closed error codes, latest-wins queue, permission model, capture hub + `Provider` trait, synthetic provider |
| `host` | `monio-host` sidecar: UDS (0700 dir / 0600 socket / 0600 token file, peer-uid check), JSON-RPC 2.0, sessions bound to the control connection |
| `client` | Rust client (one connection = one session; drop releases everything) |

## Status (honest)

| Area (task) | Result |
|---|---|
| M07 private host, auth, session lifecycle, EOF release, out-of-band stop | PASS on SIMULATED capture (`host/tests/lab.rs`, `defs.rs`) |
| M03/M04 windows A/B/C, independent subscriptions, one physical capture per source, slow reader | PASS, SIMULATED |
| M05 stale refs, incarnation reuse, generation/opId dedupe, session-bound refs | PASS, SIMULATED |
| M06 permission check/explain | Rust synthetic probe (with `--synthetic`): SIMULATED; with `--helper` the host answers from the helper's real `MonioConsent` check (REAL, see the bridge section). Swift `MonioConsent` (read-only; never prompts by API choice using preflight calls only — the tests cannot observe prompts): 4 unit tests PASS; real values on this Mac: all four probed capabilities `granted`, owner = the probe's own name |
| M08 JS client (`bindings/ts`, pure TS) | PASS on node; bun ran the same tests once, not in the package script. SIMULATED host (3 smoke tests) |
| M09 clean consumer (`scripts/embed-clean.sh`) | PASS, SIMULATED: Rust and TS samples built/run from an empty dir against the packaged host. Host about 0.75 MiB stripped; cold start to ready 106-287 ms over two runs; single machine, not a benchmark |
| Real ScreenCaptureKit single-window capture (`MonioWindowStream`, `monio-consent-probe --window`) | PASS (real system, this Mac, debug build, probe launched from this session): fixture window A delivered 24 frames of 320x268 with a red centre pixel (246,40,32), fixture window B blue (49,15,251) as two separate runs; negative control (A expected blue) FAILs as it should. Pixel format is pinned to BGRA; exact RGB differs from the pure colour because of the display colour space, so the check uses a 60-per-channel tolerance. Only our own fixture windows were captured. Not covered: occlusion, minimize, resize, two simultaneous streams, long run |
| M02 TCC identity (`scripts/m02-tcc-attribution.sh`, probe never prompts, TCC untouched by us; the user granted Screen Recording to MonioProbe in System Settings on 2026-12-17) | PASS for attribution and capture (2026-12-17, after the grant): the ad-hoc signed `.app` (`one.monio.m02probe`) now reports `screen.read=granted` (its own subject; input.observe, input.control and ui.read stay `unknown`) and REALLY captured fixture windows A and B through ScreenCaptureKit (24 frames each, centre colours match, `RESULT PASS`), so the signed-app capture works and a bundled signed host needs its own grant. Earlier result before the grant: PARTIAL PASS. A: bare binary launched from this session reports all four capabilities `granted` (consistent with attribution to the responsible launching app rather than to itself; no ungranted-launcher control was run). C: the same binary inside a minimal ad-hoc signed `.app` (id `one.monio.m02probe`) launched through LaunchServices reports all four `unknown`, i.e. it has its own identity and inherits nothing. D (opt-in; run once with the local Apple Development identity): also `unknown` (a signature alone grants nothing). Conclusion: a bundled, signed Host.app is a separate TCC subject and needs its own one-time grant; a bare helper is consistent with borrowing its launcher's grant (inference, not proven). Still open: the grant survived re-signing here because the binary was unchanged (same ad-hoc cdhash); a rebuild changes the cdhash, and only a stable Developer ID identity keeps the grant across builds (not tested) |
| Data channel for large frames, recording, audio, input, Windows/Linux | not started |

## Run

```bash
export CARGO_TARGET_DIR=/Volumes/Portable2TB/build/monio-native-target TMPDIR=/Users/hk/.xross-tmp
cd native && cargo test --workspace && cargo clippy --workspace --all-targets -- -D warnings
cargo run -p monio-native-host -- --runtime-dir "$TMPDIR/mh" --synthetic --approve all
```

## Review (Fable 5.2, round 1, 2026-12-17)

Fixed before merge: M1 capture keyed by incarnation and per-subscriber refs, M2 re-check after blocking read,
M3 `host.lock` flock plus token published after bind, M4 shutdown ends sessions, M5 bounded ids/refs/op cache
(refs are now session-bound). Re-reviewed by the same reviewer in later rounds (see the round notes below).

Closed in the follow-up (tests in `host/tests/defs.rs`, all SIMULATED provider):
DEF-stop-3 (out-of-band `session.stop` on a reader thread, plus host-side `stop_session`/`stop_all`),
DEF-lock-4 (provider start outside the hub lock), DEF-barrier-5 (per-capture subscriber lists, monotonic seq on resubscribe),
DEF-fresh-6 (`ageMs`, `status` live/stale, `maxAgeMs` -> `staleFrame`, real `streamEpoch`),
DEF-limit-7 (oversize reply becomes `resourceLimit`), DEF-conn-8 (total pre-auth deadline, write timeout, accept backoff, panic guard, `host.health` no longer leaks counts),
DEF-authz-2: per-session capabilities enforced (`metadata.list`, `target.select`, `screen.read`, `ui.act`; host ceiling; refs session-bound), session leases, and a library-level approval policy callback (`HostConfig.session_policy`; the CLI has no policy wiring and `--approve` stays host-wide, so a per-session USER prompt is the sidecar app's job, not built),
DEF-auth-1 partly (embedder-supplied token via `--token-fd` writes no file; Rust client verifies dir/socket owner+mode and peer uid before sending the token).

Still open:
DEF-auth-1b: BUILT. HMAC challenge handshake plus (macOS) a peer code-signing gate: `HostConfig.peer_requirement` / `monio-host --peer-requirement '<codesign requirement>'` identifies the connecting process by its audit token (`LOCAL_PEERTOKEN`, so no pid reuse race) and checks it with Security.framework (`SecCodeCopyGuestWithAttributes` + `SecCodeCheckValidity`); a missing value, an unsupported platform, a malformed requirement or an unsigned peer all deny (fail closed). Tests (`host/tests/peer.rs`, REAL signing, SIMULATED provider): a copy of the test executable ad-hoc signed with the required identifier is served, one with another identifier, the unsigned runner, an unsatisfiable `anchor apple` and a malformed requirement are refused. Not covered: Linux/Windows peer identity; a production deployment should require a Developer ID team requirement (`anchor apple generic and certificate leaf[subject.OU] = "TEAMID"`), not an identifier alone (an identifier is self-chosen under ad-hoc signing);
DEF-authz-2b: leases and the approval policy callback are BUILT (library level); NOT built: a user-facing per-session consent UI and CLI policy wiring;
DEF-r2-1 a full op cache (256) is terminal for the session (evict completed entries before real actions);
DEF-r2-2 shutdown can lag up to the blocked read's timeout (close hub queues at shutdown);
DEF-r2-3 `reap()` calls `provider.list()` on every resolve (cache or event before a real provider);
DEF-r2-4 `Session.approved` keeps reaped refs (bounded by incarnation churn).

## Final-gate review (Fable 5.2, fresh reviewer, 2026-12-17)

Must-fix, now fixed with deterministic race tests (`host/tests/defs.rs`, `Gated` provider):
a late-returning `provider.start` could overwrite or destroy a successor entry (entries now carry an identity and only the creating call may install or roll back);
a joiner during a failing start got a dead subscription (joiners now wait for the start result and retry as starter);
a stop racing a subscribe could leave a capture running (re-check of the write gate after `subscribe`).
Also done: TS abort-listener leak, malformed-frame guard, TS endpoint owner/mode check, read-only default capabilities in both clients
(`ui.act` must be requested explicitly), token length check in `start()`, `embed-clean.sh` ready timeout and no hardcoded temp dir.

Open (CAN-DEFER, close before input is wired; DEF-swift-1/2 were open when the real macOS provider was first wired, a departure from this gate; they are now closed, see the last sections):
DEF-stop-sticky: CLOSED for close-and-reopen (stopped session refuses `session.close`, test in defs.rs); a fresh connection with the token can still open a new session (the library-level approval policy and lease are built; a per-session user consent UI is not);
DEF-conn-9 CLOSED: one deadline-watcher thread serves all connections; test `many_short_connections_do_not_pin_file_descriptors` (fails on the old design: fds 6 to 206);
DEF-fd-1 CLOSED: `--token-fd` read is bounded (5 s, exits 2) and the real binary is tested (`host/tests/cli.rs`: token from fd authenticates with no token file, wrong token refused, a silent parent does not hang the host);
DEF-ts-3 `connect` does not pass its AbortSignal to hello; an aborted `capture.next` still consumes the host frame;
DEF-swift-1 CLOSED (locked state, `onStop` surfaced);
DEF-swift-2 CLOSED (pixel size; `.idle` re-confirms the last picture; see caveats in the DEF-swift-1/2 round);
DEF-consent-1 `owner` reports the checking process although attribution is unproven; `input.observe` should use `CGPreflightListenEventAccess`.

Auth/authz designs (embedder-owned fd, HMAC challenge handshake, leases and approval callback) are in `DESIGN-auth.md`; DEF-auth-1b and DEF-authz-2b are now BUILT except the peer code-signing identity check and pid binding (see the notes at the end).

DEF-authz-2b lease part BUILT: sessions have a lease (`HostConfig.lease_ms`, default 15 min, renewed by every non-hello call, hard cap 32 leases); a reaper thread stops idle sessions and releases their captures (test `idle_lease_expiry_releases_captures_and_busy_calls_renew`, SIMULATED provider).
DEF-auth-1b BUILT: HMAC-SHA256 challenge handshake (`host.challenge` then `host.hello` with `clientNonce`+`proof`; host returns `hostProof`; labelled length-prefixed inputs; server nonce single use; `HostConfig.require_challenge` refuses bearer hello). Rust and TS clients use it by default and verify the host proof; tests: `challenge_handshake_authenticates_both_ways_and_is_single_use` plus the TS smoke tests against the Rust host (cross-implementation match). Peer code-signing identity: BUILT, see DEF-auth-1b.
Known gaps from the round-4 review (CAN-DEFER): a same-uid process that swaps `host.sock` can relay the handshake (bind both peers' pid/audit token into the proofs); bearer hello is still accepted unless the host runs with `--require-challenge` (shipped clients never use it; default stays compatible); lease expiry and the hard cap read as `stopped` (no distinct reason); failing calls also renew the lease. Lease is clamped to 1 h; policy labels drop control characters.

## Real provider bridge (macOS) — REAL, not simulated

`monio-host --helper <monio-capture-helper> --approve <AppName> --grant screen.read` runs a Swift helper (`swift/Sources/MonioCaptureHelper`, stdio line-JSON + raw payload) that uses `MonioCapture` (ScreenCaptureKit, one stream per window). `host/src/helper.rs` is the Rust `Provider`. `native/scripts/real-capture-e2e.sh` result on this Mac: PASS. The two fixture windows (the only approved app) were each read once, sequentially, through helper, Rust host and the TS client (NOT proven by this run: refusal of an unapproved real window, stop/release on the real provider, simultaneous streams); PNG frames decoded in the test, centre colours A (247,40,32) and B (48,16,252) within the 60-per-channel tolerance; `FrameMeta.format` = `image/png`.
Known limits of this bridge (CAN-DEFER, not hidden):
- Frames are PNG over the 256 KiB control channel, downscaled (max width 960, retried smaller until <=150 KB); by default no data channel is used, so large windows lose resolution. Pass `--helper-full` to the host and read through the data channel for full resolution (see below).
- `targets.list` returns metadata (target ref, app name) for every on-screen window the helper sees; titles appear only after a window is approved (`--approve`), and pixels only for approved windows. Whether listing other apps' names is acceptable to embedders is the owner's policy call.
- `permissions.check` is answered by the helper's real `MonioConsent` read-only check when `--helper` is used (e2e: `granted`, evidence `osQuery`, `owner` deliberately null because attribution is unproven); with `--synthetic` it stays the simulated probe.
- Attribution: the helper appears to borrow the launching process's Screen Recording grant (inference from M02, not proven). A signed Host.app needs its own grant (BLOCKED on the user).
- A helper crash drops all sinks and `list()` then returns an empty list, so every capture is reaped and clients get `staleTarget`; there is no auto-restart.
Round-5 review: must-fix (a stop racing a start left an orphan ScreenCaptureKit stream; same-id restarts orphaned the earlier stream, old frames could reach a new sink) FIXED (restart regression now in the real e2e: rapid subscribe, dispose, resubscribe returns a live frame; no leftover helper or fixture processes afterwards) by serial command handling in the helper, stopping any existing stream before a start, and a start generation echoed on every frame that the host matches. A list timeout now returns the last known list instead of an empty one. Still CAN-DEFER: `onScreenWindowsOnly` reaps minimised windows; `list` is called several times per frame read (DEF-r2-3, cache it); blocking stdin write under the hub lock if the helper hangs; unbounded `read_line` and no child kill after an oversize header; Approve by display name (use bundle id); a helper `stopped` for a failed start leaves the entry until stale.
- Gaps found by the final review: `host/src/helper.rs` is now covered by `host/tests/helper.rs` against a fake helper (list/incarnation, generation filter, `error` header keeps the sink, stop carries the generation, permission answered vs timeout; the helper is SIMULATED, the Rust code is real) plus the manual real e2e; monotonic `seq` on resubscribe (DEF-barrier-5) is proven for the simulated provider only; DEF-swift-2 has since been addressed (see the DEF-swift-1/2 round).

DEF-swift-1/2 round (REAL where stated): `MonioWindowStream` now guards all mutable state with one lock (sync `locked` helper, async-safe), refuses a second concurrent `start`, surfaces `didStopWithError` through an `onStop` callback, sizes the stream in pixels (`pointPixelScale`, macOS 14+; screen scale fallback), and forwards ScreenCaptureKit `.idle` status as an `idle` message. The host re-confirms the last picture on `idle` (same pixels, fresh capture time, host-side monotonic seq across frames and idles; tested against the fake helper in `host/tests/helper.rs`). Real e2e: a static fixture window was still `live` after 4 s (age 188 ms). NOT proven: that the idle path (rather than ordinary complete frames) produced that result on the fixture, and idle behaviour on windows that really stop updating.

Round-9 review: must-fix (an `idle` after a lost/failed-to-encode frame re-confirmed the older picture as fresh) FIXED: the helper's encode-failure `error` carries the generation and the host drops the window's cached picture on any `error`/`stopped`; the cache is also dropped when no sink is registered (no per-window payload kept for the helper's lifetime); fake-helper test covers frame, error, idle (nothing re-sunk). `MonioWindowStream.stop()` during `start()` now wins (stream stopped, `start` throws). DEF-swift-1 and DEF-swift-2 are CLOSED (earlier lines in this file that still list them as open are superseded by this section).
Round-10 review: no must-fix. Applied: an old-generation straggler can no longer drop a newer generation's cache; (this was claimed in the first version of this note but was NOT in commit 8ab92aa; found by the round-11 review and really implemented afterwards:) an unparsable helper header or an oversize payload length now ends the read loop, marks the helper dead, kills the child, and `list()` returns an empty list (captures are reaped, fail closed) while `start()` errors; covered by `desynchronised_helper_is_dropped_and_fails_closed`. Still unproven: whether ScreenCaptureKit can drop a complete frame under backpressure and then report idle (an older picture could be confirmed); the idle path itself is unproven on real windows that stop updating.
Large-frame data channel: BUILT (macOS, unix socket). Design in `DESIGN-data-channel.md` (deviation: the same socket is used and the connection becomes a data connection after `data.attach`, instead of a second socket; the host mints a single-use 10 s ticket with `capture.dataChannel`, bound to session and subscription, instead of an HMAC attach proof). Pull model: `data.read` answers with a JSON header and exactly `len` raw bytes, cap 64 MiB, latest wins, stop and session end close it, the control lease is renewed by data reads. Rust `DataChannel`, TS `DataChannel`/`Subscription.openDataChannel()`. `--helper-full` makes the Swift helper send full-resolution PNG (otherwise it downscales under the control limit). Tests: defs.rs `data_channel_*` (SIMULATED provider, 3 MiB frames intact; ticket single use and session bound; stalled reader that never reads does not delay stop and is closed; max-age and unsubscribe), smoke test in TS, and REAL `real-capture-big.ts` (fixture `--big`, PNG about 4.1 MB at 1400x1056 through ScreenCaptureKit: control channel refuses with `resourceLimit`, data channel delivers and the centre colour matches): PASS. Not covered: Windows/Linux transports, a data read slower than the 5 s socket write timeout closes the connection (fail closed), no shared-memory path.
