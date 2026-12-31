# monio native host (sidecar + SDK) — first slice

Separate Cargo workspace; the root `monio` crate and `swift/MonioInput` are untouched
(root `Cargo.toml` `include` does not package `native/`). Design source: Drive
`projects/monio/2026-12-17-native-host-sdk` (design proposal v0.1, not measured results).

| Crate | Role |
|---|---|
| `core` | protocol types, 4-byte length framing, closed error codes, latest-wins queue, permission model, capture hub + `Provider` trait, synthetic provider |
| `host` | `monio-host` sidecar: UDS (0700 dir / 0600 socket / 0600 token file, peer-uid check), JSON-RPC 2.0, sessions bound to the control connection |
| `client` | Rust client (one connection = one session; drop releases everything) |

## How to use it (expected usage)

See the `monio-native` skill (`skills/monio-native/SKILL.md`) for the design intent, the client APIs, the wire
protocol, the agent cursor and what to keep when you embed or change this code. In short: start `monio-host`
(headless, owns the permission and the approval policy), connect with the Rust client, the TS client or the `monio`
CLI, open a session, pick an approved window, subscribe, read frames. One session per control connection; the host
never trusts client identity claims.

## Recording and trajectory (groups `record` and `trajectory`)
Two optional groups, off by default and compiled only with the cargo features `record` and `trajectory`. A recording of
one approved window and an agent audit folder start only from an explicit RPC on a session that holds the capability;
the host never starts either by itself. The default providers are synthetic; the host records the real screen only with
`--record-provider real --record-helper ABS_PATH` (Swift `monio-record-helper`, macOS). Embedder duties, retention and
`.partial` recovery are in `EMBEDDING.md` ("Recording and trajectory").

## Gate (one command)

`native/scripts/gate.sh` runs fmt --check, clippy -D warnings and tests (`--no-fail-fast`) for two profiles, each with its own target dir: default (`--workspace`) and featured (`--features record,trajectory,display,input-hook,input-inject`). Before each test run it builds `monio` and `monio-host` with the same features. It sets `TMPDIR` (default `/Users/hk/.xross-tmp`, override `MONIO_GATE_TMPDIR`) and `MONIO_RECORD_HELPER` when the Swift helper exists. Target dirs: `${MONIO_GATE_DIR:-/Volumes/Portable2TB/build/monio-gate}-default` and `-feat`. It exits non-zero on any failure or a `monio-host` left running by the run.

## Status (honest)

| Area (task) | Result |
|---|---|
| M07 private host, auth, session lifecycle, EOF release, out-of-band stop | PASS on SIMULATED capture (`host/tests/lab.rs`, `defs.rs`) |
| M03/M04 windows A/B/C, independent subscriptions, one physical capture per source, slow reader | PASS, SIMULATED |
| M05 stale refs, incarnation reuse, generation/opId dedupe, session-bound refs | PASS, SIMULATED |
| M06 permission check/explain | Rust synthetic probe (with `--synthetic`): SIMULATED; with `--helper` the host answers from the helper's real `MonioConsent` check (REAL, see the bridge section). Swift `MonioConsent` (read-only; never prompts by API choice using preflight calls only — the tests cannot observe prompts): 4 unit tests PASS; real values on this Mac: all four probed capabilities `granted`, owner = the probe's own name |
| M08 JS client (`bindings/ts`, pure TS) | PASS on node; bun ran the same tests once, not in the package script. real host binary with a SIMULATED provider (6 smoke tests); the real-capture e2e uses the real provider |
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
DEF-auth-1b: BUILT. HMAC challenge handshake plus (macOS) a peer code-signing gate: `HostConfig.peer_requirement` / `monio-host --peer-requirement '<codesign requirement>'` identifies the connecting process by its audit token (`LOCAL_PEERTOKEN`, so no pid reuse race) and checks it with Security.framework (`SecCodeCopyGuestWithAttributes` + `SecCodeCheckValidity`); a missing value, an unsupported platform, a malformed requirement or an unsigned peer all deny (fail closed). Tests (`host/tests/peer.rs`, REAL signing, SIMULATED provider): a copy of the test executable ad-hoc signed with the required identifier is served, one with another identifier, the test runner (different identifier), an unsatisfiable `anchor apple` and a malformed requirement are refused. Not covered: Linux/Windows peer identity; a production deployment must NOT use an identifier alone (self-chosen under ad-hoc signing, so any same-uid process can satisfy it). Use a Developer ID requirement with the identifier pinned, e.g. `anchor apple generic and identifier "one.monio.host" and certificate leaf[subject.OU] = "TEAMID" and certificate 1[field.1.2.840.113635.100.6.2.6]` (Developer ID CA; a plain team-OU requirement also matches debuggable Apple Development builds), and the embedder should run with the hardened runtime (code injected into a non-hardened signed app inherits its identity). Known gaps (round 16, CAN-DEFER): a weak or malformed requirement is not rejected at `start()` (a malformed one silently refuses everyone), the test runner in `peer.rs` is ad-hoc signed with a different identifier rather than truly unsigned (so an unsigned peer is not separately proven), Node clients cannot satisfy a team requirement unless run by a signed Node binary;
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
DEF-auth-1b BUILT (protocol 0.3): HMAC-SHA256 challenge handshake (`host.challenge` then `host.hello` with `clientNonce`+`proof`; host returns `hostProof`; labelled length-prefixed inputs; server nonce single use; `HostConfig.require_challenge` refuses bearer hello). At `host.hello` both sides derive `connKey = proof(token, "conn", [serverNonce, clientNonce])` (immutable once set; raw token dropped by clients immediately after hello). Every `data.attach` (`capture`, `audio`, `snapshot`) unconditionally requires a `connKey`-keyed HMAC `proof`, matching `kind`, matching resource ID, and fail-closed peer identity (`pid` + macOS `pidversion` double-sample; `LOCAL_PEERTOKEN` reflects the last process to operate on the peer socket, and `connKey` is the cryptographic binding that holds against polling deputies or PID reuse). Host advertises `data.attach.connKey.v1` and `display.snapshot.v2` (replacing `display.snapshot.v1`); under Option A′, `MIN_CLIENT_VERSION` stays `(0, 1)` while ticket issuance refuses sessions `< (0, 3)` with `unsupported` + `versionMismatch`. Per-session ticket cap is 8 (host-wide 64). On macOS, `--peer-requirement` enforces a single-sample, two-check `SecCodeCheckValidity` (`kSecCSStrictValidate`) against the closed `--peer-anchor` set (`apple-generic` default, `apple`, `root:<40 hex>`, `cdhash:<40 hex>`, or weak `trusted`/`none` requiring `--allow-weak-peer-requirement`). Rust and TS clients use it by default and verify the host proof; tests: `challenge_handshake_authenticates_both_ways_and_is_single_use`, `p1_4_security`, plus the TS smoke tests against the Rust host (cross-implementation match). Peer code-signing identity: BUILT, see DEF-auth-1b.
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
System audio through the host (2026-12-17): capability `audio.system` (default denied, granted like `screen.read`); `audio.subscribe` / `audio.dataChannel` / `data.readAudio` give each subscriber a bounded 500 ms FIFO of float32 interleaved 48 kHz stereo chunks (drop-oldest, `droppedBefore` reports the discontinuity, `ptsNs` on the host monotonic clock) fed by ONE shared helper ScreenCaptureKit capture that refuses without Screen Recording. Swift: `HostAudioSource` in `MonioHostSource`. Details and verification in `DESIGN-obs-bridge.md` ("Host step 2"). The Rust and TS clients do not wrap these methods yet.
Permission guide (user request 2026-12-17, modelled on how UU Remote and similar remote-control apps guide authorization): `swift/Sources/MonioPermissionGuide` (reusable library: `PermissionGuideController` with one row per permission and live read-only status, and `DragToAuthorizePanel`) plus the demo app `monio-demo-app` (`native/scripts/build-demo-app.sh` builds `MonioDemo.app`, id `one.monio.demo`, generated icon, ad-hoc signed unless `SIGN_ID` is set). Clicking "Open Settings" (or launching with `--open screen.read`) opens the matching Privacy pane and shows a floating panel at the bottom of the System Settings window with the app icon; dragging the icon into the pane's list is the same file drop as the "+" button and authorizes the app. It follows the Settings window and closes itself once the permission is granted; after Screen Recording is enabled it tells the user to restart the app. Status: PASS for display (launched `MonioDemo.app --open screen.read`, screenshot shows the Screen & System Audio Recording pane with the panel at the bottom of the Settings window). NOT verified: the actual drag-and-drop into the list (it changes the user's privacy settings, so it is left to the user), the Accessibility pane, a Retina/multi-display layout, and no automated UI test. This is the sidecar's per-session consent surface only for OS permissions; the per-session approval prompt (which client may read which window) is still the library callback (`SessionPolicy`), with no UI yet.

