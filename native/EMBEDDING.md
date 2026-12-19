# Embedding monio (status 2026-12-18)

monio is a headless host plus clients. It has no UI of its own; every embedding app brings its own. The Sample and Demo apps are reference code only. Design (private, Drive): `19-embedding-and-trimming-design.md`.

## Modes (recommendation from design 19, not all built)
1. **Embedder-owned private host (primary, for Xross).** The embedder's signed app contains `monio-host` (and the helper) under `Contents/Helpers`, starts it itself, and owns the OS grants (the permission shown in System Settings is the embedder's). Built today: host, helper, Rust/TS/Swift clients, typed host dir, per-profile build. Not built: `HostHandle` (start/stop/restart generations), `permissions grant` command, the UI-less embedded sample.
2. **In-process library** from the same Rust crates. Not built as a packaged API.
3. **Shared daemon app** (CUA model): one `MonioHost.app` owns the grants for every embedder. Opt-in and later; not built.

## What an embedder can trim
- **Build & optimization profiles:** cargo features and Swift products per capability group (`native/capabilities.toml`, `native/profiles/*.toml`). Cargo defines `[profile.minsize]` (`opt-level = "z"`, `lto = true`, `codegen-units = 1`, `strip = "symbols"`, unwind preserved). On macOS `arm64` (`bun native/scripts/size-report.ts`), `monio-host --no-default-features` (`minsize`) is **674.8 KiB** stripped (**348.7 KiB** gzipped), `window,ui-tree,input-control` CUA host is **756.0 KiB** (**991.1 KiB** with window/ui-tree/input Swift helpers; **1.14 MiB** + `monio-capture-helper`), all-14-groups `monio-host` is **1.17 MiB**, and `monio` `--no-default-features` (no MCP/tokio/rmcp) is **493.4 KiB** stripped vs **2.18 MiB** default MCP / **2.32 MiB** all-MCP `minsize` (**4.75 MiB** full headless host+MCP+all 8 Swift helpers; **7.15 MiB** with `monio-studio` + `monio-approver`).
- **Opt-in capability groups (all off unless enabled by Cargo features):** `audio`, `window`, `ui-tree`, `input-control` (default features) plus opt-in `record`, `trajectory`, `display`, `input-hook`, `input-inject`, `menu`, `cursor`, `encode`, `scroll-capture`, `obs`.
- **Host policy:** `host.describe` says which groups are `available` or `notCompiledIn`; a group the build lacks is refused at `session.open` even if the operator passes `--grant` for it.
- **MCP:** `monio mcp --tools a,b` serves only the named tools (only narrows; unknown names fail at startup). Embedders that bring their own MCP (Xross has `xs mcp serve`) turn the `mcp` feature off and call the host through the SDK.

## Connecting
Rust: `monio_native_client::Client::connect(runtime_dir, "my-app")`, then `describe()`, `targets()`, frames. TypeScript: `bindings/ts` (client only). MCP: `monio --runtime-dir DIR mcp [--http [PORT]] [--tools ...]`. Always call `host.describe` first and feature-detect on groups and methods, never on version numbers.

## What it can do today vs what Xross needs
See the gap table in `PARITY.md`. Capture of windows (macOS), system audio (macOS), camera/mic (Swift sources), OBS bridge (Swift) exist. Accessibility tree, background input, display capture, file recording, encoding and CrossFlow input in the host do not exist yet; they are the next work items, in that order.

## Recording and trajectory (groups `record` and `trajectory`; off by default)
Cargo features `record` and `trajectory`; neither is in the default build. A recording of one approved window and a
trajectory (the audit folder of this session's turns) start only from an explicit RPC (`record.start`,
`trajectory.start`) on a session that holds the capability. No host config, CLI flag, profile or MCP default starts
either one, and the host never starts anything by itself. Everything in this build is SIMULATED: the only recorder
provider is `--record-provider synthetic` (placeholder bytes, valid manifest). The REAL helper recorder is not merged.

What the embedder (host owner) provides; CLI flags shown:
- **Recordings directory** `--recordings-dir ABS_DIR`: a plain 0700 directory owned by the host's uid. The host takes
  `owner.lock` on it, so one host records into it at a time. Without it the group is unavailable (`storageUnavailable`).
