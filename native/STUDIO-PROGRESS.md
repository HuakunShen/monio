# Studio progress record (S00 baseline)

Date: 2026-12-18 (NOT CHECKED against the system clock; date taken from the brief and the 21-studio-tasks.json header)
Base commit: bdbc0c5e1fee17429063dc0e6f3ab5759bd7bb77 `docs: EMBEDDING.md (modes, trimming, connecting, honest status)` (VERIFIED: `git rev-parse` in s00)
Worktree: /Volumes/Portable2TB/ExtDev/monio-worktrees/s00, branch feat/studio-s00 (VERIFIED: `git worktree list`, clean status)
Plan: Drive 2026-12-17-native-host-sdk, 20-sdk-host-studio-plan.md v0.4 and 21-studio-tasks.json (VERIFIED read)

## 1. SHAs and worktrees

| Item | Value | Status |
|---|---|---|
| monio local feat/native-host | bdbc0c5e1fee17429063dc0e6f3ab5759bd7bb77 | VERIFIED |
| origin/feat/native-host | bdbc0c5e1fee17429063dc0e6f3ab5759bd7bb77 (ls-remote) | VERIFIED |
| origin/feat/native-windows | 440428d699dbbfbade0c73615709f450e32c7b6f | VERIFIED (ls-remote) |
| origin/feat/native-linux | not present on origin (ls-remote lists no such head) | VERIFIED |
| origin/main | 22d181f216318cf288e7389ebbe40779e19c24bc | VERIFIED (ls-remote) |
| xross-dev HEAD | cfb976a1ad0963c89b2248d704ce587c9f65c903 | VERIFIED |
| xross-dev gitlink vendors/monio | 22d181f216318cf288e7389ebbe40779e19c24bc (points at main, not feat/native-host) | VERIFIED |
| monio main checkout | feat/native-host at bdbc0c5, 21 entries in `git status --short` (uncommitted edits by another worker, not inspected, not touched) | VERIFIED (count only) |

`git worktree list` of monio (VERIFIED):
- /Volumes/Portable2TB/ExtDev/monio  bdbc0c5 [feat/native-host]
- /Volumes/Portable2TB/ExtDev/monio-worktrees/s00  bdbc0c5 [feat/studio-s00]
- /Volumes/Portable2TB/ExtDev/monio-worktrees/s01  bdbc0c5 [feat/studio-s01]
- /Volumes/Portable2TB/ExtDev/monio-worktrees/s03  bdbc0c5 [feat/studio-s03]

Note: the untracked files in the main checkout (native/core/src/window.rs, native/host/src/line_helper.rs, swift/Sources/MonioWindowHelper/, and others) are NOT in this base commit. S-lanes built from bdbc0c5 do not include them.

## 2. Windows branch (origin/feat/native-windows, last 8 commits, VERIFIED)

- 440428d feat(native): add empty HostOptions, start_with, and compatible start() (SP-1)
- c93663f feat(native): wire isolated W-S1b test transport closing N-1, N-2, and M-1..M-4
- 4c09d33 fix(native): close W-S1a MF-6, MF-7, and NC-2 WRITE_DAC controls
- e64ae11 fix(native): address W-S1a MF-1..MF-5 pool safety and negative controls
- 6e6da21 feat(native): implement W-S1a 48-instance pipe pool, H17c Mode A parking, Q-01 Lock drop, and nonblocking drain
- 914f33e feat(native): implement H17c-independent W-S1a Windows pipe security, admission, and overlapped stream
- 04f03aa fix(native): close G-1..G-6 in win-feature-gate and required-tests format
- 3b6375f chore(native): add empty monio-native-windows crate skeleton and Q-03 feature gate

HostOptions / start_with (VERIFIED by `git grep` on origin/feat/native-windows):
- native/host/src/options.rs:13 `pub struct HostOptions {}` (empty)
- native/host/src/server.rs:177 `pub fn start_with(`, and `start()` calls it with `HostOptions::default()` (server.rs:171-173)
- native/host/tests/options.rs exists in that commit (SIMULATED provider, default options behave like start)
- Not present in the s00 base: `git grep` on s00 finds no `HostOptions` struct or `start_with` fn (VERIFIED by grep of native/host/src).
- This is an empty placeholder (`HostOptions {}`) on the Windows branch. It is not yet a real option set.

## 3. Linux (host ufo)

Checked by the lead (read-only ssh, 2026-12-18 early morning), not by the S00 worker (its ssh was refused by the auto-mode classifier):
- Worktree `/media/hk/Data2/worktrees/monio-linux`, branch `feat/native-linux`, NOT pushed to origin (no such remote head). About 49 commits ahead of `feat/native-host` before the merge; head `2a47f07` merged `origin/feat/native-host` at 23:51 and added Linux peer identity via `SO_PEERCRED` (VERIFIED, `git log`).
- Done there: session probe (LS-C), fixture windows and test WM (LS-D), host socket published by bind and rename. `native/linux/README.md` says the `x11` backend is still a placeholder and real X/XWayland/portal runs are BLOCKED (VERIFIED, README text).
- A Claude chat worker was started there on 2026-12-18 with the parity brief (PARITY.md order P1, P2). Its results are not in this record yet.