Per-session approval UI (DEF-authz-2b, built 2026-12-17; updated under Item 547 Batch 2 `P1-2`): `monio-host --approval-cmd <program>` runs `<program> <client label> <capability>...` for every `session.open` that still has capabilities after the host ceiling (`native/host/src/approval.rs`). The program prints `{"allow":[...]}` and exits 0; anything else (non-zero exit, garbage, timeout 60 s, missing program) denies everything, the answer can only narrow the request, the label is stripped of control characters and truncated, passed as one argv entry (no shell), prompts are serialized on a shared `DialogGate`, and the timeout kills the whole process group.

Dynamic per-target approval (Item 547 Batch 2 `P1-2`): `monio-host --target-approval-cmd <program>` runs `<program> --mode target` with a single JSON request on stdin (`mode`, `nonce`, `targetKey`, `kind`, `clientLabel`, `peerPid`, `peerPath`, host-resolved `subject` with full canonical paths up to 1024 bytes and host-derived `appName`, never unverified caller `bundleId`) and accepts ONLY stdout JSON (`<= 4096` bytes) where `"allow"` is a strict JSON boolean `true`, `nonce` matches in constant time, and `targetKey` matches. Mutually exclusive with `--approve all` and `--approve <Apps>` (exit 2). On Unix, BOTH `--approval-cmd` and `--target-approval-cmd` must be absolute paths to regular files that are not symlinks, owned by the host user or root, and not writable by group or others (`mode & 0o022 == 0`); violations exit 2 at startup. Cooldown (30 s, keyed by `peer.path + pid:pidversion` so separate instances do not collide, plus a looser 12/min per-executable cap) and the per-session rate cap (4/min) are enforced BEFORE arming the shared `DialogGate` so refused requests never hide overlays or suspend the host. When any session or target dialog opens, all cursor and annotation overlays are hidden host-wide, and `inputinject.send`, `input.act`, `cursor.*`, `annotation.*`, `menu.invoke`, and `window.manage` return retryable `Busy` with reason `consentDialogActive` while the dialog is open and for 1.5 s after close; queue overflow and drain timeouts fail closed without starting denial cooldown. Consent-requiring `targets.pick`, `display.pick`, and unapproved `window.manage` steps are refused inside `batch.run` / `batch.script` with `ConsentNeeded` + `notBatchable`. `swift/Sources/MonioApprover` (`monio-approver`) implements both session and `--mode target` dialogs with window level strictly above `.screenSaver` (`A1`) and a custom `AllowDecisionView` (`A2`) that fires only from a validated real hardware HID `leftMouseUp` matching a recent in-bounds `leftMouseDown` (keyboard, VoiceOver, Switch Control, Screen Sharing, and synthetic events cannot click Allow). Platform limits: command-based target approval is Unix-only (non-Unix fails closed), and `launchApp` / `killApp` by `bundleId` resolves running bundles/apps on macOS only. Status: host side PASS (automated tests with mocked/script approvers, SIMULATED providers); live unlocked signed-Mac interactive click/AX/overlay checks remain pending.

Final gate (round 17) on 0bbf0be: one MUST-FIX, fixed: the approval dialog had Return as the Allow key, so a stray Enter typed into another app could grant. Now Return = Deny, Allow is disabled for 1.2 s after the dialog appears, and `--approval-cmd` must be an absolute path (relative values would resolve through PATH); the approver's process group is also killed after a clean exit so a descendant holding stdout cannot block the prompt gate. Deferred (CAN-DEFER, close before production): per-peer cooldown and queue cap against prompt bombing; pass the verified peer path/signing identity to the approver instead of the self-declared label (bidi characters also pass the filter; neither shipped client sends `client`); handshake has no pid binding; approval is host-wide by display name; weak peer requirements accepted. The Swift dialog change was built, not re-run.

Round 17 fix verification (same Fable session, read by code): must-fix CLOSED, no MUST-FIX remaining. Deferred: the group kill after a clean exit runs after the child is reaped, so in theory a reused pid could be signalled (fix: put the approver in a group the host holds a handle to, or read stdout with a deadline instead of killing); Escape no longer denies (closing the window still does).

Prompt-bombing limits (deferred item closed, 2026-12-17): the approval policy denies at once, without a dialog, when 4 opens are already waiting for the gate, and a label that was denied gets no new dialog for 30 s (`command_policy_with` sets the cooldown). The label is self-declared, so the cooldown limits annoyance only; the queue cap bounds starvation. Test `denial_starts_a_cooldown_and_the_waiting_queue_is_capped` (shell-script approver, SIMULATED provider). Still open: verified peer identity in the dialog, pid binding, approval by display name.

Final overall gate at 7bfb395 (Fable, same session): MUST-FIX none; branch judged mergeable as the embeddable first slice. The waiting counter is now released by a drop guard (was: not decremented on a panic in `run_once`). Deferred to production, all recorded: cooldown is keyed by the self-declared label and also set for spawn failure/timeout (key it by verified peer identity); handshake pid binding (relay); approval host-wide and by display name; weak peer requirements accepted; prompt-bombing by changing labels; per-read `list` calls and minimised-window reaping; idle path unproven on real windows; Windows/Linux transports; stable Developer ID grant persistence untested.

Verified peer in approval (first version, superseded by the Round 18 paragraph below: the path is now resolved from the audit token, not `LOCAL_PEERPID` + `proc_pidpath`; closes the "dialog shows verified identity" and "cooldown keyed by label" deferrals, 2026-12-17): `SessionPolicy` now receives a `PeerInfo {pid, path}` read from the kernel (`LOCAL_PEERPID` + `proc_pidpath`, macOS; empty elsewhere). The command policy keys the post-denial cooldown by the peer's executable path (falls back to the label when unknown), so changing the self-declared label no longer escapes it, and passes `MONIO_PEER_PID` / `MONIO_PEER_PATH` to the approver, whose dialog shows "Program: <path> (pid N)" above the self-declared name. Tests: `approver_sees_the_kernel_observed_peer_not_just_the_label` (pid and path equal the test process), cooldown test updated (new label from the same process still cools down); Rust 6 approval tests pass, dialog rendered with a sample peer. Limits: the path is informational (a binary can be moved or replaced; the signing gate is `--peer-requirement`), pid is read at accept time, host-wide approval by display name and handshake pid binding stay open.

Round 18 must-fix (Fable): the peer path was looked up by pid after accept, so a client could connect from a child that then `exec`s a trusted binary and have the dialog name that binary; and the path was shown unsanitised. Fixed: `peer_info` now resolves pid and path from the audit token (`SecCodeCopyGuestWithAttributes` then `SecCodeCopyPath`), which fails (empty `PeerInfo`, dialog says "could not be identified") when the process has exec'd since connecting; `peer_satisfies` shares the same helper. The approver strips control, format and bidi-override characters from every string it shows. Not tested: the exec race itself (no test spawns a child that connects then execs; only the happy path is covered by `approver_sees_the_kernel_observed_peer_not_just_the_label`). Deferred (CAN-DEFER): any process of the same binary (e.g. `node`) can put the real client into the 30 s cooldown; copying the binary to a new path evades it.