- **Indicator**: a hook the embedder installs (`RecordConfig.indicator`), told about start, pause, resume, stopping and
  ended. Without one the group is unavailable (`indicatorMissing`), and nothing is granted. A hook that panics stops the
  recording (fail closed). `--record-indicator stderr` is for tests and debug builds only (refused in release builds).
- **Ceilings**: `--record-max-seconds`, `--record-max-bytes`, `--record-min-free-bytes`. A session may ask for lower limits,
  never higher. Paused wall time is capped at twice the max duration.
- **Trajectory folder** `--trajectory-dir ABS_DIR` (private, same rules), `--trajectory-max-turns`, `--trajectory-max-bytes`
  (above 1024), `--trajectory-retain none|session`, and `--trajectory-export allow|deny` (default deny). An embedder
  installs its own export policy in `TrajectoryConfig.export_policy`; no policy means refused.

Lifecycle and retention:
- A recording belongs to the session that started it. Session stop, lease expiry, disconnect or host shutdown finalize it
  (reason `sessionEnded` or `hostExit`). A finished recording stays in the directory until its owner session calls
  `record.release` (the host returns `dir` and `manifest` and forgets it) or `record.discard` (the host deletes the
  folder; it does not move it to the Trash, so this differs from design 05 D3).
- A trajectory is one active per host. `trajectory.export` (needs `artifact.export` and the policy) renames the folder to
  its final name and hands over the path. Unexported trajectories are deleted when their owner session ends or the host
  shuts down. `retain none` also deletes at `trajectory.stop`.
- Screenshots and typed text follow the trajectory redaction rules (only approved windows; text as length by default),
  tested in `host/tests/trajectory_redaction.rs`.

Recovery:
- A crash (`kill -9`) leaves a `<id>.partial` folder. The next host on the same directory lists it as `recoverable` with
  `complete: false`. The host never deletes, renames or exports it, and adoption (`adoptPartial`) is refused as
  `notSupported` because the owner's adopt hook does not exist yet. A finished recording is `<id>.rec` with a manifest
  that says `complete: true`; only that folder counts as complete.

MCP (`monio mcp --tools ...`, off until named):
- `monio_record_start|stop|state` and `monio_trajectory_start|stop|state`. A tool whose capability the session does not
  hold answers a tool error with reason `notGranted`. No tool takes a path. `release`, `discard` and `export` are not MCP
  tools. An MCP recording cannot request system audio or the microphone, because the MCP session asks only for `screen.record`.

Not verified: the fragmented MP4/M4A readability question (design 05 section 2.5), the TCC attribution of a recording
helper, a real recording of any window, and Windows or Linux.

## Batching & scripts (G11, group `batch`; always compiled)
`batch.run {steps:[{method, params}], stopOnError (default true), maxSteps}` runs RPC calls in order on the caller's session and returns `{steps:[{ok:true,result}|{ok:false,error}], stoppedAt, stopOnError}` (`stoppedAt` is the failed step's index, or null). `batch.script` extends this with structured control flow (`call`, `if`, `repeat`, `foreach`, `try`, `sleep`, variable bindings; max 64 operations, nesting depth 4, per-host step ceiling). Both own no capability and add no privilege: each RPC step takes the same path as the call made alone (grants, approver, session, ticket and element-token checks, `hostRestarted` for ids of an earlier host), so a step the session lacks the grant for fails with the single-call error and the other steps are unaffected (unless `stopOnError`). Refusals: over-limit steps (`resourceLimit` + `tooManySteps`, never clamped), malformed payloads (`badRequest`), `nestedBatch`, `notBatchable` (`host.hello`, `host.challenge`, `session.stop`), and `batchResultTooLarge` (results over 64 KiB). An element token that a step expires fails only the later step that uses it. Rust client `Client::call("batch.run"|"batch.script", ..)`, TS `MonioClient.batch`/`runScript` (`bindings/ts/test/{batch,script}.test.ts`), Swift `MonioHostClient.batch`/`runScript` (`HostBatchTests.swift`, `HostScriptTests.swift`), CLI `monio batch|script FILE.json`, MCP tools `monio_batch` and `monio_run_script` (off unless named in `--tools`). Tests: `host/tests/{batch,script}.rs`, TS and Swift client tests (SIMULATED providers).

## Restart and versions (protocol 0.2)
Host identity:
- Every host process has a random `hostId` (16 hex, equal to `hostEpoch`). It is in the hello result, `host.describe`,
  `host.health` and every `session.open` result. A restarted host is a new process with a new socket, a new token (unless
  the embedder passes the same one over `--token-fd`) and a new `hostId`.
