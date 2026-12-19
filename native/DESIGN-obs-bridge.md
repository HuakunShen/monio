# Media + OBS bridge: design adjustments (2026-12-17)

Source: Drive design pack 14-18 (ChatGPT) reviewed against the code by Fable 5.2 and an Xross read by a Haiku explorer.
Where this differs from the pack, the reason is recorded here. Phase 1 is macOS only.

| # | Decision | Reason |
|---|---|---|
| D1 | OBS output = a loopback-only HTTP+WebSocket server inside the Sample (`MonioOBSBridge`), page + JPEG video + PCM audio. NOT str0m/WebRTC. | ADR 0266 rejected WS+WebCodecs for LAN origins (no VideoDecoder on plain HTTP, no audio). Neither applies to 127.0.0.1 (secure context; PCM via AudioWorklet). This is the Sample's own adapter, not a replacement for the Xross browser door, which stays the LAN/remote path. |
| D2 | JPEG first, H.264 (VideoToolbox + WebCodecs) later behind the same wire header. | Fastest to a working demo; OBS 33.0.2 CEF does support WebCodecs on 127.0.0.1 (ADR 0266 measured 60 fps). |
| D3 | Token in the URL fragment, sent by the page as WebSocket subprotocol `monio.<token>`; per publication, valid only while published; reconnects allowed. | OBS stores the URL and reloads the page, so single-use breaks; a query token lands in logs. A fragment is never sent in HTTP. |
| D4 | Phase-1 sharing is in-process: one `MediaHub` (`MonioMediaCore`) fans one capture out to preview, meters and OBS bridge. The Rust host hub is not extended yet. | The host hub deep-copies per subscriber into a depth-1 latest-wins queue, wrong for PCM/H.264; helper emits PNG only. A CUA agent on `monio-host` plus the Sample on the same window means two captures until IO03/IO04. Stated plainly, not hidden. |
| D5 | One clock: host monotonic ns (`MediaClock`). Page plays video and audio with one shared fixed delay mapped from capture timestamps. | Simple and measurable; the flash+beep fixture reports the real offset. |
| D6 | Media modules are separate SwiftPM targets: `MonioMediaCore` (types, hub, synthetic sources), `MonioOBSBridge` (only target that opens a listener), later `MonioMic`, `MonioCamera`, `MonioSystemAudio`. `MonioCapture` and `MonioConsent` gain no dependency on them. | So the CUA profile can be built without them (SLIM check later). |
| D7 | System audio: protocol with two backends: ScreenCaptureKit audio first (rides Screen Recording), Core Audio process tap (14.4+, own TCC) later for audio-only. Package stays .macOS(.v13); Sample sets min 14. | Per review. Not started. |
| D8 | obs-websocket automation (A+) only with the user enabling the server and typing the password; allowlisted requests, never StartRecord/StartStream or touching other inputs. Agents never edit OBS config. | Per review and the session's own safety rules (a config edit to enable the server was refused). |
| D9 | Reuse from Xross by porting with origin noted: HostClock, LevelMeter, MicrophoneCatalog, MicrophoneSource, SystemAudioTap read-only path, VT/AnnexB. Write fresh: hub, camera data output (Xross has none, only MOV file output), server, page. | Xross reading: `WebcamRecorder` uses AVCaptureMovieFileOutput. Licence provenance of `ScreenCaptureSource` (mentions AGPL/GPL references) must be cleared before lifting. |

Security of the loopback server (implemented in `Bridge.swift`, tested by `native/scripts/obs-bridge-check.mjs`): 127.0.0.1 only; exact Host
check (DNS rebinding); same-origin Origin check; constant-time token match with growing delay on failures; max 4 viewers; CSP, no-store,
nosniff, X-Frame-Options, no-referrer; read-only (client frames other than ping/close ignored); revoke on unpublish closes sockets.
Deferred: map the peer port to a pid and check OBS's signature (DEF-obs-peer-1).

Known gaps: no real devices yet (synthetic sources only), no CSP nonce hardening, `unsafe-inline` script in the page, audio sync not yet measured
against a recording, listener-lifetime assertion (lsof) not yet automated.

## DEMO0 result (2026-12-17, macOS 27.2, OBS 33.0.2) — SIMULATED sources, real OBS
`monio-obs-demo` (synthetic bars + 1 kHz click) → OBS Browser Source (URL with token in fragment, 1280x720, "Control audio via OBS") → OBS Start/Stop Recording, driven by computer use.
PASS: recording 30.28 s, h264 1920x1080 + AAC; mixer showed Browser strip levels; ffmpeg volumedetect mean -16.8 dB / max -2.8 dB (audio present);
blackdetect hits 0. Not measured yet: flash-to-beep A/V offset, frame drops, listener-lifetime (lsof) after unpublish.
No real camera/mic/system audio tested (BLOCKED on TCC grants + not yet built).