Weak and malformed peer requirements (updated under P2-7 / A4, protocol 0.3): `monio-host --peer-requirement` exits 2 at startup when the text does not parse (`SecRequirementCreateWithString`). Anchor enforcement is no longer a substring check: at accept time, the host runs two independent `SecCodeCheckValidity` calls (`kSecCSStrictValidate`) on a single `LOCAL_PEERTOKEN` guest code object — the operator requirement and a closed-set `--peer-anchor` (`apple-generic` default, `apple`, `root:<40 hex>`, `cdhash:<40 hex>`, or weak `trusted`/`none` requiring `--allow-weak-peer-requirement`). Invalid anchor values or weak anchors without `--allow-weak-peer-requirement` exit 2. With no `--peer-requirement`, there is no code-signing gate (and `--peer-anchor` is ignored with a warning). An unpinned `anchor apple generic` requirement logs a startup warning (F15). Test: `weak_or_malformed_peer_requirement_is_refused_at_startup`, `host/tests/peer.rs` (ad-hoc fixtures pass `PeerAnchor::None`; default `PeerAnchor::AppleGeneric` refuses ad-hoc peers). Remaining deferrals: handshake pid binding (relay), host-wide approval by display name, Windows/Linux transports, stable Developer ID persistence.

FINAL OVERALL GATE at 75ca5d0 (Fable 5.2, same reviewer session, round 20): MUST-FIX none, verdict GO for feat/native-host as the embeddable first slice. Notes on 75ca5d0: the `anchor` check is a substring test (bypassable by `identifier "anchor"`, `anchor apple or identifier "x"`, `!anchor apple`; a bare `anchor apple generic` accepts any Apple-issued certificate). It guards an operator footgun, not an authorization boundary, because the requirement text comes from the operator, not the peer. Deferred, all CAN-DEFER and open: semantic requirement check instead of a substring test; exec between `guest_of` and `SecCodeCopyPath` untested; handshake has no pid/audit-token binding (relay); bearer hello accepted unless `--require-challenge`; window approval host-wide by display name; prompt-bombing by varying label or path, cooldown shared by same-binary processes; per-read helper `list` calls and minimised-window reaping; idle path unproven on real windows; TS DataChannel listener leak and quadratic buffering; `killpg` after reap; Windows/Linux transports; stable Developer ID grant persistence untested.

TS deferrals closed (2026-12-17): `DataChannel` no longer leaves an `abort` listener behind per wait (removed after each wait; test `a signal reused across many reads keeps no abort listeners` fails on the old code with "listener left after read 0", passes now), and both `DataChannel` and `MonioClient` keep received chunks in a list and join them once instead of re-copying the whole buffer on every chunk (quadratic for the 4 MB frames). TS smoke 6/6 three times; real capture and real large-frame e2e re-run PASS after the change (ScreenCaptureKit, real windows). The buffering change has no timing benchmark; it is correct by the e2e result, not measured. Remaining TS gap: no backpressure (a host sending faster than the reader drains grows memory until the cap per read).

Final gate at 582c3cd (Fable, same session, round 21): MUST-FIX none, GO for feat/native-host. `#onData` arithmetic, split/multiple/empty chunks, listener removal and non-aliasing of returned views checked correct by reading (TS smoke not run by the reviewer; I ran it 3x and the real e2e). CAN-DEFER (pre-existing): an abort inside `DataChannel.#rpc` outside `next()` leaves a late response in the stream; `next()` already destroys the socket on abort, so only direct internal callers are affected.

Round 22 (whole-branch gate at 78a2e94): the reviewer found `native/target/` tracked (2,840 build artefacts, about 237 MiB, added by c74a035: a cargo run without `CARGO_TARGET_DIR`). Fixed by rewriting the 9 local, never-pushed commits from c74a035 on so they no longer contain it (`git filter-branch`, backup branch `backup/pre-untrack-target-78a2e94` keeps the old history; the source tree is identical, checked with `git diff` against the backup) and adding `target/` to `.gitignore`. Stale lines corrected: M08 row (6 smoke tests, real host with a simulated provider), and the first peer paragraph now says it is superseded. Still true: the claim that an exec after connect yields an empty `PeerInfo` rests on the reviewer's scratch probe, not on a test in this repo.

`monio` CLI (2026-12-17, user question "can I test a running daemon from a CLI?"): before this, a running `monio-host` could only be driven through the Rust/TS client libraries and the samples. `native/client/src/bin/monio.rs` is now a command-line client: `monio --runtime-dir DIR status | permissions [capability] | targets | read <index|target-id> [--out FILE] [--count N] [--timeout-ms MS]`. It opens a session, lists targets, picks and reads frames to files (never to the terminal), and is limited by the host's own `--approve` and approval policy. Exit codes: 0 ok, 1 refused/failed, 2 usage. Evidence: `monio_cli_reads_a_running_host` (SIMULATED provider: status, permissions, three targets, two live frames with `SRC-B`, unknown target = 1, bad usage = 2) and one manual REAL run (host with the Swift ScreenCaptureKit helper approving only the fixture app: `monio read` returned two live 640x536 PNG frames of "Monio Fixture B", checked by eye). There is no GUI "daemon app": `monio-host` is a headless process started with a runtime dir; real capture needs Screen Recording granted to whatever launches it (use `MonioDemo.app` to grant). Not reviewed by Fable.

G12 first-run guide (2026-12-18): `monio [--runtime-dir DIR] permissions guide [--json] [--simulate SPEC]` prints which OS permission each group needs, which process holds it and how a person grants it (`permissions.check {}` on the host); `monio permissions open <pane>` opens a System Settings pane only for a person at a TTY. Nothing requests a permission. Decisions: `G12-DESIGN.md`; embedder notes: `EMBEDDING.md` "First run: permissions".

Agent cursor (2026-12-17, user request "show a cursor like cua does"): `swift/Sources/MonioAgentCursor` (library) and `monio-cursor` (tool: `demo | move X Y | click X Y`). A click-through, non-activating NSPanel (level screenSaver, all Spaces, over full-screen apps) sized to the sprite is moved per frame along a planned trajectory; the real pointer, focus and z-order are never touched. Motion (`CursorMotion.swift`, pure maths, 7 unit tests PASS): cubic-Bezier arc, minimum-jerk speed, Fitts-law duration (smaller target = slower approach), optional spring settle, heading follows the path tangent and returns upright. Effects: rounded arrowhead with halo, idle float that eases to zero at a click, press (squish) and ripple ring. Evidence: one REAL run seen in screen captures (cursor visible mid-demo); not yet wired to the host (no `cursor.*` protocol methods) and never an authorization signal. Not reviewed by Fable.

## Building without system audio

The `audio` Cargo feature (default on, in `monio-native-core` and `monio-native-host`) compiles in the system-audio hub, the `audio.subscribe/unsubscribe/dataChannel` methods, `data.readAudio` and the `audio.system` feature advertisement. A consumer that only needs capture and UI automation builds with `cargo build -p monio-native-host --no-default-features`: no audio code is compiled, `audio.*` answers as an unknown method, and `audio.system` is not advertised. The capability names `audio.mic`, `audio.playback` and `audio.system` stay in the protocol vocabulary (`core/src/permissions.rs`) in both builds.

MCP (native, 2026-12-17): `monio --runtime-dir DIR mcp [--http [PORT]]` is a read-only MCP server inside the `monio` binary, built on the official Rust SDK `rmcp` (cargo feature `mcp`, default on; stdio by default, Streamable HTTP on loopback with a bearer token). Tools: `monio_list_targets`, `monio_read_frame`. No Node needed; see `native/DESIGN-obs-bridge.md` ("MCP: now on the official rmcp SDK"). SIMULATED-provider tests in `host/tests/mcp.rs` use the official rmcp client; not yet run against a real window.