- Every id the host hands out is scoped to that process: `<hostId>.<rest>` for sessions, target refs, subscriptions,
  data-channel tickets and element tokens (`<hostId>.<snapshot>:<i>`). Recording ids are random per recording.
- A later host process refuses any of them with code `stopped` + reason `hostRestarted` (not retryable,
  `nextAction: session.open`). It never re-binds, never acts on them, and never answers a bare `notFound`. The same
  refusal applies to a request whose `hostId` field pins another process (including `host.hello`, which then closes
  the connection) and to a `recordingId` this process never returned that names a recording an earlier host left in
  the recordings directory. Ids of no host-scoped form keep their old refusals.
- The only way back is a new connection and a new `session.open` (the policy and approvals run again).

Clients:
- Rust: `Client::host_id()`, `Client::connect_pinned(dir, name, host_id)` (for token-file hosts), `Client::connect_pinned_with_token(dir, name, token, host_id)` (for Unix `HostHandle` / `--token-fd` hosts, which omit `host.token`), `ClientError::is_host_restarted()`.
- Swift `MonioHostHandle`: `HostOptions.targetApproverBinary: URL? = nil` appends `--target-approval-cmd <path>` when set. On Unix both `--approval-cmd` and `--target-approval-cmd` must be absolute paths to non-symlink regular files owned by the host user or root with `mode & 0o022 == 0` (exit 2 otherwise).
- Clients calling `inputinject.send`, `input.act`, `cursor.*`, `annotation.*`, `menu.invoke`, or `window.manage` MUST handle retryable `Busy` + reason `consentDialogActive` (returned host-wide while any consent dialog is open and for 1.5 s after close; overlays are cleared when a dialog opens). Consent-requiring steps (`targets.pick`, `display.pick`, unapproved `window.manage`) inside `batch.run` / `batch.script` fail with `ConsentNeeded` + `notBatchable`.
  `open_session*` sends `hostId` and `protocolVersion`. `HostHandle::restart()` invalidates every client it connected
  BEFORE killing the old child, so their next call fails `hostRestarted` (also when the call races the restart), and
  emits `HostEvent::Restarted { generation }` once, after the new child is ready (`HostHandle::on_event`).
- MCP (`monio mcp`): the server binds to the first host process it opens a session on. When that host dies and
  another one serves the runtime dir, every tool call answers a tool error `{"code":"stopped","reason":"hostRestarted"}`
  until the MCP process itself is restarted; it never opens a session on the new host with the old selection. While no
  host runs at all, calls fail with a transport error (not `hostRestarted`); the first call after a new host appears
  latches `hostRestarted`.

Versions:
- The host speaks `protocolVersion` `0.2` and serves clients from `minClientVersion` `0.1` (both in hello and
  `host.describe`; `session.open` returns the negotiated `protocolVersion` plus `hostProtocolVersion`).
- `host.hello` with another major is refused (`versionMismatch`, reason `versionMismatch`, connection closed).
- `session.open` checks the client version before any capability: `protocolVersion` (`"major.minor"`, optional; else
  the hello version) with another major, or older than `minClientVersion`, is `unsupported` + reason
  `versionMismatch` and grants nothing. A malformed `protocolVersion` is `badRequest` + `badParams`.
- A NEWER minor is served at the host's minor: unknown params are ignored, and unknown capability names are denied
  with reason `unknownCapability` (never granted). A client of the same or an older minor that names an unknown
  capability is still refused with `badRequest`.
- The Rust client refuses a host whose `minClientVersion` is newer than itself (`unsupported` + `versionMismatch`,
  before any session) and exposes `Client::host_version()`. MCP protocol negotiation stays rmcp's.

Orphans: a host started with `--token-fd` exits when its parent (the embedder) dies (polled every 500 ms;
`--no-parent-watch` disables it). A host started WITHOUT `--token-fd` is not watched: it keeps running and serving its
runtime dir after its parent is SIGKILLed and must be stopped explicitly (or, once it exists, started with
`--exit-when-parent-dies`). Tests: `host/tests/restart_{ids,client,version,mcp,orphan,record}.rs`.