## Real sources, Sample App, SLIM (2026-12-17)
Added targets: `MonioMic` (AVAudioEngine, device UID select, no silent fallback), `MonioCamera` (AVCaptureVideoDataOutput, new code),
`MonioScreenTrack` (adapter over MonioWindowStream; MonioCapture gains no media dependency), `MonioSystemAudio` (SCK audio, excludes own process),
`MonioSampleApp` (SwiftUI: pick video/audio, live preview, meter, permission status with Ask, Publish to OBS + Copy URL).
Build: `native/scripts/build-sample-app.sh` (usage strings for camera/mic/screen; ad-hoc signed unless SIGN_ID).
SLIM: `native/scripts/slim-check.sh` PASS (debug build): capture-helper, demo-app, approver contain 0 media/listener markers; the Sample contains 2804 (control).
Status: compiled and launched (Sample window shows pickers and permission state). NOT yet verified with real devices: camera, mic, system audio, window capture
are BLOCKED on TCC grants for one.monio.sample (user must grant); obs-websocket auto-add not built (D8: user enables server and types password into the app).

## Measurements on the DEMO0 recording (SIMULATED sources, real OBS 33.0.2)
- A/V offset: flash (video, bottom strip) vs 1 kHz click (audio), 31 flashes / 35 clicks: audio onset is a median 117 ms after the flash
  (cluster 108–122 ms; two outliers are mis-pairings). The synthetic generators start independently, so part of this is generator phase,
  not transport; expose a single offset knob and re-measure with a loopback device before trusting the number. Frame rate 60 fps container; no black frames.
- Listener lifetime: process exit closes the socket (lsof: 1 during, 0 after). The Sample now stops the server when the last publication ends
  (`BridgeServer.isListening`); in-app automation of this check is still TODO.

## Real window + system audio through the bridge (2026-12-17, REAL capture, no camera/mic)
`monio-obs-demo --window OBS --system-audio` (Screen Recording is inherited from the host terminal app, so it needs no Sample grant):
PASS via `DEMO_ARGS="--window OBS --system-audio" node native/scripts/obs-bridge-check.mjs`: JPEG frames of the real OBS window and SCK system audio with a played system sound
(peak ~0.36) arrive over the bridge; the same URL in the OBS Browser Source showed the captured OBS window live (infinite-mirror picture). Bandwidth for a large window is high (~44 Mbit/s JPEG);
H.264 is the planned fix. Camera and microphone remain BLOCKED on TCC for the Sample.

## obs-websocket client (A+) (2026-12-17)
`MonioOBSControl`: v5 auth, loopback only, allowlist (GetVersion, GetSceneList, GetInputList, CreateInput, SetInputSettings/RemoveInput only for inputs it created),
refuses to reuse an existing input name, no Start/Stop Record/Stream or scene switching. Unit tests PASS (auth vector from the protocol doc, non-loopback and allowlist refusals).
`monio-obs-demo --obs-add <scene>` uses it (password via env). NOT verified against a live OBS: BLOCKED until the user enables Tools > WebSocket Server Settings and provides the password.