Capability registry (design doc 19, step X1, 2026-12-18): `native/capabilities.toml` lists the capability groups (core, screen, audio-system, ui-tree, ui-act, input-*, record, obs, mcp, ...). `core/src/registry.rs` mirrors it and a test fails on any difference. The host's `NOT_COMPILED_IN` refusal is now derived from it, and the new RPC `host.describe` (Rust: `Client::describe`) reports each group as `available` or `notCompiledIn`, plus capabilities and served methods. Effect today: a host refuses to grant camera, mic, ui.read, input.control and other groups it does not implement, even when `--grant` names them (test `host/tests/describe.rs`, SIMULATED). `ui-act` is reported as the SIMULATED fixture action only. Not done yet: generating the registry file, deriving profiles from groups, MCP tool selection, the checker comparing `host.describe` with a profile.

MCP tool selection (design doc 19, step X4, 2026-12-18): `monio mcp --tools monio_list_targets,monio_describe` serves only the named tools (an unknown name fails at startup; since S3 a selection may also name a compiled tool that is off by default, such as the `input-control` tools, and only such a selection serves it). Tools today: `monio_describe` (core), `monio_list_targets`, `monio_read_frame` (screen). Compile-time removal per group and session-grant narrowing are not done yet. Test: `mcp_tool_selection_narrows_and_rejects_typos` (official rmcp client, SIMULATED host).

## Desktop control (design doc 19, step X5), macOS first

### Group `window` (cargo feature `window`, default on) — S1, 2026-12-18
- RPC `window.list` (capability `window.list`, new, read-only, in group `window` beside `window.manage`): every normal window with `windowId`, `pid`, `app`, `onScreen`, `frame {x,y,w,h}`, `approved`, and `target` when the window is also a capture target. A title is present **only** for a window approved for the session through the existing `targets.pick` model (same rule as `targets.list`); refused, never prompted. MCP tool `monio_list_windows` (group `window`).
- Status: **SIMULATED** (`--synthetic`: windows A, B, C mirror the synthetic capture sources, D is off-screen and not a capture target) — tests `host/tests/window.rs`, negative `host/tests/no_window.rs` (`cargo test -p monio-native-host --no-default-features`). **REAL** provider `monio-window-helper` (Swift, `CGWindowListCopyWindowInfo`, `monio-host --helper ... --window-helper PATH`): built, symbols checked, **NOT RUN** in this session (lead rule: SIMULATED only). Owner step to run it: none for the list itself (CGWindowList needs no grant; without Screen Recording the OS leaves titles empty).
- Group states in `host.describe` and `session.open`: `available` (compiled and a provider is configured), `backendUnavailable` (compiled, no provider: e.g. a host started without `--synthetic`/`--window-helper`), `notCompiledIn`. `session.open` now returns additive `deniedReasons {capability: notCompiledIn|backendUnavailable|notGranted|policy}`. A call to a method of a missing group answers `unsupported` with the new additive `RpcError.reason` (`notCompiledIn` / `backendUnavailable`); the error-code enum is unchanged.
- Registry: `capabilities.toml` groups now carry `rpc_methods` and `mcp_tools`; `host.describe.methods` lists a group's methods only when it is compiled; test `client mcp::tests::tools_match_registry` keeps the MCP `TOOLS` table equal to the registry per compiled group. The MCP session asks only for the capabilities of the selected tools.
- Trimming check: `scripts/group-markers-check.sh` builds a host with `--no-default-features` in its own target dir and asserts no `CGWindowList`/`AXUIElement*` symbols and no window/ui-tree provider code in it or in `monio-capture-helper`; positive controls on the default host and the group helpers.
- Decisions (no owner question needed): (1) the window list lives in its own helper product `monio-window-helper`, not in `monio-capture-helper`, because putting `CGWindowListCopyWindowInfo` into the capture helper would put the window group's OS symbol into every screen-only build; (2) window approval reuses `targets.pick` (one approval model for pixels, titles and trees); (3) `window.list` and later `ui.*` read calls refuse after `session.stop` like capture reads.

## HostHandle (Studio S03, Rust, 2026-12-18)

`monio_native_client::handle::HostHandle` (`native/client/src/handle.rs`, std only) starts, restarts and stops one `monio-host` child for a runtime dir. `start` spawns the host with `--runtime-dir` plus the extra `HostOptions.args`, waits up to 10 s for its stderr "ready" line, and gives generation 1. Concurrent starts on the same dir share one child (process-wide registry; the others get a clone with the same pid and generation). `restart` kills the child, starts a new one, and bumps the generation, so a client connected before it fails its next call. `stop` is idempotent. `is_running`, `wait_for_exit` and `pid` expose crashes. Dropping the last handle kills and reaps the child.

REAL: the child is a real `monio-host` process (kill, restart and crash detection use real signals). SIMULATED: its provider (the tests pass `--synthetic --approve all --grant screen.read`). Tests: `native/host/tests/handle.rs` (7 tests: start and describe, 8 concurrent starts give one pid, restart and old-client failure, idempotent stop and NotRunning, SIGKILL seen as a crash, drop leaves no process, missing binary gives Spawn).

NOT done: Swift and TS bindings, Windows inherited-handle `--token-fd` handoff (on Unix, `HostHandle` now passes a fresh random token over an inherited socketpair `--token-fd <fd>=10+ --require-challenge`, omits `host.token`, and enables `parent_watch`, so external `Client::connect(dir)` and `monio mcp` cannot attach to a Unix handle-spawned host), peer-requirement hooks, invalidating MCP sessions on restart, and a registry key that normalises path spellings (the same dir written two ways gets two children).