## Trim proof by artifact (R6, macOS release builds)
`native/scripts/profile-check.sh cua|studio` and `native/scripts/group-markers-check.sh` (lists in `native/profiles/*.toml`, keys `trim_absent` / `trim_present` / `trim_swift_absent`) scan built binaries with `nm` and `strings`:
- **cua** (no record, display, menu, encode, scroll-capture, obs, or editor): the shipped Swift products (`monio-capture-helper`, `monio-window-helper`, `monio-ui-tree-helper`, `monio-input-helper`, `monio-demo-app`, `monio-approver`) and the release `monio-host --no-default-features` contain none of the excluded recorder/display/menu/encode/editor markers (`AVAssetWriter`, `MovieWriter`, `MonioRecorder`, `MonioRecordHelper`, `SCScreenshotManager`, `MonioDisplayHelper`, `AXMenuBar`, `MonioMenuHelper`, `VTCompressionSession`, `MonioEncodeHelper`, `MonioEditorCore`, `MonioEditorRender`, nor excluded provider/input-hook/inject symbols). Built-but-unshipped helpers must also omit `MonioEditorCore`/`MonioEditorRender`.
- **studio** (present): `monio-studio` carries `MonioEditorCore` and `MonioEditorRender`; `monio-record-helper` carries `AVAssetWriter`, `MovieWriter`, `MonioRecorder`; `monio-display-helper` carries `SCScreenshotManager`.
- **Negative & group marker controls**: `profile-check.sh cua --negative-control` plants `AVAssetWriter` into a scratch copy and fails as expected (`NEGATIVE CONTROL OK`); `group-markers-check.sh` verifies positive and negative trimming across `display`, `input-hook`, `menu`, `cursor`, `encode`, `scroll-capture`, `obs`, and minimal builds.
- Run with `MONIO_BUILD_DIR=<root>` (Rust profiles built via `native/scripts/profile-build.sh` under `<root>/monio-profile-*`, Swift release/debug binaries in `<root>/monio-swift/<MONIO_SWIFT_CONFIG>`).

Proven: those provider/symbol markers are absent from the trimmed builds and present in the enabled builds on macOS `arm64`.
NOT proven: RPC method-name strings in `registry.rs` and static helper binary-name strings in G12 `permissions_guide.rs` (for example `record.start` or `monio-display-helper`) remain in the cua host by design (`host.describe` reports disabled groups as `notCompiledIn`, and G12 reports how to grant without launching helpers — actual Swift helper absence is checked separately by `trim_swift_absent`); the marker list is a sample, not a full symbol inventory; `cua`/`studio` hosts are inspected rather than all executed together by `profile-check.sh`; and no Windows or Linux trimmed artifact is covered here.

## First run: permissions (G12)
macOS grants Screen Recording, Accessibility, Input Monitoring, Microphone and Camera to the RESPONSIBLE app of a
process chain (your app bundle when it launches the host, the terminal when a shell does). monio never asks the OS
for a permission and never opens a dialog: your app shows the guide, a person flips the switch.
- Ask the running host: `permissions.check` with params `{}` returns `monio.permissions.v1`: per group `status`
  (`granted`, `denied`, `notDetermined`, `notGranted`, `unknown`, `unsupported`, `notApplicable`, `notRequired`) and
  `needs[]` with `permission`, `state`, `evidence` (`osQuery` or `simulated`), `heldBy` (`binary`, `path`,
  `responsibleBundleId`, inferred), `howToGrant` text and `settingsUrl` (an `x-apple.systempreferences:` string you
  may open from a user's click in YOUR app), plus ordered `steps`. `permissions.check {"capability": ...}` is unchanged.
- Terminal: `monio --runtime-dir DIR permissions guide [--json]` (host answers), `monio permissions guide` (this
  terminal's own grants), `--simulate "screenRecording=granted,camera=denied"` for a SIMULATED report.
  `monio permissions open accessibility` opens the pane only for a person at a TTY; it refuses under MCP, a host, or
  piped stdin. Set `MONIO_VIA_HOST=1` when your app spawns `monio`.
- After a person enables a switch, the app usually has to quit and reopen before the grant applies.
- Windows/Linux: groups report `notApplicable` or `unsupported` with a reason; nothing is reported granted.
- Not proven: that macOS attributes a helper's grant to your bundle on every machine (M02); mic/camera state in the
  CLI-only path (`unknown`). Details: `G12-DESIGN.md`.

## Not verified
Whether macOS attributes a spawned child's permission to the embedder or to the helper (design 19 test T1, must be run first); embedding in Xross itself (round 1 does not touch Xross); Windows and Linux hosts.