## Host media sharing: plan and a correction (IO03/IO04; not implemented)
Correction to the review: `FrameMeta` already carries `captureMonotonicNs`, `seq`, `droppedBefore`, `ageMs`, so video frames from the host are already timestamped.
What is missing for media is (a) raw/encoded payloads (helper emits PNG), (b) an audio message type with rate/channels/pts, (c) a non-dropping, bounded queue for audio
(the hub's depth-1 latest-wins queue is right for pictures, wrong for PCM), (d) a Swift client of the host protocol so the Sample can consume instead of opening its own SCStream.
Order: (1) helper `--format jpeg|bgra` behind the existing `--full` data channel path; (2) `audio.chunk` over the data channel with a bounded FIFO and discontinuity flag;
(3) `MonioHostSource: MediaSource` in a new `MonioHostClient` Swift target (HMAC handshake as in `bindings/ts`); (4) Sample switches window tracks to the host when one is running.
Until then, a CUA agent on monio-host plus the Sample on the same window means two SCStreams. Owner decision needed on one point only: whether the Sample may become a client of
`monio-host` (adds a host dependency to the Sample) or stays standalone; default chosen: standalone, host source optional.

## Host step 1 done: JPEG frames (2026-12-17)
`monio-capture-helper --jpeg` and `monio-host --helper-jpeg` serve `image/jpeg` (q 0.7) instead of PNG; the host reports `format=image/jpeg` in `FrameMeta`.
Verified with the real helper: `monio read 0` returned a valid 960x540 JPEG (10 KB, ageMs 100). Steps 2-4 (audio chunks, MonioHostSource, Sample using the host) remain.

## Host step 3 done: Swift client + HostWindowSource (2026-12-17)
`MonioHostClient` (Foundation + CryptoKit, unix socket with `FD_CLOEXEC`, 4-byte BE framing, private-endpoint check, challenge/hello HMAC handshake with constant-time hostProof compare and `connKey` derivation, targets/pick/subscribe/data.attach with `{kind, subscription|snapshotId, ticket, proof}`/data.read) and `MonioHostSource.HostWindowSource: MediaSource` (needs `monio-host --helper-jpeg`; PNG converted via ImageIO; denial maps to `MediaError.permissionDenied`; it only asks the host to `targets.pick`, never approves). XCTest against the real `monio-host --synthetic`: 3 increasing-seq non-empty frames, wrong token refused, non-image synthetic payloads dropped (SIMULATED). Against the real capture helper (`--helper-jpeg`, REAL): 19 JPEG frames in 3 s, 960x540, ~10 KB, valid JPEG magic. Not done: audio, and the Sample still opens its own SCStream (step 4).

## Host step 4: Sample/bridge consume the host's capture (2026-12-17)
`monio-obs-demo --host-dir <runtime-dir>` and the Sample (env `MONIO_HOST_DIR`) register the host's targets as tracks (`HostWindowSource`). Verified REAL: with
`monio-host --helper ... --helper-jpeg` running, `DEMO_ARGS="--host-dir RT" node native/scripts/obs-bridge-check.mjs` PASS (16 real JPEG frames of a real window through
host -> Swift client -> MediaHub -> bridge -> WebSocket; audio in that run was the synthetic tone). So the same SCStream now serves the host's clients and the OBS bridge.
Still open: audio chunks through the host (step 2), Sample UI picker for host targets without the env var.

## Host step 2: system audio through the host (2026-12-17)
New capability `audio.system` (separate from `audio.playback`; default denied, granted by `--grant`/approval exactly like `screen.read`). Helper commands `audio_start`/`audio_stop`
(ScreenCaptureKit, `excludesCurrentProcessAudio`, 20 ms chunks of float32 interleaved 48 kHz stereo); the helper refuses without Screen Recording via MonioConsent and never prompts
(the host reports `consentNeeded`). Host: ONE helper capture shared by all subscribers (started on the first, stopped on the last), a bounded FIFO per subscriber (500 ms cap,
drop-oldest, `droppedBefore` counts discarded chunks since the previous read), NOT the depth-1 picture queue. RPC: `audio.subscribe`, `audio.unsubscribe`, `audio.dataChannel`
(ticket) and, on the data channel, `data.readAudio` (meta: seq, ptsNs string u64, sampleRate, channels, frames, droppedBefore, ageMs, format `audio/f32le-interleaved`).
`ptsNs` is on the host monotonic clock: the helper's presentation time is re-based with a fixed offset taken at the first chunk of each start (so jitter is one arrival delay, order is exact).
Swift: `MonioHostClient.openSessionGranted/audioSubscribe/openAudioChannel`, `HostAudioSource: MediaSource`. TS and Rust clients unchanged.
Verified: cargo test (host+core) all pass, incl. denial without grant, in-order chunks, shared single capture, slow reader sees `droppedBefore>0` with a bounded backlog (SIMULATED tone);
XCTest `MonioHostClientTests` against `monio-host --synthetic` (SIMULATED). REAL: `monio-host --helper ... --helper-jpeg --approve all --grant screen.read,audio.system`
launched from the agent shell, `afplay Submarine.aiff` x4 while `HostAudioSource` read 6 s: 302 chunks (about 50/s), max peak 0.359. Started under an `hc` terminal the helper had no
Screen Recording and the host correctly refused (`consentNeeded`): permission follows the launching process. Not done: the Sample/obs-demo do not yet use `HostAudioSource` (still own SCStream for audio).

## Host-shared audio + video through the bridge (2026-12-17, REAL)
`monio-host --helper ... --helper-jpeg --grant screen.read,audio.system` running; `DEMO_ARGS="--host-dir RT --host-audio" node native/scripts/obs-bridge-check.mjs`
PASS: real window JPEG frames and real system audio (Submarine sound, peak 0.36) both came from the one host capture through the Swift client into the bridge.
Gaps: Sample UI host-target picker (env var only), audio pts base starts at 0 in audio-only runs, no fake-helper Rust test for the audio ack path.

## Sample App click-through (2026-12-17, driven with cua-driver, SIMULATED sources)
Launched `MonioSample.app`; video picker listed MacBook Pro Camera, OBS Virtual Camera, Test pattern; audio picker listed MacBook Pro Microphone, System audio, 440 Hz test tone.
Picked Test pattern + test tone: live preview rendered and the level meter moved. Publish to OBS showed the URL and the "Add to OBS" row (scene + password);
lsof showed exactly 1 listener on the published port while publishing and 0 after Stop publishing (listener-lifetime check automated by hand, PASS).
Not exercised: Ask for Camera/Microphone (a system prompt the owner must answer), Add to OBS against a live OBS (server not enabled).

## DEMO1 core result: REAL camera + REAL microphone, Sample App -> OBS (2026-12-17)
After the owner granted Camera and Microphone to `one.monio.sample`: in the Sample (driven with cua-driver) picked MacBook Pro Camera + MacBook Pro Microphone, Publish;
a loopback viewer received 180 JPEG frames in 6 s (30 fps, max 280 KB/frame) and mic audio (peak 0.047 with a played sound); the URL in the OBS Browser Source
showed the live camera; a 30.15 s OBS recording has h264 1920x1080 + AAC, no black frames, mic max -5.4 dB / mean -42.4 dB (room mostly quiet; played test sounds captured).
Recording kept outside the repo (it shows the owner's face). Not yet: A/V offset for real devices, Add to OBS against a live OBS (server not enabled).

## Sample consumes the shared host through its own UI (2026-12-17, cua-driver, REAL capture)
Sample started with `MONIO_HOST_DIR` pointing at a `monio-host --helper-jpeg` (Screen Recording is held by the host, NOT by the Sample: "Screen / system audio: not granted" in the Sample).
Video picker listed "Host: <app>" windows; picked "Host: OBS Studio" (live preview showed OBS), audio "Host system audio", Publish; a loopback viewer got 35 video frames + 300 audio chunks, peak 0.359 with a played sound. PASS.
Bug found and fixed here: the Sample listed targets in a short-lived session and gave each source that session's target ref, which the source's own session rejects (`staleTarget at targets.resolve`).
Target refs are per-session by design; `HostWindowSource` now takes `match: (app, title)` and resolves it inside its own session.
Gotcha: rebuilding the ad-hoc-signed Sample changes its cdhash and macOS forgets the Camera/Microphone grants ("not asked" again). Do not rebuild before a real-device test; a stable signing identity fixes this (owner item).

## Real camera + mic: stream timing (2026-12-17, after the owner re-granted)
Sample (no host) with MacBook Pro Camera + MacBook Pro Microphone, 8 s viewer: 240 video frames, 80 audio chunks.
Both streams carry the shared host-monotonic clock; arrival lag relative to capture pts: video 22.8 ms, audio 16.2 ms (6.6 ms apart), so the page's 120 ms play-out delay absorbs it.
NOT measured: physical device latency (camera glass-to-pts, mic buffer) needs an external stimulus (flash + click) and is not claimed.
Rebuilding did not drop the grants this time (they were re-granted by the owner before the run).

## CUA-only cut, full-product view (2026-12-17)
Swift: `slim-check.sh` builds the three CUA products (capture helper, demo app, approver) and scans nm+strings: 0 markers of MonioMediaCore/Mic/Camera/SystemAudio/OBSBridge/ScreenTrack, AVCaptureDevice*, AVAudioEngine, NWListener, camera/mic usage strings; the Sample is the positive control (2834 markers). Re-run: PASS x3.
Rust: `monio-native-core::audio` (hub, FIFO, tickets) and the `audio.*` RPC methods are always compiled into `monio-host`, but contain no OS code and no capture: `audio.system` is only advertised when the helper reports it, and the only audio capture code lives in the Swift helper (`AudioCapture.swift`), a separate product. A Cargo feature to drop the ~protocol-only audio module is possible but not done; no camera, microphone, recorder or OBS code exists on the Rust side at all.

## Rust `audio` Cargo feature (2026-12-17)
`monio-native-core` and `monio-native-host` get a default-on `audio` feature. `cargo build -p monio-native-host --no-default-features` has 0 audio symbols (nm); only the protocol capability-name list in `permissions.rs` still mentions "audio.*" strings. Default tests: 63 pass; no-default tests: 59 pass; clippy clean for both.
Caveat: `monio-native-client` depends on core with default features, so a consumer using that crate must set `default-features = false` on core itself.

## Live "Add to OBS" against a real OBS 33.0.3 (2026-12-17, GUI-driven)
Enabled Tools -> WebSocket Server Settings in OBS with its own generated password (read from "Show Connect Info"), Apply.
`monio-obs-demo --obs-add "Monio Test"` (same OBSClient the Sample uses): connected (obs-websocket auth OK, "OBS 33.0.3"), created Browser Source "Monio" in scene "Monio Test"; OBS showed the live source (screenshot), nothing recorded or streamed by us. PASS.
The Sample's own "Add to OBS" button returned `authFailed` when the password was injected with cua-driver (AX set_value / synthetic keystrokes into the SwiftUI SecureField): unresolved, likely the automation not updating the field's binding; the client path itself is proven by the CLI. A human typing into the field is the remaining check.
Afterwards OBS's WebSocket server was switched OFF again. The "Monio" source remains in scene "Monio Test" (created by us).

## Sample "Add to OBS" button, end to end (2026-12-17) PASS
The earlier `authFailed` came from the automation not reaching the SwiftUI SecureField. The Sample now also pre-fills the password field from `MONIO_OBS_PASSWORD` (for headless runs; never stored).
Run: OBS WebSocket enabled via GUI -> Sample launched with the env -> Test pattern -> Publish -> Add to OBS: first press returned `refused("an input named Monio already exists")` (designed refusal of an existing name, proves auth); after deleting the old source in OBS, second press: "Added Browser Source “Monio” to Scene", Sample showed `viewers: 1` (OBS's browser source connected to the bridge).
OBS WebSocket server switched OFF again afterwards (4455 no listener); the Sample was closed.
Also: workspace dep `monio-native-core` is now `default-features = false`, so `monio-native-client` no longer re-enables core audio; `audio` comes only through the host feature.

## Host picker no longer env-only (2026-12-17)
The Sample has a "monio-host runtime dir (optional)" field + "Use host" button (the env `MONIO_HOST_DIR` still pre-fills it); filling it re-lists sources with the host's windows and "Host system audio". Built and slim-checked (source level); the packaged `.app` was NOT rebuilt to avoid resetting the ad-hoc camera/mic grants, so this UI is not click-tested yet.

## Host picker click-test result (2026-12-17)
Launched with `MONIO_HOST_DIR` pre-filling the new field (host runtime dir on the internal volume): the video picker listed 17 "Host: <app>" windows: PASS.
Not confirmed: typing the path into the field with cua-driver (AX set_value does not update the SwiftUI binding, and synthetic keystrokes did not reach the field), so the typed path "Use host" still needs one human check. A connect failure now shows as `host: <error>` in the Sample.
Found on the way: with the runtime dir on the external volume `/Volumes/Portable2TB`, macOS shows "MonioSample would like to access files on a removable volume" and the Sample's AX tree stays unresolved until the owner answers; use a runtime dir on the internal volume for hosts the Sample connects to, or answer the prompt once.

## Stable signing: grants survive a rebuild (2026-12-17)
Sample signed with the Apple Development identity (designated requirement = identifier + certificate CN, not the cdhash). Owner granted Camera + Microphone once; after rebuilding and relaunching the Sample, it still shows "Camera: granted" / "Microphone: granted" without asking again. PASS.

## Sync probe moved onto the shared clock (2026-12-17)
The earlier 117 ms flash-to-click offset was partly generator phase: the video flash counted frames from its own start and the audio click counted samples from its own start. Both now key off `MediaClock` (`SyncProbe`: first 100 ms of every wall-clock second), so a perfect pipeline shows about 0 offset and any remaining offset is transport + the page's shared play-out delay. Swift tests pass (incl. new `testSyncProbeUsesTheSharedClockForVideoAndAudio`; the audio-level test listens 1.1 s because the click now follows the wall clock).
NOT yet re-measured: the OBS recording with the new probe (the 117 ms figure is stale and should not be quoted as pipeline latency).

### Stream-level re-measurement (2026-12-17, SIMULATED sources, no OBS)
`node native/scripts/stream-sync-check.mjs` reads the bridge websocket for 10 s and pairs each flash's first video frame pts with the first audio chunk pts whose peak > 0.3: 10 flashes, 10 clicks, 10 pairs, audio-minus-video offset min -13.3 / median -13.2 / max -12.9 ms (stable; one 30 fps frame is 33 ms, so source alignment is within one frame). This replaces the stale 117 ms as the SOURCE-side figure. The end-to-end figure through OBS (page play-out delay + OBS capture) is still not re-measured.

### End-to-end OBS re-measurement attempt (2026-12-17): NOT completed
Tried to repoint the existing OBS Browser Source "Monio" at a fresh demo URL and record. Findings for the next attempt:
- Setting the URL field with cua-driver `set_value` shows the new value in the AX readback but Qt/OBS does not commit it: after OK the source still pointed at the old URL and the 28.8 s recording showed "Monio: reconnecting" (no flashes, no clicks). A recording made this way proves nothing.
- OBS's Properties dialog is not the key window, so background and foreground keystrokes are refused or land on the main OBS window. Use the Sample's "Add to OBS" on a fresh source name (needs obs-websocket on) or remove the old source first, rather than editing the URL by hand.
- Click coordinates for cua-driver are pixels of the LAST screenshot taken (its size depends on `max_dimension`), not window points.
The earlier recording was deleted. The source-side result (median -13 ms) above stands; end-to-end through OBS is still unmeasured.

### End-to-end through real OBS (2026-12-17, OBS 33.0.3, SIMULATED sources, GUI-driven): PASS
Method that worked: OBS WebSocket enabled via Tools menu (own password), old "Monio" source removed in the OBS GUI, `monio-obs-demo --obs-add Scene` created the Browser Source with the live URL (the page connected: moving bar + frame counter, no "reconnecting"), Start/Stop Recording via the OBS buttons (25.6 s, h264 + AAC). Afterwards the WebSocket server was switched off again (port 4455 closed) and the demo stopped.
Result with `native/scripts/obs-recording-sync.py` (flash strip luma vs 1 kHz click onset in the recorded file): 26 flashes, 26 clicks, 26 pairs; audio-minus-video offset min +1 / median +2 / max +5 ms (60 fps container, so one frame is 16.7 ms). Audio peak 0.95, no black frames. This is the figure to quote for the bridge + OBS Browser Source path with the shared 120 ms play-out delay; it replaces the stale 117 ms.
Not claimed: real camera/mic physical latency (needs an external stimulus), and this is OBS's recorded timeline, not glass-to-glass.
The recording shows the owner's screen (OBS scene also has Screen Capture), so it was deleted after measuring; only numbers are kept.

## Negative test for the cut, found a real gap (2026-12-17)
Drive doc 16 §3/§5: a capability whose backend is not compiled in must not be granted even if `--grant` is passed. A new test `native/host/tests/no_audio.rs` (only built with `--no-default-features`) started a host with `granted_capabilities = ["audio.system"]` and asked for it: the old code GRANTED `audio.system` and only `audio.subscribe` failed. Fix: `NOT_COMPILED_IN` in `host/src/server.rs` (empty with the `audio` feature, `["audio.system"]` without); `session.open` now puts such capabilities in `denied`. Verified: the test passes; workspace tests pass (default and host `--no-default-features`, with TMPDIR on the internal volume because the external APFS is `noowners`), clippy -D warnings clean for both. Note: a host test that calls `RunningHost::stop_all()` while the client is dropped hung; use `drop(h)` like the other tests.

## Doc 16 delivery evidence: sizes, symbols, permission strings (2026-12-17)
Rust `monio-host` release (stripped by default profile, macOS arm64, separate target dir per build): default (audio on) 1,451,184 bytes, 77 symbols matching "audio"; `--no-default-features` 1,384,208 bytes (-66,976 B, -4.6 %), 0 audio symbols. Not a full-app size: the Swift helper and the app bundle are separate (debug builds: `monio-capture-helper` 448,640 B, `monio-approver` 386,560 B, `monio-obs-demo` 1,111,568 B; `MonioDemo.app` 936 KiB, `MonioSample.app` 1,844 KiB on disk).
Permission strings in the built bundles' Info.plist: MonioDemo (the CUA-like screen demo) declares only `NSScreenCaptureUsageDescription`; MonioSample declares screen, camera and microphone. So the cut app asks for no camera or microphone use text, as doc 16 requires. `native/scripts/slim-check.sh` additionally shows 0 media/listener markers in helper, demo-app and approver.
Not done: release-mode Swift sizes, cold-start p50/p95 and RSS per profile (doc 16 performance budget), per-profile Info.plist generation from one config (`native/profiles/` TOML), and a signed-package check.

## IO04 partly done: video fan-out no longer deep-copies per subscriber (2026-12-17)
Doc 14 flagged `f.payload.clone()` in the Rust host hub. `RawFrame.payload`, the per-subscription queue, the helper's last-picture cache and `Subscription::take/latest` now carry `Arc<[u8]>`: each frame is allocated once and every subscriber holds a reference. New unit test `capture::tests::subscribers_share_one_payload_allocation` (two subscribers on one lab window, same frame => `Arc::ptr_eq`). Workspace tests, host `--no-default-features` tests, clippy -D warnings (both) and fmt pass. Audio payloads (`audio.rs`) still use `Vec<u8>` (copied per subscriber; PCM chunks are small).
Not done from IO04: counting Swift PNG encodes per subscriber count, and the helper still produces PNG/JPEG before fan-out; `data.read` still base64s in the JSON path (the dataChannel path is separate).

## Doc 16 performance budget, Rust host (2026-12-17, M-series Mac, release, `--synthetic`, n=15 per run, two runs each)
Cold start to listening socket: default p50 6.8 / 6.6 ms, p95 9.0 / 8.8 ms; `--no-default-features` p50 6.8 / 7.8 ms, p95 8.4 / 8.7 ms. Idle RSS (0.3 s after start): 6.08 vs 6.09 MiB. Conclusion: dropping the `audio` feature changes binary size (-4.6 %) and removes the audio symbols but gives NO measurable cold-start or idle-RSS difference; the audio module is protocol-only, so no budget is claimed for it. Script: `native/scripts/host-coldstart.py <host-binary>...`. Not measured: Swift helper and Sample app cold start/RSS, per-track memory, any non-synthetic provider.

## 10-minute soak of the bridge (2026-12-17, SIMULATED sources, headless, two viewers) — IO07/IO09 partial
`node native/scripts/bridge-soak.mjs 600`: `monio-obs-demo` (1280x720 JPEG @30 fps + 48 kHz stereo PCM) with two websocket viewers. Result: viewer A and B each received 17,999 video frames (30.0 fps, identical, no frame missing) and viewer A 59,978 audio chunks (about 100/s); 0 video gaps over 100 ms, worst gap 87 ms; 8.8 Mbit/s per viewer; demo process RSS 14.6 -> 14.7 MiB over 600 s (no growth). Debug build, simulated sources, no OBS in the loop. Not measured: real camera/mic soak, 2 fps AI read alongside, JS pause of 2 s (IO07), 1080p60/1440p120/4K120 (IO09), CPU/GPU.

## Profiles as one config source + checker (2026-12-17) — IO08 partial
`native/profiles/{cua,studio}.toml` hold each profile's cargo features, Swift products, app bundle, deny markers, forbidden Info.plist keys and refused capabilities. `native/scripts/profile-check.sh <id>` (system Python 3.9, tiny TOML-subset reader) scans the built products (nm + strings) and the bundle's Info.plist against the profile. Results: `cua` PASS (helper, demo-app, approver: 0 denied markers; no camera/mic/audio-capture usage strings in MonioDemo.app); `studio` PASS (nothing denied that it contains). Negative control `profiles/control-fail.toml` (forbids what the Sample has) FAILS as required: 2858 markers, camera and microphone usage strings found.
Still NOT generated from this config: the Swift composition targets, the Info.plist, the cargo build command and the package manifest (the checker only verifies artifacts; the build is still hand-written). The `cua` profile still lists `refused_capabilities` that no script reads yet (the Rust negative test `host/tests/no_audio.rs` covers audio.system).

### Info.plist usage strings now come from the profile (2026-12-17)
`profiles/<id>.toml` lines `usage_<Key> = "text"` are the only source of the usage descriptions: `native/scripts/profile-usage-plist.py <id>` prints them and both `build-demo-app.sh` (profile cua) and `build-sample-app.sh` (profile studio) splice them into Info.plist. `profile-check.sh` also fails a profile that both allows (`usage_*`) and denies (`deny_plist_keys`) the same key. Rebuilt both apps: MonioDemo has only the screen string, MonioSample screen+camera+microphone; cua/studio checks PASS, control-fail still FAILS. Still hand-written: Swift composition targets, the cargo command and the package manifest.

### Rust host built from the profile (2026-12-17)
`native/scripts/profile-build.sh <id>` reads `cargo_features` from `profiles/<id>.toml` and builds `monio-host` with `--no-default-features --features <list>` in its own target dir (`/Volumes/Portable2TB/build/monio-profile-<id>`), printing the size and audio-symbol count. cua: 1,386,144 bytes, 0 audio symbols; studio: 1,453,552 bytes, 77 audio symbols. Swift composition targets and the package manifest are still hand-written.

## Doc 18 read in full; DEMO/SLIM status against it (2026-12-17)
Checked against doc 18 section 4:
- DEMO0 (synthetic bars+pulse recorded back from OBS): PASS (recording, then offset +2 ms median, see above).
- DEMO1 (real picture + real sound, 30 s playback, repeat connect does not duplicate the source): PASS for real camera+mic (30.15 s) and for host-shared window; duplicate-name refusal observed. "Denied audio still allows silent preview" not exercised.
- DEMO2 (optional OBS auto-add): wrong password -> `authFailed` observed; duplicate name -> refused (observed); App abnormal exit: `kill -9` of the publisher leaves 0 listeners on its port (lsof 2 -> 0, checked now). NOT tested: browser source missing, scene reload, permission revoke while publishing.
- DEMO3 (remote devices through Xross): not applicable in this repo round (first round forbids Xross production changes).
- SLIM: markers 0 in cua products, plist strings per profile, binary sizes, cold start/RSS for the Rust host recorded; still unreported: signed install size and process counts for the Swift products.
Doc 18 also asks for the baselines `cargo test --workspace` (done), `swift test` (done), and `(cd bindings/ts && node --test ...)` (re-run: 6 tests pass).

### Typed host dir in the Sample: PASS (2026-12-17)
Clipboard paste (`clipboard_write` + cmd+v) enters text into the SwiftUI field where AX `set_value` does not commit. With a synthetic `monio-host --approve all` in `/Volumes/Portable2TB/tmp/mh`, pasting that path and clicking "Use host" made the Video source list show `Host: FixtureOne` and `Host: FixtureTwo` next to the camera and the test pattern. First connect to a host dir on an external volume triggers a macOS "access files on a removable volume" prompt for MonioSample (answered by the owner). Host stopped by pid afterwards.

## MCP is native, in the `monio` binary (2026-12-17, owner correction)
The owner pointed out that, like cua-driver, the MCP entry must be part of the native product and must not need a JavaScript runtime; TypeScript stays only as a client SDK. The earlier Node `bindings/ts/src/mcp.ts` (stdio + HTTP) was therefore DELETED.
Now: `native/client/src/mcp.rs`, started with `monio --runtime-dir DIR mcp [--http [PORT]]` (Rust, std only: no async runtime, no new dependency). JSON-RPC 2.0 on stdio (newline-delimited) by default, or `POST /mcp` on 127.0.0.1 with a random 32-byte bearer token printed once on stderr, constant-time compare, any `Origin` header refused (403), wrong `Host` refused (403), 1 MiB body cap, 5 s read timeout. Two read-only tools: `monio_list_targets`, `monio_read_frame` (image content). No injection, camera, microphone, recording or OBS tool; the session asks only for the read-only capabilities and the host's own approval policy stays the authority (without `--grant screen.read` the read is refused, observed). It connects lazily, and drops the connection after any error so grants are re-checked.
Evidence (SIMULATED provider): `native/host/tests/mcp.rs`: stdio (initialize, exactly the 2 tools, 3 targets, a frame containing `SRC-*`, unknown target and unknown tool `isError`, unknown method -32601) and HTTP (no token 401, wrong token 401, Origin 403, bad Host 403, tools work 200, notification 202). `cargo test --workspace` 66 passed 0 failed, clippy -D warnings (default and host `--no-default-features`), fmt, bindings/ts 6 tests.
Not done: run from a real MCP client against a real window (needs Screen Recording granted to the host's helper), Streamable-HTTP SSE streaming (replies are plain JSON), a Swift/Sample-App embedded variant. The `monio` binary is read-only and contains no media code, so it can ship in the CUA profile.

## MCP: now on the official `rmcp` SDK (2026-12-17, supersedes the hand-written server)

The first native MCP (`client/src/mcp.rs`) was hand-written on std only. The owner objected: a hand-written server cannot be trusted to cover every MCP feature, and maintaining it costs more than depending on the SDK. A comparison confirmed the trade-off (hand-written 833 KB / 36 crates; minimal rmcp stdio server 1.45 MB / 85 crates, tokio required), and the official `rmcp` 3.15 client talked to the hand-written server fine, but that only proved the subset we implemented. Decision: use `rmcp`.

- `monio mcp [--http [PORT]]` is now an `rmcp` server (tools via `#[tool_router]`, protocol negotiation, lifecycle and the Streamable HTTP transport are the SDK's). Same two read-only tools, same lazy host connection.
- Cargo feature `mcp` on `monio-native-client` (default on). `--no-default-features` builds the small CLI without tokio/rmcp/axum: release `monio` is 747 KB without it, 7.1 MB with it (default release profile, not size-tuned).
- HTTP guard around the SDK service (axum): 127.0.0.1 only, random bearer token printed once on stderr, constant-time compare, 401 without it; the SDK rejects any `Origin` header (origin validation on, empty allow-list) and non-loopback `Host`; body capped at 1 MiB.
- Tests (`host/tests/mcp.rs`, synthetic host, SIMULATED): the official rmcp *client* drives both stdio and Streamable HTTP (handshake, list tools, list targets, read frame with the synthetic marker, unknown target is a tool error, unknown tool is refused); raw TCP checks 401 (no/wrong token) and 403 (Origin, Host). Workspace tests, clippy `-D warnings` with and without the feature pass.
- Not verified: Claude Code or MCP Inspector as clients, `read_frame` against a real window (needs Screen Recording for the host helper, an owner action). The old hand-written server and its standalone conformance probe were removed.