### Group `ui-tree` (cargo feature `ui-tree`, default on) — S2, 2026-12-18
- RPC `ui.snapshot {target, maxDepth?, maxElements?}` (capability `ui.read`): accessibility tree of ONE window approved for the session (`targets.pick`; an unapproved window is refused `notAuthorized` + next `targets.pick`, never prompted). Pre-order `elements` with `elementToken` `<snapshotId>:<n>`, `index`, `parent`, `depth`, `role`, `label`, `value`, `frame`, `actionable`; `truncated` when depth (default 32, max 64), element count (default 500, max 2000) or the helper's 3 s budget cut it; label/value capped at 512 chars. A new snapshot of a window replaces that session's previous one and lists it in `replaced` (at most 16 live snapshots per session; the oldest is replaced beyond that).
- RPC `ui.element {elementToken}`: resolves a token of this session (the lookup `ui-act` will use). Replaced snapshot: `staleTarget` + reason `staleElementToken`; unknown, malformed, out-of-range or another session's token: `notFound` + reason `unknownElementToken` (no detail); window closed or replaced: `staleTarget`; after `session.stop`: `stopped`. Snapshots and tokens die with the session.
- MCP tool `monio_get_window_state {target, maxDepth?, maxElements?}` (group `ui-tree`): picks (approves through the host policy) then snapshots; returns the JSON above. The screenshot stays in `monio_read_frame`.
- Status: **SIMULATED** tests pass (`host/tests/ui_tree.rs`: tokens, replacement, stale/unknown/foreign tokens, unapproved and unapprovable windows, missing capability, limits, stop, MCP via the official rmcp client; `host/tests/no_ui_tree.rs` with `--no-default-features`: `notCompiledIn`; core unit tests `uitree::tests`). **REAL** `monio-ui-tree-helper` (Swift target `MonioUITree`, `AXUIElement`; maps AX windows to CGWindowIDs with the private `_AXUIElementGetWindow`, falling back to frame match): run once by hand on 2026-12-18 against `monio-fixture-window` only, over its stdio protocol (AX was already granted to the responsible process; checked with the helper's no-prompt `trusted` command): window A gave 6 elements (window, 3 title-bar buttons, group, title text), not truncated; `monio-window-helper` listed both fixture windows with pid, id, frame. The host-integrated REAL path (`monio-host --helper <capture> --window-helper ... --ui-tree-helper ...`) is **NOT RUN**: its targets come from the ScreenCaptureKit helper.
- Owner step for the REAL path on another Mac or for a signed embedder: grant Accessibility (System Settings > Privacy & Security > Accessibility) to the app that launches `monio-ui-tree-helper` (TCC attributes it to the responsible process). Monio never prompts; without the grant `ui.snapshot` answers `consentNeeded` + next `openSettings`.
- Decisions: (1) product name follows the repo's helper convention: target `MonioUITree`, executable product `monio-ui-tree-helper`; (2) the ui-tree helper finds the window's pid with `CGWindowListCopyWindowInfo` for that one window (so the `window` group is not required by `ui-tree`); (3) tree elements are a flat pre-order list with `parent` indexes rather than nested JSON, so limits and tokens are indexes; (4) tokens are session-bound and remembered (bounded, 1024) after replacement only to tell `stale` from `unknown`; (5) no `query`/`since` filters yet (design 5.2 lists them; deferred until `ui-act` needs them).

### Group `input-control` (cargo feature `input-control`, default compiled, never granted by default) — S3, 2026-12-18
- RPC `input.act {op, elementToken? | target + x,y, ...}` (capability `input.control`): ONE action in ONE window approved for the session. `op`: `click` (`button` left|right, `count` 1|2), `drag` (`x,y` to `toX,toY`), `scroll` (`dx,dy` points), `type` (`text`, into the element or the window's focused element), `key` (`key` + `modifiers` cmd|shift|alt|ctrl|fn), `set_value` (`elementToken` + `value`). Coordinates are window-relative points. Text is capped at 4096 characters.
- Every success carries `delivery {mode: ax|pid-event|foreground, effect: confirmed|unverifiable}` (PARITY G5). `confirmed` only when the provider re-read the effect (the typed or set value); an AX press or a posted event is `unverifiable`.
- Refusals, all typed, never prompted: replaced snapshot → `staleTarget` + `staleElementToken` (also when the live element no longer matches role and frame); element of another window than `target` → `notAuthorized` + `elementOutsideWindow`; unapproved window → `notAuthorized` + next `targets.pick`; secure text field for `type`/`set_value` (also a secure *focused* field for `type` without an element) → `notAuthorized` + `secureField`; point outside the window → `badRequest` + `outsideWindow`; only a foreground delivery would land (window not on screen) → `notAuthorized` + `foregroundRequired` unless the call passes `allowForeground: true` AND the session holds `input.control.foreground`; Accessibility or PostEvent access missing → `consentNeeded` + `accessibilityNotGranted` + next `openSettings`, and `session.open` denies `input.control` with reason `consentNeeded` up front. After `session.stop`: `stopped`; nothing is dispatched on any refusal.
- MCP tools `monio_click`, `monio_type_text`, `monio_press_key`, `monio_scroll`, `monio_drag`, `monio_set_value` (group `input-control`): compiled, but **off unless named** in `monio mcp --tools ...`; they never pass `allowForeground`. Each picks the window through the host policy, then calls `input.act`.
- REAL provider `monio-input-helper` (Swift target `MonioInputHelper`, `monio-host --input-helper PATH`): element tokens via `AXPress` / `AXShowMenu` / `AXValue`, pixels and keys via `CGEventPostToPid` with the window number set; it re-walks the tree with the same code as the ui-tree helper (shared read-only target `MonioAXRead`) and checks role and frame before acting; trust is read with `AXIsProcessTrusted()` and `CGPreflightPostEventAccess()` only. The foreground path (activate, raise, HID tap, pointer put back) exists but only runs when allowed.
- Status: **SIMULATED** tests pass (`host/tests/input.rs`: every op and refusal, foreground flag + capability, Accessibility missing, not granted, no provider, stop, MCP off-by-default and acting when selected; `host/tests/no_input.rs` with `--no-default-features`: `notCompiledIn`). **REAL**, 2026-12-18, helpers over stdio against `monio-fixture-window --controls` only (no host; its targets need the ScreenCaptureKit helper), with WeChat frontmost the whole time:
  - click the button by token: landed (`clicked 1`), `ax`/`unverifiable`;
  - type `monio` into Name by token: landed (`text=monio`), reported `ax`/`confirmed`: the posted key events did not reach the inactive window, so the helper appended through `AXValue` and re-read it;
  - `set_value` Name `Ada`: landed, `ax`/`confirmed`;
  - Password type and set: refused `secureField`; pixel outside: refused `outsideWindow`;
  - front app, pointer position and fixture activation unchanged throughout; no dialog appeared.
  - **Pixel click by `CGEventPostToPid` did NOT land** in the inactive AppKit window (also with a first-mouse button, `--first-mouse`): reported honestly as `pid-event`/`unverifiable`. Known limitation; landing background pixel clicks on AppKit needs a private SkyLight route (as cua-driver does) or the foreground fallback. Recorded as follow-up, not attempted here.
  - Host-integrated REAL path and the foreground fallback: **NOT RUN** (the fallback raises a window and moves the owner's pointer).
- Runnable example: `native/client/examples/input_act.rs` (header shows the two commands; run here against a SIMULATED host: press `ax/unverifiable`, type `pid-event/confirmed`, pixel `pid-event/unverifiable`, outside refused).
- Trimming: `scripts/group-markers-check.sh` also denies `CGEventPostToPid|AXUIElementPerformAction|AXUIElementSetAttributeValue` and `HelperInput|SyntheticInput|monio-input-helper` in the cut host and capture helper, denies the action symbols in the window and ui-tree helpers, and has positive controls in the default host and the input helper.
- ui-tree change: elements now carry `secure`; a secure field's value is never returned (host strips it, helper never reads it).
- Decisions (no owner question needed): (1) design 19 §5.2 listed no MCP tools for input; the slice brief asked for them, so they exist but are off unless named (default MCP stays read-only); (2) `input.control.foreground` is a separate capability in the same group, never implied by `input.control`; (3) cargo feature `input-control` requires `ui-tree` (tokens), and is in the host's and client's default features for development, while the capability is granted only by `--grant`; (4) the walk is shared code so a token index means the same element in both helpers; (5) an AX press reports `unverifiable` because nothing re-reads its effect.
- Owner step for the REAL path on another Mac or a signed embedder: grant Accessibility to the app that launches `monio-input-helper` (it covers PostEvent on current macOS). Monio never prompts.
### Cursor modes for agent demo recordings (`cursorMode`, `monio_move`, `pointer: virtual`) — 2026-12-20

An agent that drives apps through MCP can make a demo recording with a visible, smoothly moving cursor. Each input call
picks a mode with the optional parameter `cursorMode` (RPC `input.act` and the MCP tools `monio_click`, `monio_drag`,
`monio_scroll`, `monio_type_text`, `monio_press_key`, `monio_move`):

- `background` (default when the session owns no virtual recording; unchanged behaviour): the action is delivered in the
  background (AX or a posted event), the real pointer and focus do not change. `op: move` is refused here
  (`badRequest` + `moveNeedsCursorMode`).
- `virtual` (default while the session owns a recording started with `pointer: "virtual"`): the action is still delivered
  in the background, but the host forwards each successful click, drag, scroll and move to the record helper, which writes
  it into that recording's pointer track as an eased path (minimum-jerk travel on a slight arc, then down/up at the exact
  point, or down, drag samples, up). Element actions use the element centre. The real pointer is not sampled at all in such
  a recording. Only points inside the recorded window or display are written (`track: outsideTarget` otherwise), only
  the owning session's actions are written, and nothing about typed text or keys. `monio_move` in this mode only moves the
  recorded cursor (`delivery {mode: virtual, effect: none}`). Asking for `virtual` without an owned virtual recording is
  `conflict` + `noVirtualRecording` (next `record.start`).
- `foreground` (cua-like): the helper activates the window, moves the REAL pointer along an eased path to the point, then
  acts, and leaves the pointer there. Before every button, wheel or key event it checks that the target window is still the
  frontmost window under the point (keys: the frontmost window); otherwise the call stops with `conflict` +
  `targetNotFrontmost` and nothing more is sent, so it never clicks or types into another window. Needs BOTH the host
  operator's `--grant input.control.foreground` AND an MCP server started with `--allow-foreground`; without either it is
  `notAuthorized` + `notGranted` (next `session.open`). A provider without the mode answers `unsupported` +
  `foregroundModeUnsupported`. **Release builds disable `input.control.foreground`, `cursorMode: "foreground"`, legacy
  `allowForeground: true`, and `monio mcp --allow-foreground`** (`unsupported` + `foregroundModeUnsupported` / CLI exit 2)
  pending `R16-1`/`R16-2` foreground isolation hardening; release builds therefore also disable all real Windows input
  (`Win32InputProvider` requires foreground mode) until that hardening lands. This is separate from the older `allowForeground` fallback flag.

`record.start` / `monio_record_start` take `pointer: "sampled"` (default, the real pointer as before) or `"virtual"`;
`virtual` needs `cursor: "separate"` (`badRequest` + `virtualPointerNeedsSeparateCursor`). Input results carry
`cursorMode` (when asked or not background) and, for virtual pointer actions, `track`: `written`, `paused`,
`outsideTarget`, `otherTarget` (the recording shows another window), `noGeometry` or `failed`. A failed track write never
fails the action.

Commands (default MCP stays read-only; tools are served only when named):

```bash
# background (unchanged)
monio --runtime-dir DIR mcp --tools monio_list_targets,monio_get_window_state,monio_click,monio_type_text
# virtual: host also needs a recorder (real: --record-provider real --record-helper PATH --recordings-dir DIR) and
# --grant ...,input.control,screen.record; the client binary built with --features record
monio --runtime-dir DIR mcp --tools monio_list_targets,monio_get_window_state,monio_click,monio_drag,monio_move,monio_type_text,monio_record_start,monio_record_stop
# foreground: host --grant ...,input.control,input.control.foreground (owner decision), then
monio --runtime-dir DIR mcp --tools monio_list_targets,monio_get_window_state,monio_click,monio_move --allow-foreground
```

- Swift: `MonioRecordHelper/VirtualPointer.swift` (planner on `MonioAgentCursor.MotionPlanner`, helper command `pointer`
  in the one-shot and `--worker-v2` protocols); `MonioInputHelper/Foreground.swift` (`ForegroundDriver` over a
  `ForegroundSystem` seam; the real system lists windows front to back with `CGWindowListCopyWindowInfo`).
- The recorder also needs an indicator: from the command line only `--record-indicator stderr`, which a release host
  refuses, so use a debug build (or install `RecordConfig.indicator` in your own host binary).
- Status: **SIMULATED** tests pass: `host/tests/input_cursor_modes.rs` (SyntheticInput + SyntheticRecorder: exact forwarded
  actions, ownership, refusals, capability gating), `host/tests/cursor_modes_e2e.rs` (host + real `monio-record-helper` on its
  synthetic source + `monio mcp`: eased track, exact click, no real-pointer reads, foreground gating), Swift
  `VirtualPointerPlannerTests`, `VirtualPointerRecordingTests` (counting pointer probe stays at 0 reads),
  `MonioInputHelperTests` (fake system: covered window refuses before any button event, no jump back, keys need the front
  window). **NOT RUN**: real ScreenCaptureKit recording with a virtual track, the real foreground path (activation, real
  pointer, frontmost detection).

### Group `display` (cargo feature `display`, default OFF) — G7, 2026-12-18

One-shot screenshot of a whole display or a region (`capture.display`), capability `screen.display.read` (distinct from
`screen.read`, which is frames of an approved window). Build: `cargo build -p monio-native-host --features display --bins` and
`cargo build -p monio-native-client --features display --bin monio`. A host without the feature answers `notCompiledIn` even with a forged `--grant`.

- RPCs: `display.list` (ids, `frame` in global points, `pixelSize`, `scale`, `primary`, `approved`; no names), `display.pick`
  (`{displayId}`: the per-session approval; only `--approve all` approves a display, an app-name policy never does, because a
  display shows everything on it), `display.capture` (`{displayId, region?, format?: png|jpeg, maxBytes?}`).
- **Region convention:** `{x, y, w, h}` in whole PIXELS of that display's bitmap, local to the display, origin top-left, y down. Not points
  (a 1440x900-point 2x display has 2880x1800 pixels), and independent of the display's global position (a display left of the primary has a negative global x
  but its region still starts at 0,0). A region not fully inside the display is `badRequest`/`regionOutsideDisplay`, never clamped. Other typed
  refusals: `emptyRegion`, `badRegion`, `regionTooLarge` (resourceLimit), `unknownDisplay` (notFound), `displayNotApproved` (notAuthorized, next `display.pick`),
  `maxBytesExceeded` (resourceLimit; no image bytes in the refusal), `badFormat`, `formatUnsupported`, and `consentNeeded`/`screenRecordingNotGranted`.
- Result: `{displayId, region, pixelSize, format, mime, bytes, maxBytes, dataB64, provider, simulated}`. The image travels inline in the 256 KiB control frame, so
  `maxBytes` is clamped to 180000; ask for a region or `jpeg`. The data channel is not used (follow-up). The host never writes the image anywhere (tested: no file
  appears, and none after a `kill -9`).
- `--synthetic` serves SIMULATED displays 1 (2880x1800 px at scale 2), 2 (1920x1080, global x -1920) and 3 (160x100) as generated PNGs whose pixel (x, y) is
  `(x mod 256, y mod 256, tag)`; no JPEG. REAL provider: `--display-helper PATH` = swift `monio-display-helper` (ScreenCaptureKit one-shot, preflight only; never
  requests or prompts; without Screen Recording it answers `consentNeeded`). REAL path NOT RUN by the agent.
- MCP: `monio_list_displays`, `monio_screenshot_display` (off unless named in `--tools`; picks the display, then captures; returns an image block).
- Example: `cargo run -p monio-native-client --example display_shot -- RUNTIME_DIR --display 3 --region 0,0,64,64 --out /Volumes/Portable2TB/tmp/shot.png`.
- Tests: `host/tests/display_{capture,refusals,process,helper,mcp,not_compiled}.rs`, `core/src/display.rs`, swift `MonioDisplayHelperTests`; markers in `scripts/group-markers-check.sh`.

## Embedder lifetime and explicit token (Studio S03b, 2026-12-18)

- Parent-death exit (unix): a `monio-host` started with `--token-fd N` polls its parent every 500 ms (`getppid()` against the parent recorded at startup). When the embedder is gone (SIGKILL included) the host runs the same shutdown as a normal stop (removes `host.sock` and `host.lock`, removes the runtime dir only if empty) and exits 0. A host started by launchd or by hand (no `--token-fd`) is unchanged. `--no-parent-watch` disables the watch for debugging.
- Explicit-token connect: `Client::connect_with_token(runtime_dir, name, token)` in the Rust client, and `monio --runtime-dir DIR --token-env NAME <command>` in the CLI (the hex token is read from environment variable `NAME`, never from argv). `mcp` still connects with the token file only.
- Status: SIMULATED tests pass (`host/tests/orphan.rs`: SIGKILLed `sh` intermediate takes its `monio-host` child down within 3 s and the socket is removed; control with `--no-parent-watch` keeps the host alive; `host/tests/token_client.rs`: connect with the explicit token and `host.describe`, wrong token refused, CLI `--token-env` lists targets and refuses a wrong token).
- Not done: the Swift `MonioHostClient` still reads only the token file; SIGTERM still has no handler (default termination, no cleanup), so the parent-death path is the only graceful exit this slice adds.

## Refusal and trimming tests (Studio S04, 2026-12-18)

- Layered narrowing (`host/tests/s04_layers.rs`): one row per registry group. `host.describe`, `session.open` (granted or denied with a reason), the RPC method (typed refusal) and the MCP tool list must agree, and each layer only narrows. A group added to `capabilities.toml` without a row fails the test.
- Forged grants and isolation (`s04_forged_grants.rs`): a `--grant` for a group the build lacks never enables it; a client cannot ask for more than the host granted; a second session cannot use another session's targets, subscriptions or element tokens.
- Hostile input (`s04_malformed_frames.rs`): unknown methods, wrong types, missing fields, oversize or zero length prefixes, deep nesting and binary garbage. A non-request frame has no id to answer, so its connection is closed with no reply; the host stays up.
- No prompt without a grant (`s04_no_prompt_without_grant.rs`): with `--helper` and no `--grant`, every data-returning call is refused before the helper receives a command. The helper process itself is spawned at host start, before any grant; it gets no command until a granted call.
- MCP narrowing (`s04_mcp_narrowing.rs`): an unknown `--tools` name fails at launch, an unselected tool cannot run, and a selected tool without its grant is a tool error, not data.
- Trimming evidence: `scripts/s04-trim-check.sh` calls `scripts/group-markers-check.sh` for the desktop groups and adds the audio check (`data.readAudio` absent from the `--no-default-features` host, present in the default host).
- Run: `cargo build --workspace --bins` first (the `monio` CLI is a separate binary that the MCP tests start), then `cargo test -p monio-native-host --test s04_layers --test s04_forged_grants --test s04_malformed_frames --test s04_no_prompt_without_grant --test s04_mcp_narrowing`.

## Screen recording group `record` (slice R2, 2026-12-18) — SIMULATED provider only

Cargo feature `record` (host, off by default; `cargo build -p monio-native-host --features record`). Design:
Drive `monio/2026-12-18-xross-kunkun-explore/05-record-trajectory-design.md`. The only provider wired so far is
core's `SyntheticRecorder` (placeholder bytes, valid manifest); the REAL helper recorder is slice R4.

- Host owner setup: `DesktopBackends.record = Some(RecordConfig { dir, limits, indicator, provider, .. })`, or CLI
  `--record-provider synthetic --recordings-dir ABS_DIR [--record-max-seconds N] [--record-max-bytes N]
  [--record-min-free-bytes N] [--record-indicator stderr|none]` (`stderr` is refused in release builds). No setting
  starts a recording: only the `record.start` RPC does (one call site, test `record_one_call_site.rs`).
- `host.describe` reports the group `available` only with a provider, a private (0700, own uid, not a symlink)
  recordings directory that this host locks (`owner.lock`), and an indicator. Otherwise `backendUnavailable` with a
  `detail`; `session.open` denies `screen.record` with `backendUnavailable`, `storageUnavailable` or
  `indicatorMissing`.
- Methods: `record.start {target, video?, systemAudio?, mic?, maxDurationS?, maxBytes?, minFreeBytes?}`,
  `record.pause|resume|stop|state|release|discard {recordingId}`, `record.list`. Needs `screen.record` (+
  `audio.system`/`audio.mic` for audio) and a target approved with `targets.pick`. One recording per host
  (`busy/alreadyRecording`); limits only lower (`badRequest/limitAboveCeiling`, zero refused); wrong state is
  `conflict/wrongState`; another session's recording is `notFound`.
- Lifecycle: `session.stop`, lease expiry, disconnect and host shutdown finalize the owner's recording; a
  panicking indicator stops it (`internal/indicatorFailed`); a recording whose wall time passes 2 x its max duration
  ends `done/limitReached`. `record.release` returns `{dir, manifest}` of `<id>.rec` to the owner and forgets it.
  `record.discard` DELETES the owner's finished recording (Trash, owner decision D3, is not implemented).
- After a crash, leftover `<id>.partial` directories are listed by `record.list` as `recoverable`; they are never
  deleted or renamed. Adopting one (`adoptPartial`) answers `unsupported/notSupported` until an owner hook exists.
- Tests: `cargo test -p monio-native-host --features record` after
  `cargo build -p monio-native-client --features record --bin monio` (the MCP test needs the record tools in the
  CLI). The MCP record tools still answer `notCompiledIn` until slice R6 wires them.

## Agent trajectory group `trajectory` (slice R7, 2026-12-18) — pure Rust, SIMULATED tests

Cargo feature `trajectory` (core + host, off by default; `cargo build -p monio-native-host --features trajectory`).
An audit folder of what ONE session did through this host. Default OFF: nothing is captured until an authorized
session calls `trajectory.start`; while no trajectory is active the hooks are one atomic load and write nothing.

- Host owner setup: `DesktopBackends.trajectory = Some(TrajectoryConfig { dir, limits, retain, export_policy })`, or
  CLI `--trajectory-dir ABS_DIR [--trajectory-max-turns N] [--trajectory-max-bytes N] [--trajectory-retain
  none|session] [--trajectory-export allow|deny]` (export defaults to deny). The directory must be private (0700,
  own uid, not a symlink); a missing one is created 0700, an existing non-private one is refused and never re-moded;
  the host locks it (`owner.lock`). No setting starts a trajectory (one call site, `trajectory_one_call_site.rs`).
- Methods: `trajectory.start {options?: {screenshots: none|after, typedText: lengthOnly, tree: reference|inline},
  maxTurns?, maxBytes?}`, `trajectory.stop|export|discard {trajId}`, `trajectory.state {trajId?}` (also lists
  `recoverable` leftovers). Needs `trajectory.record`; export also needs `artifact.export` AND the host owner's
  `export_policy` returning allow (none or a panic = `notAuthorized/exportDenied`). One active trajectory per host
  (`busy/alreadyActive`); another session's id is `notFound`; `typedText` `sha256|plain` is
  `notAuthorized/typedTextNotAllowed`; `screenshots: beforeAfter` is `unsupported/notSupported`.
- Folder `<dir>/<id>.partial/`: `trajectory.json` (schema `monio.trajectory` v1: turns, bytes, options, redaction
  policy, `complete`, `reason`, `droppedTurns`, `refusedAtLimit`, `screenshotsDroppedFrom`; unknown fields ignored,
  a higher version refused) and one `turn-NNNN/` per call of `input.act`, `ui.snapshot`, `ui.element`,
  `window.list`, `targets.pick`, `capture.latest` (refused calls too, code + reason only): `action.json`, optional
  `tree.json` (inline option), optional `after.png|jpg|synthetic` = latest frame of the APPROVED window the turn acted
  on, taken only from a capture subscription made after `trajectory.start` and only with `screen.read`.
- Redaction happens before bytes are queued: typed text and set values as LENGTH only; secure fields show only the
  refusal (no text, no length); single printable key presses are `keyRedacted`; no values in trees; no window
  titles; no `capture.latest` payloads; parameters and results are copied by allow-list.
- Limits (default 500 turns, 200 MB): screenshots stop from the turn where the folder reaches 80 % of `maxBytes`; a
  turn that does not fit drops its screenshot, then its tree, then becomes a stub; once the folder is full (turns
  reached, or under 1 KiB left) the owner's further turn calls are REFUSED before dispatch with `busy/limitReached`,
  so no action happens unrecorded. Stop or export to continue.
- Retention: an unexported trajectory is DELETED at session end (stop, close, lease expiry, disconnect) and at a clean
  host exit; with `--trajectory-retain none` already at `trajectory.stop`. `trajectory.export` finalizes the manifest
  and renames the folder to `<id>.traj` in one `rename(2)`, hands the path to the owner and forgets it. After
  `kill -9`, the next host lists the `<id>.partial` as recoverable and never deletes, renames or exports it
  (`adoptPartial` answers `unsupported/notSupported`).
- Tests: `cargo build -p monio-native-client --features trajectory --bin monio` then
  `cargo test -p monio-native-host --features trajectory` (the MCP test needs the trajectory tools in the CLI). The
  MCP trajectory tools are listed only when named but still answer `notCompiledIn` until slice R8 wires them.
## Real record helper (slice R4, 2026-12-18) — REAL process, SYNTHETIC sources

`monio-host --record-helper ABS_PATH --recordings-dir ABS_DIR ...` (feature `record`; refused with exit 2 when the group is not
compiled in, exclusive with `--record-provider`) wires `HelperRecorder` (`host/src/record_helper.rs`) instead of the SIMULATED
provider. It spawns the Swift `monio-record-helper` (`swift/Sources/MonioRecordHelper`) lazily at `record.start`, one process per
recording; `host.describe` reports provider `helper-synthetic`, `simulated: true` because the helper's frames and tone are generated,
not captured (ScreenCaptureKit is slice R5).

- Bounded waits (the host calls the provider under its table lock): start and every command reply 5 s, finalize 15 s
  (`HelperTimeouts`, defaults). On timeout the helper is killed, the recording ends `failed` (`finalizeFailed` / start refused with
  `sourceFailed`), the `.partial` stays, never a `.rec`. A helper that dies mid-recording makes the recording `failed`/`crash`.
- Host death (even `kill -9`): the helper sees stdin close, finalizes its files and exits by itself (test
  `kill9_of_the_host_makes_the_helper_finalize_and_exit_by_itself`; negative control: with the stdin-close finalize removed that test
  fails). Recording ids are random (128 bit) and come from the provider.
- Tests: `cd swift && swift build --product monio-record-helper && swift test --filter MonioRecordHelperTests`; then
  `MONIO_RECORD_HELPER=/abs/monio-record-helper cargo test -p monio-native-host --features record --test record_helper_e2e`
  (also found at `swift/.build/debug` or `$MONIO_BUILD_DIR/monio-swift/debug`; a missing helper fails the test). Media is checked
  with `ffprobe` when installed, else an `ftyp` check.
- Trimming: `scripts/group-markers-check.sh` now also asserts that only `monio-record-helper` carries `MonioRecorder`,
  `MonioRecordHelper` and `AVAssetWriter`, and that the cut host lacks `HelperRecorder`.
- Known R3 writer flake (fragmented mp4 sometimes fails once a recording passes 1 s): see
  `swift/Sources/MonioRecordHelper/README.md`.

## Input hook and inject (G14, 2026-12-18): groups `input-hook` / `input-inject` — SIMULATED tests, REAL provider code-only

monio's original global hook (`listen`/`grab`) and `simulate`, exposed through the host as two separate groups.
Cargo features `input-hook` and `input-inject` are **off by default** and in no profile; the monio library is an
optional dependency linked only with one of them (`scripts/group-markers-check.sh` checks the cut and default hosts
contain no hook markers; `cargo tree` for cua/studio shows no `monio` crate). **Not exposed over MCP, in any build**:
the groups own no MCP tool, and `monio mcp --tools <anything with hook/inject/grab>` is a launch error. Embedder-only RPC.

| Item | Rule |
|---|---|
| Capabilities | `input.hook.listen`, `input.hook.listen.keys` (printable key content), `input.hook.grab` (blocking); `input.inject`, `input.inject.keys`. None is implied by `input.control` or `screen.*`. |
| Policy | Mandatory `--input-hook-policy ABS_FILE` (owner-owned, not group/world-writable, regular file, <= 64 KiB). Without it both groups are `backendUnavailable` + `policyMissing`; an invalid file is a launch error (exit 2). |
| Policy JSON | `{"classes":["pointer-move","button","wheel","key"], "keys":"none"\|"modifiers"\|"all" (default none), "rate":N (<=1000/s), "maxDurationSeconds":N (<=3600), "indicator":true (required), "escapeChord":"ctrl+opt+cmd+esc", "allowGrab":false, "heartbeatSeconds":10, "bufferEvents":1024, "inject":{"ratePerSecond":N (<=500), "maxPerSession":N}}` |
| Redaction | Printable key content leaves the host only with `keys:"all"` AND `input.hook.listen.keys`; otherwise key events carry class, kind, modifier state and `key:"redacted"` (`keys:"modifiers"` names only modifiers, Escape, F-keys, arrows, Home/End/PageUp/PageDown). `typed` events are dropped unless `all`. |
| Secure input | While macOS secure event input is on, every key event is suppressed (counted, `secureInputActive`), never blocked. |
| Escape chord | >= 2 modifiers + Esc/F-key. Always ends the hook (listen or grab); its key events are never delivered or blocked; grab needs it (`escapeChordMissing`); injection is refused while it is held (`escapeChordHeld`). |
| Ends | `inputhook.stop`, escape chord, session stop/close, lease expiry, client disconnect, SIGTERM/host exit, `limitReached` (duration), `heartbeatLost` (no `inputhook.poll`/`state` within `heartbeatSeconds`), `indicatorFailed`. kill -9: the OS removes the dead process's tap (REAL: NOT VERIFIED). |
| Delivery | Bounded in-memory ring, owner session only, `inputhook.poll {max, timeoutMs}`. Nothing on disk; record/trajectory never see these events. Provenance `synthetic` only for this host's own injections (monio `ThisMonioSession`), else `unknown`; never `physical` from the REAL provider. |
| Inject | `inputinject.send {target, events}`: `target` must be approved via `targets.pick` (scope), pointer points window-relative and inside the window; keys need `input.inject.keys`, refused under secure input; per-second and per-session caps (`rateLimited`, `sessionCapReached`). |
| Permissions | Read-only preflight (`CGPreflightListenEventAccess`, `AXIsProcessTrusted`, `CGPreflightPostEventAccess`); never requested: `consentNeeded`. Windows/Linux: `backendUnavailable` + `platformNotImplemented`. |

Tests (SIMULATED): `host/tests/inputhook_*.rs` (`cargo test -p monio-native-host --features input-hook,input-inject`),
`inputhook_not_compiled.rs` in the default build, core `inputhook::tests`.

Owner-run REAL commands (macOS; NOT RUN by any agent; need Input Monitoring for `monio-host`, plus Accessibility for
grab/inject, granted by the owner in System Settings — monio never prompts):
```bash
cd native && cargo build -p monio-native-host --features input-hook,input-inject --bins
cargo build -p monio-native-client --features input-hook,input-inject --example input_hook_demo
printf '%s' '{"classes":["pointer-move","button","wheel","key"],"keys":"none","rate":200,"maxDurationSeconds":30,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc"}' > /Volumes/Portable2TB/tmp/ih-policy.json && chmod 600 /Volumes/Portable2TB/tmp/ih-policy.json
# The capture side needs a helper (or use --synthetic for capture AND hook: then the hook is SIMULATED, not real).
$CARGO_TARGET_DIR/debug/monio-host --runtime-dir /Volumes/Portable2TB/tmp/ih-rt --helper <monio-capture-helper> \
  --input-hook-policy /Volumes/Portable2TB/tmp/ih-policy.json --input-hook-indicator stderr --grant input.hook.listen &
$CARGO_TARGET_DIR/debug/examples/input_hook_demo --real --runtime-dir /Volumes/Portable2TB/tmp/ih-rt
# Expect: pointer/button/wheel events with provenance "unknown", key events with key "redacted"; ctrl+opt+cmd+esc ends it.
```
SIMULATED demo: `cargo run -p monio-native-client --features input-hook,input-inject --example input_hook_demo -- --synthetic`.
Release builds refuse `--input-hook-indicator stderr` (no real indicator UI exists yet), so a release host reports
`indicatorMissing` until an embedder installs a `HookIndicator`.