## 4. S00..S07 status (conservative; registry names do not prove that a capability works)

Column meanings: IMPLEMENTED = code plus a test in the s00 base; PARTIAL = some code or config, missing a required part; MISSING = no evidence in s00 base.

| Task | IMPLEMENTED | PARTIAL | MISSING |
|---|---|---|---|
| S00 baseline | SHA, worktree, Windows branch log, plan read (VERIFIED) | Linux ufo check (NOT CHECKED); test suite not run | none |
| S01 standalone dir builds | profile definitions exist: native/profiles/cua.toml, studio.toml; native/scripts/profile-build.sh, profile-check.sh | profile-build.sh line 12 hardcodes `CARGO_TARGET_DIR="/Volumes/Portable2TB/build/monio-profile-$1"` with no env override; profile-check.sh:4-5 hardcodes `/Volumes/Portable2TB/build/monio-swift` and the app path. embed-clean.sh:7 and real-capture-e2e.sh:7 do honour `${CARGO_TARGET_DIR:-...}` | empty build dirs for cua and studio with dependency and helper archive; no cross-contamination check |
| S02 signed private embed sample | none verified | native/scripts/embed-clean.sh exists (not run) | real signing, process tree, TCC subject evidence, restart and re-sign tests |
| S03 lifecycle and version negotiation | host.describe: native/host/src/server.rs:46, 84, 980; generation counter and idempotent stop: server.rs:186, 1036-1056; stale-generation check: server.rs:1344-1357; native/host/tests/describe.rs | HostOptions / start_with only as an empty placeholder on feat/native-windows (440428d), absent from s00; no HostHandle found in native/client/src (grep) | HostHandle, concurrent start single instance, restart invalidating old session/tickets/MCP; Swift and TS binding evidence not verified (bindings/ts/ exists, not inspected) |
| S04 security and trimming refusal tests | host.describe; registry: native/core/src/registry.rs (mirrors native/capabilities.toml, test registry_matches_toml); refused_capabilities in native/profiles/cua.toml; --grant at native/host/src/main.rs:80; tests native/host/tests/describe.rs, cli.rs, peer.rs, approval.rs | forged --grant rejection for modules not compiled in is not verified; no-prompt-without-grant not verified; cua profile still lists Demo and Approver products | full layered-narrowing test across host.describe, session, API and MCP |
| S05 interaction and result ownership | none (no Selection, frozen frame, Shot, cancel/timeout code found by grep in native/ or swift/Sources) | native/host/src/helper.rs has generation-based stream bookkeeping (not a selection contract) | frozen frame, Selection, Shot, cancel/timeout race, stale target, host restart tests |
| S06 real in-window region picker | none | swift/Sources/MonioSampleApp/App.swift:158,163 Picker is a media source menu (video, audio), not a region picker | region picker, dynamic stopwatch, ESC, focus restore, high-DPI evidence |
| S07 Screenshot template from empty dir | none (no template directory found in native/ or swift/Sources) | token-fd parsing: native/host/src/main.rs:31-52, tested in native/host/tests/cli.rs (SIMULATED provider) | template, two host callbacks, full start steps |

Specific checks requested by the brief (VERIFIED):
- profile-build.sh hardcodes /Volumes/Portable2TB/build: YES (line 12). No env override.
- swift/Sources contains region Picker or selection code: NO region picker. Only SwiftUI Picker menus for media source (MonioSampleApp/App.swift:158,163) and textSelection display (App.swift:190).
- native/client has HostHandle / generation / restart: NO HostHandle. Client has connect, describe, pick, subscribe, stop (native/client/src/lib.rs). `generation` appears only in the host (server.rs), not in client.
- host main.rs supports --token-fd and --peer-requirement: YES (main.rs:31 and :64). --peer-requirement is macOS only (`peer::SUPPORTED = cfg!(target_os = "macos")`, native/host/src/peer.rs:194).

## 5. Next step recorded

Follow-up for S01: remove the external-volume hardcode in profile-build.sh and profile-check.sh (keep user override via CARGO_TARGET_DIR). Not done in S00 (S00 is read-only).

## 6. How to verify

Commands run (all read-only except the single file write and commit in s00):
- git -C /Volumes/Portable2TB/ExtDev/monio rev-parse feat/native-host origin/feat/native-host
- git -C /Volumes/Portable2TB/ExtDev/monio ls-remote --heads origin
- git -C /Volumes/Portable2TB/ExtDev/monio worktree list
- git -C /Volumes/Portable2TB/ExtDev/monio status --short | wc -l
- git -C /Volumes/Portable2TB/ExtDev/xross-dev rev-parse HEAD
- git -C /Volumes/Portable2TB/ExtDev/xross-dev ls-tree HEAD vendors/monio
- git -C /Volumes/Portable2TB/ExtDev/monio log --oneline origin/feat/native-windows -8
- git -C /Volumes/Portable2TB/ExtDev/monio grep -n -E "HostOptions|start_with" origin/feat/native-windows -- native
- git -C /Volumes/Portable2TB/ExtDev/monio show --stat 440428d699dbbfbade0c73615709f450e32c7b6f
- grep over native/ and swift/Sources for Picker, selection, frozen, HostHandle, generation, token-fd, peer-requirement, HostOptions, start_with
- grep over native/scripts for Portable2TB hardcodes
- Read of native/capabilities.toml, native/core/src/registry.rs, native/profiles/{cua,studio}.toml, native/scripts/profile-build.sh, profile-check.sh (head)
- Read of Drive 21-studio-tasks.json and 20-sdk-host-studio-plan.md
- ssh -o ConnectTimeout=8 ufo ... : refused by classifier twice, NOT CHECKED

Not run: cargo test --workspace, swift test, bindings/ts node tests (baseline test results NOT CHECKED; base checks were not in the brief's required commands).

## Update 2026-12-18 (lead)
- S02 merged (4640da7): signed UI-less embedded host REAL run; T1 attribution NOT RUN (owner grant). Finding: host orphaned after embedder SIGKILL -> fixed in S03b (feat/studio-s03b, 47b22d7, awaiting merge; SIMULATED provider).
- S03 Rust HostHandle merged (e1f8c1e, 7 tests). Swift/TS bindings, restart invalidation of tickets/MCP: NOT DONE.
- S05 picker contract merged (45ec506, 28 tests). S06 AppKit overlay merged (e658270): 6 UI tests, REAL AppKit panels, SYNTHETIC frames only. Real ScreenCaptureKit, multi-display, high-DPI hardware, focus restore with real apps: NOT VERIFIED. Observation: the demo `--auto-select 100,100,300,200` produced a crop whose labels read y=2800..3000, i.e. the selection is interpreted in AppKit global points (bottom-left origin), not top-left. Document or change before S07.
- window.list (89a7461) and ui-tree (28f8f86) merged: SIMULATED tests; REAL only the helpers run once on the fixture window. Background input (G3-G5): in progress (opus).
- New requirement (owner): Studio/demo UI must look good (translucent, vibrancy, Liquid Glass with fallback) and Xross permission-check code should be ported; exploring Xross design system and permission code.

## Update 2026-12-18 later (lead)
- S04 merged (86c809b): 13 tests, SIMULATED. Note: --helper spawns the helper at host start; "no prompt without grant" means no command sent before a grant.
- C-Swift merged (900f5de): Swift HostHandle, 8 tests with a REAL monio-host child (SIMULATED provider).
- PERM-1 (53 tests), UI-1 (MonioDesignKit, 10 tests), J-1 Monio Studio (29 tests; live window screenshots REAL on macOS 27, Liquid Glass path) merged.
- X5-S3 background input merged: REAL on the fixture window by token (click, type via AX value, set value); pixel click via CGEventPostToPid did NOT land in an inactive window (unverifiable; needs SkyLight or foreground fallback).
- S07 merged: templates/screenshot, lead re-ran templates/screenshot/scripts/empty-dir-run.sh from an empty directory: RESULT PASS (13 checks). REAL: host child process, AppKit overlay, signed ad-hoc bundle. SYNTHETIC: frames. NOT VERIFIED: real ScreenCaptureKit region, T1 TCC attribution, multi-display, macOS 14-25.
- Coordinate convention pinned: --auto-select is AppKit global points, bottom-left origin.
- Record/trajectory design: Drive 05-record-trajectory-design.md; R0 (rec-rust) and R3 (rec-swift) in progress.

## Update 2026-12-18 (record, trajectory, editor; lead)
- R0 registry/features, R1 core model + manifest crate, R-compat shared Rust/Swift fixtures (cross-decode both directions), R2 host wiring (SIMULATED provider; 45 tests; one-call-site test; kill -9 leaves recoverable partial), R3 Swift recorder (REAL AVAssetWriter on synthetic frames; kill -9 matrix chosen: fragmented mp4/m4a 1 s), R4 monio-record-helper + HelperRecorder (REAL helper process and encode, SYNTHETIC frames, 9 e2e + 20 Swift tests), R7 trajectory (redaction test with negative control, export policy default deny), R8 MCP handlers (6 tools, off unless named, no release/discard/export/path), R9/R10 editor (core 58 + render 36, REAL AVFoundation export of synthetic recordings; nothing depends on the editor) all merged.
- KNOWN DEFECT being fixed: fragmented MovieWriter fails with -16341 in 2-10 percent of runs past ~1 s (found by R4); rec-fix lane in progress.
- NOT VERIFIED: real ScreenCaptureKit source (R5 not built), recordings from real screens, sleep/wake, Intel, drift, long recordings, mic-only, Xross import path (R12), consentNeeded check, debug skill entries (no monio debug skill file exists yet).
- Host tests for record_helper_e2e need MONIO_RECORD_HELPER set to the built helper.

## Update 2026-12-18 night (lead)
- Merged since last update: R3-fix (fragmented writer: B-frame reordering was the cause; 0/40 failures re-run by lead, 10/20 with reordering on), R4 helper + HelperRecorder (REAL helper/encode, SYNTHETIC frames), R5 ScreenCaptureKit + mic sources (code-only + SIMULATED sample buffers; NOT VERIFIED on real capture), host-hygiene (record target to helper, consentNeeded mapping, SIGTERM/SIGINT clean shutdown, --exit-when-parent-dies, test host guard), host-restart (hostId, hostRestarted invalidation, protocol versions), handles-v02 (Swift and TS clients adopt it), C-TS (TypeScript HostHandle), G7 display group (SIMULATED provider; real SCK NOT VERIFIED), G14 input-hook and input-inject groups (SIMULATED provider; real macOS provider code-only; no MCP tools by design).
- Trimming re-checked by lead on release builds (profile-build cua/studio): cua host has 0 audio, 0 inputhook/inject symbols, 0 display symbols other than fmt::Display; studio has 78 audio. RPC method NAME strings of uncompiled groups remain in both binaries (registry table, by design for describe notCompiledIn); no provider code. Swift helper side of profile-check was not run (Swift products not built by that script here).
- Known weakness: host tests run whichever `monio` CLI sits beside `monio-host`; default and featured builds must use separate CARGO_TARGET_DIRs (monio-native-target vs monio-native-feat) or the describe/s04 tests fail spuriously.
- Hygiene: 20 orphan test hosts were found and killed (by pid); fixed by the HostChild guard and SIGTERM handler.
- Owner-only, still open: grant Screen Recording (T1 + MONIO_REAL_SCK runs for picker, display, record helper), Accessibility and Input Monitoring (real window, input, hook checks). Owner-run commands: swift/Sources/MonioRecordHelper/README.md, swift/Sources/MonioDisplayHelper/README.md, native/README.md (Input hook and inject), samples/embedded-host-macos/EVIDENCE.md.

## 4. Windows merge I-1 (2026-12-18)

Branch `feat/win-merge` (worktree `/Volumes/Portable2TB/ExtDev/monio-worktrees/win-merge`) merges `origin/feat/native-windows` (27 commits) onto `feat/native-host`. macOS gates: default and featured cargo workspace, clippy, Swift and TS results are in the merge commit. Windows: only `cargo check` and `cargo clippy -D warnings` for `x86_64-pc-windows-msvc` (host, client, windows crates, all targets) passed; NO Windows test was run. Judgments and the owner's rog16 commands: `native/WINDOWS-MERGE-NOTES.md`. Not pushed; not merged into `feat/native-host` yet.

## Update 2026-12-18 late (lead)
- J-2 merged (1243e8b): Studio on the real SDK (host card, capture, record, edit pages; 99 tests, 1 skipped real-host test). REAL: host flow with `monio-host --features record` and the real helper (start..release, .rec opens in Edit). SIMULATED: all frames/tone. NOT VERIFIED: real ScreenCaptureKit, real Edit export, save/open/export panels, hook/inject grants, Studio trajectory page (not built).
- I-1 merged (ab72d73 + 205883a): Windows branch onto native-host. Windows code compile-checked only (x86_64-pc-windows-msvc, host/client/monio-native-windows, clippy clean); NO Windows test run. `start_with` keeps the macOS signature, Windows uses `start_with_options`. Windows host binary stays disabled; data channel refused until W-S5b. Notes: native/WINDOWS-MERGE-NOTES.md. rog16 commands listed there. Also fixed a record_helper unit-test flake (ETXTBSY on freshly written scripts; 12/12 clean runs).
- R11-OCR merged (0487e45): OCR consumer in templates/screenshot (Vision). REAL: Vision on a CoreText-rendered fixture PNG; lead re-ran empty-dir-run.sh: RESULT PASS. SIMULATED: all frames. NOT VERIFIED: OCR of a real ScreenCaptureKit window (needs Screen Recording grant), multi-display, non-English. The first run hung 4 h because --headless-ocr was unhandled (worker stopped at RED); fixed and every binary-spawning test now has a hard timeout.
- Open: Linux branch exists only on ufo (not pushed, x11 placeholder; not merged). R12 Xross import path, PARITY gaps G6/G8/G11/G12/G16/G17, OBS bridge rewrite decision. In flight: R6 profile markers, hygiene2.

## Update 2026-12-18 (G11/G12/R6/gate sync + TS/Swift batch clients)
- Previously merged at `f7371c0`: R6 trim proof (`95137a5`), `gate.sh` + path hygiene (`9cc459a`, `36fdec6`), G12 permissions report/guide + no-request-API guard (`1a0ab5a`), G11 `batch.run` + CLI + MCP (`cc7a725`, `f7371c0`).
- Added on top of `f7371c0`:
  - TypeScript `MonioClient.batch()` (`bindings/ts/src/index.ts`, `bindings/ts/test/batch.test.ts`, `bindings/ts/README.md`): typed `BatchStep`/`BatchOptions`/`BatchResult`, four G11 `ERROR_REASONS`, 6 tests against a real default `monio-host --synthetic` child (32/32 TS tests pass, 0 skipped; `tsc` not installed in environment, not run).
  - Swift `MonioHostClient.batch()` (`swift/Sources/MonioHostClient/MonioHostClient.swift`, `swift/Tests/MonioHostClientTests/HostBatchTests.swift`): `HostBatchStep`/`HostBatchStepResult`/`HostBatchResult`, 5 tests against a real default `monio-host --synthetic` child.
  - `native/scripts/gate.sh`: builds `monio-record-helper` into `$MONIO_SWIFT_BUILD` and runs both TS tests (`node --test test/*.test.ts`) and Swift `MonioHostClientTests|MonioHostHandleTests` against the freshly built default `monio-host`.
  - Synced `native/PARITY.md` (G10/G11) and `native/EMBEDDING.md` (G11).
- Gate verification (`./native/scripts/gate.sh`, SIMULATED providers + real helper/host child processes): Rust `default` 225 passed / 0 failed, TS 32 passed / 0 failed, Swift `MonioHostHandleTests` 14/14 passed, Swift `MonioHostClientTests` 23 executed (2 skipped requiring `MONIO_REAL_HOST_DIR`, 21 passed), Rust `feat` 462 passed / 0 failed (including `record_helper_e2e` 9/9 and `no_request_api` 3/3), 0 leaked `monio-host` processes.
- Still NOT VERIFIED / open: real ScreenCaptureKit/mic/system-audio (`MONIO_REAL_SCK=1`), real AX/Input Monitoring grants (`G1-G5`/`G14`), T1 attribution, Windows tests on `rog16`, Linux branch merge from `ufo`, Studio trajectory page, `G6`/`G8`/`G16`/`G17`, OBS Rust rewrite, `R12`, `run_script`.

## Update 2026-12-18 (R12, Rust OBS bridge, G6/G8/G11 script/G16/G17, Studio sync, bundle size & gate expansion)
- **R12 drift correction & pointer track**: added audio drift calibration (`driftPpm`, sample-rate adjustment) and pointer track schema/serialization across `native/record-manifest` and `swift/Sources/{MonioRecordManifest,MonioRecorder}`, plus `frames_since_keyframe` cadence tracking in `native/core/src/encode.rs`.
- **Rust OBS bridge (`native/obs`, feature `obs`)**: implemented cross-platform loopback HTTP+WebSocket server (`ObsBridge` / `ObsHost`, `#![forbid(unsafe_code)]`) with session ownership, cross-session token redaction in `obs.status`, frame/audio push, auto-stop on last unpublish / session end / shutdown (`obs/tests/bridge.rs` + `host/tests/obs_bridge.rs`). Swift `MonioOBSBridge` kept intact pending owner verification against real OBS.
- **Opt-in host groups G6/G8/G16/G17 + G11 `batch.script`**:
  - `menu` (`menu.list`/`invoke`, MCP `monio_list_menus`/`monio_invoke_menu`, Swift `monio-menu-helper` AXMenuBar).
  - `cursor` (`cursor.show/move/click/hide/state`, MCP `monio_cursor_move/click/hide`).
  - `encode` (`encode.capabilities/start/pull/keyframe/stop/state`, embedder-only RPC, Swift `monio-encode-helper` REAL VideoToolbox H.264 Annex-B encoder).
  - `scroll-capture` (`scroll.capture`, MCP `monio_scroll_capture`, overlap vertical PNG stitcher).
  - `batch.script` (`call`, `if`, `repeat`, `foreach`, `try`, `sleep`, variables, max 64 ops / depth 4), MCP `monio_run_script`, CLI `monio script`, TS `MonioClient.runScript` (`bindings/ts/test/script.test.ts`), Swift `MonioHostClient.runScript` (`HostScriptTests.swift`).
- **Monio Studio UX & catalog sync**: Trajectory audit page (`06-trajectory-{light,dark}.png`), Capture `"Frames"` label wrap fix (`03-capture-{light,dark}.png`), `Record` source picker UX, `MCPConfig` (synced 7 new MCP tools), and `RefusalText` (synced `unknownPublication` + all refusal codes/reasons). All 20 Studio screenshots (10 pages x light/dark) rendered and visually inspected.
- **Bundle size optimization & trimming proofs**: added Cargo `[profile.minsize]` (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`), `native/scripts/size-report.ts` (measuring headless tiers 674.8 KiB–4.75 MiB and Full Studio 7.15 MiB against CUA binaries on macOS arm64), separated `trim_swift_absent` in `native/profiles/*.toml`, and expanded `group-markers-check.sh` across all new opt-in groups.
- **Expanded `native/scripts/gate.sh`**: builds & runs default workspace + 10-feature workspace (`record,trajectory,display,input-hook,input-inject,menu,cursor,encode,scroll-capture,obs`), TS tests, and Swift host/Studio/manifest/recorder/menu/encode helper tests with both `monio-record-helper` and `monio-encode-helper` built on macOS.
- **Real macOS hardware/TCC, `CFRunLoop` deadlock fix & real OBS verification (`2026-12-18`)**:
  - **ScreenCaptureKit (`G7`/`G10`)**: `MONIO_REAL_SCK=1 RealDisplayCaptureTests` (`1/1`), `RealCaptureTests` (`1/1`, 3s MP4), real `monio-host` `display.list` (`2` displays) + `display.capture` (`64x64` PNG `4597` bytes), and real `monio-record-helper --source screen` (`video:true`, `systemAudio:true` + `afplay` test audio -> `h264 1512x982`, `aac 48000 Hz stereo`, `-29.6 dB` mean / `-8.9 dB` max) all passed.
  - **Window, Capture, AX, Menu (`G1`/`G2`/`G6`)**: real `monio-host` (`--helper-jpeg` + built helpers) verified `window.list` (`148` windows), Finder `capture.next` (`960x455` JPEG `66561` bytes), `ui.snapshot` (`25` elements, `ax`), and `menu.list` (`8` top menus, `ax`).
  - **Caught & fixed real macOS input-hook deadlock (`src/platform/macos/listen.rs`, `G14`)**: real `inputhook.start` followed quickly by `inputhook.stop` deadlocked `monio::Hook::stop()` while `CFRunLoop::run()` sat blocked. Replaced blocking `CFRunLoop::run()` with `run_loop_until_stopped(&Arc<AtomicBool>)` (50 ms `run_in_mode` slices), disabled the tap on exit, added `wake_up()` alongside `stop()` in `stop_hook()`, and added 2 unit tests (`cargo test --lib` 63/63, `fmt`/`clippy`/`doc` pass). Post-edit `./native/scripts/gate.sh` passed (`GATE PASS`, `2m55s`: `266` default, `521` feat, `37` TS, Swift suites green) plus 3 consecutive real `macos-cgeventtap` `start -> state("running") -> stop("stopped")` cycles in `10 ms`, `3 ms`, `1 ms`.
  - **TypeScript typecheck**: `tsc --noEmit` on `bindings/ts/tsconfig.json` passed (`0` errors) in an isolated temp TypeScript install.
  - **Real OBS Studio 33.0.3 (`P7`) + `monio mcp` dogfooding**: configured OBS Browser Source via `monio mcp` (`monio_set_value`, `monio_type_text`, `monio_press_key`, `monio_click`), streamed live `native/obs` output (`maxViewerCount: 1`, `6378` JPEG frames, `30733` PCM chunks, `Host`/`Origin`/token security checks, `listenAfterStop: 0`), captured live frame via `monio_read_frame` (`960x816`), and quit OBS cleanly via `monio_invoke_menu` (`["OBS", "Quit OBS"]`). Dogfood caveats: Qt `QListWidget` source rows ignore background `AXPress`/`CGEventPostToPid` selection (even `cua-driver` `AXPress` did not select/remove, needing foreground pixel click for cleanup, then re-verified clean via `monio mcp`), and `G8` `cursor` in `monio-host` currently only wires `SyntheticCursor` (no `--cursor-helper` wrapping `MonioAgentCursor` yet).
- **Auto-cursor (`monio-cursor-helper`), Swift `MonioOBSBridge` removal & live visible `MonioStudio` GUI test (`2026-12-18`)**:
  - **Auto-cursor (`G8` -> REAL)**: built `swift/Sources/MonioCursorHelper/` (`monio-cursor-helper` wrapping `MonioAgentCursor` non-activating `NSPanel`, tested by `MonioCursorHelperTests` `3/3`), wired `HelperCursor` (`provider: "appkit-overlay"`, `simulated: false`), sibling auto-discovery in `native/host/src/main.rs` (`--cursor-helper` / `--auto-cursor` / `--no-auto-cursor`), and automatic `auto_show_for_input` visual feedback (`Clicking`/`Dragging`/`Scrolling`/`Typing`) inside `input.act` (`server.rs`), covered by `cursor::tests` (`6/6`) and `host/tests/cursor.rs` (`3/3`).
  - **Swift `MonioOBSBridge` removed (`P7`)**: deleted `swift/Sources/MonioOBSBridge` and `swift/Sources/MonioOBSDemo`; added `HostObsPublication` / `obs*` RPC helpers in `MonioHostClient.swift`; migrated `MonioStudio` (`MediaModel.swift`, `HostLaunchPlan.swift`, `HostStatusModel.swift`, `StudioState.swift`) and `MonioSampleApp/App.swift` to Rust `monio-host`'s `obs.*` RPC (`obs.publish`, `obs.pushFrame`, `obs.pushAudio`, `obs.status`, `obs.unpublish`, `obs.stop`).
  - **Gate & trimming proofs after changes**: `./native/scripts/gate.sh` **`GATE PASS`** (`default` `266` passed, `feat` `524` passed, TS `37` passed, `MonioHostHandleTests` `14/14`, `MonioHostClientTests` `27` + 2 env-skipped, `MonioStudioTests` `110/110`, `MonioRecorderTests` `53` + 1 flake-skipped, `MonioRecordManifestTests` `18` + 1 compat-skipped, `MonioMenuHelperTests` `10/10`, `MonioEncodeHelperTests` `3/3`, `MonioCursorHelperTests` `3/3`, `ok: no leaked monio-host`); `profile-check.sh cua`, `cua --negative-control`, `studio`, `group-markers-check.sh`, and `slim-check.sh` ALL PASS (`PROFILES_ALL_PASS`).
  - **Live visible `MonioStudio` GUI test**: launched `monio-studio` visibly and drove it via `monio mcp` (omitting `--cursor-helper` to exercise auto-discovery): toggled `obs.publish`, started Studio Host, exercised `Clicking` (`clickCount: 9`) and `Scrolling` (`"Scrolling"`) floating `AgentCursor`, picked `Test pattern 1280x720`, and published a live Rust `http://127.0.0.1:...` URL on the `OBS` page (`gui-live-studio-cursor.png`, `gui-live-studio-obs-rust.png` saved to Drive). Note: during the desktop run, macOS displayed a Screen Recording system prompt for `"Orca"` (`"bypass the system private window picker"`), left untouched per never-auto-click-TCC rules.
- **Frameless Custom Drag Chrome, `MonioScrollHelper`, `G3/G4/G8/G16`, `RealClipExportTests` & Size Trim (`2026-12-18`)**:
  - **Frameless `MonioStudio` (`MonioDesignKit` + `MonioStudio`)**: replaced system titlebar with custom frameless chrome (`MonioWindowStyle.apply(..., hideStandardButtons: true)`, `MonioWindowDragArea`, `MonioDragHandlePill`, `MonioWindowControls`, `StudioTopDragBar` w/ `Host live`/`Host idle` pill); `MonioDesignKitTests` `11/11` pass, AX exposes custom `"Close"`/`"Minimize"`/`"Zoom"`, interactive real desktop drag on `StudioTopDragBar` moved `MonioStudio` (`dx=60.0, dy=45.0`) and restored cleanly, and all 20 Light/Dark `monio-studio --render-png` screenshots regenerated frameless.
  - **Real macOS capabilities completed**: `G3/G4` `monio-input-helper` `allowForeground` activation/raise + HID fallback (including `AXPress`/`AXShowMenu` failure fallback, focus-before-type, and fixture `MonioFixtureWindow` verification); `G8` `AgentCursor` hide/re-show completion-handler race fix (`MonioAgentCursorTests` `7/7`); `G16` live ScreenCaptureKit window capture -> Apple VideoToolbox H.264 `encode_live`/`windowId` wiring (`EncodeHelperTests` `4/4`); `G17` real `monio-scroll-helper` (SCK + background `AXScrollBar`/`CGEventPostToPid` + split-sidebar/translucent vertical PNG stitcher, `MonioScrollHelperTests` `5/5`, live `monio_scroll_capture` on `MonioStudio` `MCP / Embedding`: `simulated:false`, `432x565`, `overlapsPx:[368, 367, 575]`, `stepsTaken:5`, `stopReason:"duplicate"`), plus unused `MonioConsent` dependency removed from `MonioScrollHelper` in `swift/Package.swift` so `group-markers-check.sh` passes with `0` forbidden markers; `MONIO_REAL_SCK=1 RealClipExportTests` `1/1` (`9.452s`) + `MonioEditorRenderTests` `37/37` pass.
  - **Trimming, Docs & Bundle Size Refresh**: `profile-check.sh cua` / `cua --negative-control` / `studio`, `group-markers-check.sh`, `slim-check.sh`, and root `RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps` all pass (`monio-profile-*` and `monio-size-audit` cleaned; no `native/target`, `native/.build-profiles`, or `swift/.build`). Fresh `size-report.ts`: `monio-studio` standalone **5.09 MiB** raw (**2.26 MiB** `strip -x`, **905.5 KiB** gzipped); Tier 0 **674.8 KiB** -> Tier 2a **991.1 KiB** -> Tier 3 **1.72 MiB** -> Tier 5 (all 14 host groups + MCP CLI + 10 helpers) **5.23 MiB** -> Tier 6 (full Studio + stack) **7.63 MiB** stripped / **3.34 MiB** gzipped (**84.7x smaller** than `/Applications/Cua Spaces.app` 647.01 MiB; **10.1x smaller** than `cua-driver`).
  - **Post-edit Full Gate (`./native/scripts/gate.sh`)**: **`GATE PASS`** (`2m28s`, `ok: no leaked monio-host`; `fmt --check` PASS; Rust `default` **266/266** PASS; Rust `feat` **524/524** PASS; TS **37/37** PASS; Swift `MonioHostHandleTests` **14/14**, `MonioHostClientTests` **27 executed / 2 skipped**, `MonioStudioTests` **110/110**, `MonioRecorderTests` **53 executed / 1 skipped**, `MonioRecordManifestTests` **18 executed / 1 skipped**, `MonioMenuHelperTests` **10/10**, `MonioEncodeHelperTests` **4/4**, `MonioCursorHelperTests` **3/3**, `MonioScrollHelperTests` **5/5**; standalone filter `MonioDesignKitTests` **11/11** & `MonioAgentCursorTests` **7/7**).
- **Fixed-Top Permissions Drag Helper, Real Mic/Camera/`encode_live`/T1 & Remote Tailscale/Orca Verification (`2026-12-19`)**:
  - **UI (`PermissionsPage`)**: pinned `"Add app by dragging into System Settings"` + `"Show drag helper"` banner to the non-scrolling top of `PermissionsPage` (`swift/Sources/MonioStudio/OverviewAndPermissionsPages.swift`, `91ce49e`); updated `02-permissions-{light,dark}.png` & verified `MonioStudioTests` (`110 executed, 1 skipped` w/o `MONIO_HOST_BIN`, `0` failures).
  - **Real Mic, Camera, `encode_live` & Automated T1**: `monio-permissions status` now shows `5/8` allowed (`screenRecording`, `accessibility`, `inputMonitoring`, `microphone`, `camera` all `granted`). Verified: (1) 14s real SCK screen + `systemAudio` + real Microphone (`pause`/`resume`) soak (`durationMs:13971`, `video.mp4` `286` frames `0` dropped, `mic.m4a` `48000 Hz mono` `-41.0 dB` mean / `-3.4 dB` max); (2) real Camera (`MacBook Pro Camera`, 15 frames `1920x1080`, `auth == 3`); (3) real live SCK Finder window (`id=2080`) -> VideoToolbox `encode_live` (`30` frames in `1.265s`, `23.7 fps`, `[7,8,6,5]`); (4) rebuilt & signed `EmbeddedHostDemo.app` (`Apple Development: Huakun Shen (97ARG4YFHU)`) + ran `run-t1.sh` (`t1-20261219-002617`: `codesign --verify`, `host.describe` `0.2`, `SIGTERM`, `kill -9` -> no orphan).
  - **Remote Cross-OS Checks via Tailscale + Orca (`ufo` & `rog16-windows`)**: on `ufo` (`/media/hk/Data2/worktrees/monio-linux`, `feat/native-linux`), `antigravity` (`gemini-4-hydrogen`) merged `origin/feat/native-host` (`59ed1c2`), passing `clippy -D warnings`, `lsd-dynamic.sh` (`8/8`), and `native/` suites except `permissions_guide` (non-macOS `simulated:false` assertion fixed on `feat/native-host`) & `publish` (`host.tmp` atomic socket publish restored in `native/host/src/transport/unix.rs`); on `rog16-windows` (`feat/native-windows`), merged `origin/feat/native-host` (`03ba8a5`) and wired named-pipe host/client + `Win32WindowProvider`/`Win32DisplayProvider`/`Win32InputProvider` (`monio-native-windows::desktop`), with root `cargo test` (`57+13`) & `clippy -D warnings` green and `monio-native-core` (`39/39`) + window/input (`2/2`) green over Session 0 SSH (Session 0 admin SID/`GDI BitBlt` and `WS5b` data-channel tests remain open).
- **CUA Parity Gaps (`window.manage`, `monio_zoom`, AudioToolbox Opus/AAC), Rustdoc Zero-Warnings, Real E2E & Atomic Unix Publish (`2026-12-19`)**:
  - **`window.manage` (`G1+`) & `monio_zoom` (`G7`)**: added least-privilege `MonioWindowManageHelper` (`monio-window-manage-helper`: `focus`/`setFrame`/`launchApp`/`killApp`; frameless `AXRaise -25205`/`-25206` fallback via `activate()` + `kAXFrontmostAttribute` + `kAXMainAttribute`; fixed-size window unchanged-size `setFrame` support), `HelperWindowManage`, `window.manage` RPC, MCP `monio_manage_window` & `monio_zoom`, `cua`/`studio` profile updates, and `group-markers-check` isolation. Verified: `MonioWindowManageHelperTests` (`6/6`), `focus` on frameless `MonioStudio` (`windowId=2664`), `setFrame`, `launchApp`/`killApp` (`com.apple.calculator`), zoomed `display.capture` (`280x200` `13859` B PNG), `monio_zoom` stdio MCP, and live `monio mcp` automation of `MonioStudio` (`Sources` -> live `MacBook Pro Camera` preview -> `OBS` tab `obs.publish` refusal check).
  - **`G16` AudioToolbox Opus + AAC**: added `AudioToolboxAudioEncoder` (`kAudioFormatOpus` 64 kbps & `kAudioFormatMPEG4AAC` 128 kbps, 48kHz stereo PCM) in `MonioEncodeHelper` + multi-track `encode.rs` routing (`MonioEncodeHelperTests` `5/5`, `host/tests/encode.rs` `3/3` real `MONIO_ENCODE_HELPER` E2E).
  - **`G9`/`G10` Real Desktop Proof & Rustdoc / Gates**: verified real `trajectory` against `MonioFixtureWindow` (`22483` B `.traj`, 2 turns w/ real `after.jpg` `10688` B each); verified `40.26s` real screen + systemAudio + mic `pause`/`resume` soak w/ `afplay` (`1178` frames `0` dropped, `driftWarning:false`, `ffprobe` verified); fixed remaining rustdoc warnings (`RUSTDOCFLAGS="-D warnings" cargo doc --all-features --no-deps` passes with `0` warnings on both root and `native/`); post-edit `./native/scripts/gate.sh` **`GATE PASS`**, `cua`/`studio` profiles + negative control + `group-markers-check.sh` + `slim-check.sh` all pass, and `cargo test --lib` passes `63/63`.
- **Still NOT VERIFIED / open**: manual `OWNER_GRANTED=1` toggle of `EmbeddedHostDemo.app`, optional OBS WebSocket password auto-add (D8), multi-minute/sleep-wake soak, Windows interactive Session 1 + `WS5b` data channel, Linux `permissions_guide`/`publish` re-run after pulling `feat/native-host`, and next-phase 2026-12-19 roadmap (`H1-H2` shared private Host, `S1-S3` full-res snapshot IPC, `R1-R5` concurrent recording, `A0-A5` screen annotation).
