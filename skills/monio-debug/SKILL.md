---
name: monio-debug
description: Debug a user's own monio native host setup (monio-host sidecar, the monio CLI and MCP server, the Swift helpers, recording, trajectory, input hook and macOS permissions). Use when a user reports that a capture, record, click, MCP tool or permission does not work, or that a host process is left behind. Read-only checks first; every fix that needs the user's decision or a privacy/security setting is marked.
---

# monio debug skill (for a user's AI assistant)

You are helping a user debug their own monio native host setup. The user owns the machine. Work in this order:

1. Find the symptom in the index below and read its entry.
2. Run the entry's **confirm** command. These are read-only. Show the user the real output.
3. Apply the **fix** only if it is safe. If the entry has a marker, stop and ask the user first.

Markers:
- `[OWNER DECISION]` The fix changes a security setting, a grant, a policy, or needs the user's decision. Explain the trade-off and let the user choose. Do not change it yourself.
- `[NEVER AUTOMATE]` The fix involves a macOS permission dialog, System Settings grant, `tccutil`, or TCC.db. Never run `tccutil`, never edit TCC.db, never click or script a permission dialog, and never call `monio-permissions open`. Tell the user exactly which pane to open (System Settings > Privacy & Security > that permission) and which app to grant. Ask them to do it by hand, then re-run the confirm command.

Placeholders: `<repo>` is the monio checkout. `<build-dir>` is the Cargo target dir you built into. `<swift-build-dir>` is the SwiftPM scratch dir. `<runtime-dir>` is the host's `--runtime-dir`. Use a private directory for runtime and recording dirs (`mkdir -m 700`), never `/tmp`.

Ground rules: never print or paste the host token file, a recording's contents, window titles of windows the user did not approve, or typed text. The host stores typed text as a length only.

## Index

Host and client
- [A. Host is not running, or "connect ... No such file or directory"](#a-host-is-not-running-or-connect--no-such-file-or-directory)
- [B. `notCompiledIn` / `backendUnavailable` (group missing)](#b-notcompiledin--backendunavailable-group-missing)
- [C. `notGranted`, `consentNeeded`, `policy` (who fixes what)](#c-notgranted-consentneeded-policy-who-fixes-what)
- [D. Screen Recording, Microphone, Accessibility, Input Monitoring not granted](#d-macos-permissions-not-granted)
- [E. MCP tool missing from tools/list](#e-mcp-tool-missing-from-toolslist)
- [F. `hostRestarted`, `versionMismatch`, `unknownCapability`](#f-hostrestarted-versionmismatch-unknowncapability)
- [G. Orphan monio-host processes](#g-orphan-monio-host-processes)

Recording and trajectory
- [H. Recording refused: `indicatorMissing`](#h-recording-refused-indicatormissing)
- [I. Recording refused: `storageUnavailable`](#i-recording-refused-storageunavailable)
- [J. Recording refused: `limitAboveCeiling`, `alreadyRecording`](#j-recording-refused-limitaboveceiling-alreadyrecording)
- [K. `.partial` leftovers after a crash](#k-partial-leftovers-after-a-crash)
- [L. Recording failed: `writerFailed`](#l-recording-failed-writerfailed)
- [M. Trajectory export denied (default deny)](#m-trajectory-export-denied-default-deny)

UI, input and coordinates
- [N. Stale element token, `staleTarget`, `unknownElementToken`](#n-stale-element-token-staletarget-unknownelementtoken)
- [O. `secureField` refusal](#o-securefield-refusal)
- [P. `foregroundRequired` and `accessibilityNotGranted` for input](#p-foregroundrequired-and-accessibilitynotgranted-for-input)
- [Q. Background pixel click does not land](#q-background-pixel-click-does-not-land)
- [R. Coordinates: picker `--auto-select` and display regions](#r-coordinates-picker---auto-select-and-display-regions)
- [S. Input hook: `policyMissing`, escape chord, `secureInputActive`](#s-input-hook-policymissing-escape-chord-secureinputactive)

Batching
- [U. `batch.run` refused or a step failed: `tooManySteps`, `nestedBatch`, `notBatchable`, `batchResultTooLarge`](#u-batchrun-refused-or-a-step-failed)

Screen recording picture, cursor and zoom
- [Cursor, zoom, blur, synthetic picture, agent cursor modes](#screen-recording-cursor-and-zoom-troubleshooting)

Contributors
- [T. Host tests fail spuriously (build-order pitfall)](#t-host-tests-fail-spuriously-build-order-pitfall)
- [U. `permissions open` refused: "stdin is not a terminal"](#u-permissions-open-refused-stdin-is-not-a-terminal)

Also: [What is REAL and what is SIMULATED today](#what-is-real-and-what-is-simulated-today)

---

## A. Host is not running, or "connect ... No such file or directory"

- **Symptom.** `monio status` prints `connect: io: No such file or directory (os error 2)`.
- **Cause.** No host is listening on `<runtime-dir>/host.sock`. Right after a host is started in the background, the socket is not bound yet, so the first call can fail. A host that has exited also leaves no socket.
- **Confirm.**
  ```sh
  <build-dir>/debug/monio --runtime-dir <runtime-dir> status
  # ran (synthetic host, default build): {"hostEpoch":"002e33f7...","hostId":"002e33f7...","ok":true}
  # ran (no host, or socket not bound yet): connect: io: No such file or directory (os error 2)   exit 1
  ps -axo pid,ppid,command | grep '[m]onio-host'
  # ran: lists one line per running host; empty if none
  ```
- **Fix.** Start the host (see [Starting a host](#starting-a-host)), wait for its `ready` line in its log, then call `status` again. If the host exited, read its log (its last lines show why).
- **Marker.** None.

### Starting a host

Synthetic host for testing (no capture, no permission needed):
```sh
<build-dir>/debug/monio-host --runtime-dir <runtime-dir> --synthetic --approve all --grant screen.read
# ran: stderr "monio-host ready socket=<runtime-dir>/host.sock (synthetic, simulated)"
```
Real macOS host (documented in native/EMBEDDING.md and native/README.md; not run here, needs the helper built and Screen Recording granted to the launching app):
```sh
<build-dir>/debug/monio-host --runtime-dir <runtime-dir> --helper <path-to-monio-capture-helper> --approve "<App name>" --grant screen.read
# not run here
```
Usage line printed by the binary (ran): `monio-host --runtime-dir DIR --synthetic [--approve none|all|Apps] [--grant caps]`. For every flag, read `native/host/src/main.rs` (its header comment lists them).

## B. `notCompiledIn` / `backendUnavailable` (group missing)

- **Symptom.** A tool or RPC answers `unsupported` with reason `notCompiledIn` (the group is not in this build) or `backendUnavailable` (compiled in, but the host has no provider for it, e.g. it was started without `--synthetic`, `--helper` or `--window-helper`).
- **Cause.** Groups are compiled in by Cargo feature. Each group's state is reported by the host: `available`, `backendUnavailable` or `notCompiledIn`. Trimmed builds (profiles) remove groups on purpose.
- **Confirm.** Ask the running host through MCP's `monio_describe` tool (the `monio describe` subcommand does not exist; `describe` is an RPC and an MCP tool, not a CLI verb):
  ```sh
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"debug","version":"0"}}}' '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"monio_describe","arguments":{}}}' | <build-dir>/debug/monio --runtime-dir <runtime-dir> mcp | tail -1
  # ran (synthetic host, default build): result text JSON with "build":{"registry":1,"version":"0.0.1"},
  #   "groups":[{"id":"core","risk":"read","state":"available"}, ...]; capabilities[].compiled is false for
  #   audio-mic, camera, input-observe, trajectory, record, input-hook, input-inject, display in that build.
  ```
  Read `groups[].state` and `capabilities[].compiled`.
- **Fix.** `notCompiledIn`: the group is not in this build. Rebuild with its Cargo feature. The feature keys are the `cargo_feature = "..."` lines in `native/capabilities.toml`: audio, input-control, ui-tree, window, record (off by default), trajectory, input-hook, input-inject, display (off by default). `backendUnavailable`: start the host with the provider the group needs (see the start commands above). Do not add a grant to fix either one; a grant does not compile code in.
- **Marker.** None for a rebuild. Starting a helper that does the real capture is `[NEVER AUTOMATE]` for its permission step (see D).

## C. `notGranted`, `consentNeeded`, `policy` (who fixes what)

Each denied capability has one reason. The reason tells you who must act.

| Reason | Meaning | Who fixes it |
|---|---|---|
| `notGranted` | The host was not started with `--grant <capability>`. Policy, not an OS prompt. | Host operator: restart the host with the grant. `[OWNER DECISION]` (it widens what a client may do). |
| `consentNeeded` | The macOS permission (Screen Recording, Accessibility, Input Monitoring, Microphone) is missing. The host never prompts. | The user, by hand in System Settings. `[NEVER AUTOMATE]` |
| `policy` | The host owner's policy file denies it (for example, keys not allowed, or grab not allowed). | Host owner edits the policy. `[OWNER DECISION]` |
| `notCompiledIn`, `backendUnavailable` | See B. | Rebuild or restart with a provider. |

- **Symptom.** `session.open` reports `deniedReasons` for a capability, or a tool answers `consentNeeded` with a `nextAction` of `openSettings`.
- **Confirm.**
  ```sh
  <build-dir>/debug/monio --runtime-dir <runtime-dir> permissions screen.read
  # ran (synthetic host started with --grant screen.read): {"canRequest":false,"capability":"screen.read","evidence":"simulated","nextActions":[],"owner":null,"state":"granted","supported":true}
  <build-dir>/debug/monio --runtime-dir <runtime-dir> permissions input.control
  # ran (synthetic host, not granted): {"canRequest":true,"capability":"input.control","evidence":"simulated","nextActions":["openSettings"],"owner":null,"state":"unknown","supported":true}
  ```
  `evidence: "simulated"` means the answer comes from a test provider, not from macOS. Do not report a simulated answer as a real one.
- **Fix.** Follow the table. Never add `--grant` for a capability the user did not ask for.

## D. macOS permissions not granted

- **Symptom.** Capture returns black or no frames, recording refuses with `screenRecordingNotGranted` or `microphoneNotGranted`, input returns `accessibilityNotGranted`, or the hook reports missing Input Monitoring.
- **Cause.** macOS has not granted that permission to the process responsible for the host or helper (macOS attributes it to the launching app, e.g. Terminal, an IDE, or the embedding app).
- **Confirm (read-only, never prompts).** First ask the host which process holds which grant (G12 report; `heldBy.responsibleBundleId` is the app to enable, inferred):
  ```sh
  <build-dir>/debug/monio --runtime-dir <runtime-dir> permissions guide
  # without --runtime-dir it reads the terminal's own grants (preflight only); mic/camera show "unknown" there.
  # ran 2026-12-18 (local, REAL preflight on a Mac): screenRecording granted, accessibility granted, inputMonitoring granted (osQuery)
  ```
  Or use the Swift permissions CLI built from this repo:
  ```sh
  cd <repo>/swift && swift build -c debug --product monio-permissions --scratch-path <swift-build-dir>
  <swift-build-dir>/debug/monio-permissions status --json
  # ran (build complete; output on the machine where this was run): {"grantedCount" : 3, "permissions" : [ {"isAddedByHand" : true, "permission" : "screenRecording", "state" : "granted", ...}, ... ], "summary" : "3 of 8 permissions allowed", "totalCount" : 8}
  # states seen: granted, notDetermined, couldNotCheck, unknown. "couldNotCheck" for fullDiskAccess is normal and not needed here.
  ```
  Read the `state` of `screenRecording`, `microphone`, `accessibility` and `inputMonitoring`.
- **Fix.** `[NEVER AUTOMATE]` Tell the user: open System Settings > Privacy & Security > (Screen Recording | Microphone | Accessibility | Input Monitoring), enable the app that launches the host or helper (for a host started from Terminal, that is Terminal), then restart that app and the host. Do not run `monio-permissions open`, `tccutil`, or any TCC.db command. Re-run the confirm command after the user says it is done.
- **Marker.** `[NEVER AUTOMATE]`

## E. MCP tool missing from tools/list

- **Symptom.** The MCP client does not see a tool such as `monio_click`, `monio_get_window_state` or `monio_record_start`.
- **Cause.** The MCP server (`monio mcp`) serves only the tools named in `--tools`, plus the default read-only set. Compiled-but-off tools (the `input-control` tools) are never served unless named. Input hook and input inject are never MCP tools, in any build, by design.
- **Confirm.**
  ```sh
  printf '%s\n' '{"jsonrpc":"2.0","id":1,"method":"initialize","params":{"protocolVersion":"2024-11-05","capabilities":{},"clientInfo":{"name":"debug","version":"0"}}}' '{"jsonrpc":"2.0","method":"notifications/initialized"}' '{"jsonrpc":"2.0","id":2,"method":"tools/list"}' | <build-dir>/debug/monio --runtime-dir <runtime-dir> mcp | tail -1 | grep -o '"name":"monio_[a-z_]*"' | sort -u
  # ran (synthetic host, default): "name":"monio_describe" "name":"monio_get_window_state" "name":"monio_list_targets" "name":"monio_list_windows" "name":"monio_read_frame"
  <build-dir>/debug/monio --runtime-dir <runtime-dir> mcp --tools nosuchtool
  # ran: stderr "tools: unknown tool nosuchtool; this build has: monio_describe, monio_list_targets, monio_read_frame, monio_list_windows, monio_get_window_state, monio_click, monio_type_text, monio_press_key, monio_scroll, monio_drag, monio_set_value"  (exit non-zero)
  ```
- **Fix.** Start the MCP server with the tools you need: `monio mcp --tools monio_list_targets,monio_describe`. An unknown name fails at startup and lists what this build has, so a typo is caught. `[OWNER DECISION]` Enabling `monio_click`, `monio_type_text`, `monio_press_key`, `monio_scroll`, `monio_drag` or `monio_set_value` lets an agent act on the user's windows. Ask the user first. Input hook and inject: not available over MCP; use the embedder's RPC.
- **Marker.** `[OWNER DECISION]` when adding input tools.

## F. `hostRestarted`, `versionMismatch`, `unknownCapability`

- **Symptom.**
  - `hostRestarted`: the call fails with `stopped` and reason `hostRestarted`, or every MCP tool answers `{"code":"stopped","reason":"hostRestarted"}`.
  - `versionMismatch`: `unsupported` with reason `versionMismatch`.
  - `unknownCapability`: `session.open` denies a capability with that reason.
- **Cause.** A host restart is a new process with a new socket, host id and token. A client pinned to the old host id is refused on purpose. An MCP process keeps refusing until it is restarted, and never opens a session on the new host with its old tool selection. A version mismatch means client and host protocol or build differ. An unknown capability name is a typo in `--grant` or a capability the build does not have.
- **Confirm.**
  ```sh
  <build-dir>/debug/monio --runtime-dir <runtime-dir> status
  # ran: {"hostEpoch":"...","hostId":"...","ok":true}; compare hostId with the one your client recorded
  printf '%s\n' ... '{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"monio_describe","arguments":{}}}' | <build-dir>/debug/monio --runtime-dir <runtime-dir> mcp | tail -1
  # ran: the "build":{"registry":1,"version":"0.0.1"} field gives the registry and build version of the host behind this MCP process
  grep -n '^\[group' <repo>/native/capabilities.toml   # not run here as a command; the same pattern ran through rg and listed [group.core], [group.screen], [group.audio-system], ... Use the capability ids from the same file for --grant.
  ```
- **Fix.** `hostRestarted`: reconnect the client (open a new session). For MCP, restart the `monio mcp` process; it never switches host on its own. `versionMismatch`: run a client and host from the same build. `unknownCapability`: correct the `--grant` name using the registry.
- **Marker.** A `--grant` change is `[OWNER DECISION]` (it widens what clients may do).

## G. Orphan monio-host processes

- **Symptom.** The user quits the app that started the host, but a `monio-host` process keeps running. Or many hosts are left after tests.
- **Cause.** A host started with `--token-fd` (by an embedder) watches its parent and exits when the parent dies, polled every 500 ms (`native/host/src/parent_watch.rs`). `--no-parent-watch` turns that off. `--exit-when-parent-dies` is the flag that makes a host follow its parent (read `native/host/src/main.rs` for when it applies). Earlier test runs left orphan hosts behind; they were found and killed by pid, and the host now handles SIGTERM.
- **Confirm.** Find the hosts for one runtime dir (read-only):
  ```sh
  ps -axo pid,ppid,command | grep '[m]onio-host' | grep -- '--runtime-dir <runtime-dir>'
  # ran (one synthetic host): 10509 10504 <build-dir>/debug/monio-host --runtime-dir <runtime-dir> --synthetic --approve all --grant screen.read
  ```
  A process whose parent (`ppid`) is 1 and whose runtime dir is one you do not use any more is an orphan candidate.
- **Fix.** Stop only the pid you identified, with SIGTERM. The host handles SIGTERM and SIGINT: it finalizes recordings, removes its lock, socket and token, and exits 0.
  ```sh
  kill -TERM <pid>
  # ran: host log "monio-host: signal received; shutting down"; exit status 0; the process is gone
  ```
  Do not use `kill -9` (it skips the cleanup, and leaves `.partial` files, see K). Do not kill a process whose command line you did not check.
- **Marker.** None. The process must belong to the user; confirm the runtime dir first.

## H. Recording refused: `indicatorMissing`

- **Symptom.** `record.start` is refused with `indicatorMissing` ("no recording indicator installed").
- **Cause.** Recording needs a recording indicator, so the user always knows a recording runs (`host/src/record.rs` refuses start when none is installed). The host was started without one.
- **Confirm.**
  ```sh
  ps -axo command | grep '[m]onio-host' | grep -- '--record'
  # not run here (no recording host started on this machine). The record flags are listed in native/host/src/main.rs (for example --record-indicator, --record-helper, --recordings-dir).
  ```
- **Fix.** Start the host with the indicator the record flags in `native/host/src/main.rs` describe. Do not try to remove the check.
- **Marker.** `[OWNER DECISION]` The indicator is the privacy control. Ask the user which indicator to use.

## I. Recording refused: `storageUnavailable`

- **Symptom.** `record.start` or a trajectory start is refused with `storageUnavailable`, or the message says the recordings directory is not private, or is in use by another host.
- **Cause.** The recordings directory must be a plain directory, owned by the current user, mode 0700, and not a symlink. A second host holding the lock on the same directory is also refused.
- **Confirm.**
  ```sh
  stat -f '%Sp %Su %N' <recordings-dir>
  # ran on a test dir made with mkdir -m 700: drwx------ hk /path   (the owner is the user, so the mode must be drwx------)
  test -L <recordings-dir> && echo symlink || echo not-symlink
  # ran: not-symlink
  ```
- **Fix.** Make the directory: `mkdir -m 700 <recordings-dir>` if it does not exist, or `chmod 700 <recordings-dir>` if it is the user's own. If it is a symlink, point the host at the real directory. If another host holds it, stop that host (see G) before starting a new one.
- **Marker.** None for the directory fix. Changing where recordings are stored is the user's decision.

## J. Recording refused: `limitAboveCeiling`, `alreadyRecording`

- **Symptom.** `limitAboveCeiling`: the requested maximum duration or bytes is above the host's ceiling. `alreadyRecording`: a recording is already running on this host (the host allows one at a time by default).
- **Cause.** The host owner sets the ceilings. The request asked for more. The host allows one running recording by default (`max_concurrent` = 1 in `core/src/record.rs`); a second start is refused, not queued.
- **Confirm.** Check the running hosts and their options:
  ```sh
  ps -axo command | grep '[m]onio-host' | grep -- '--record'
  # not run here (no recording host). Compare the requested maxSeconds / maxBytes with the ceiling flags in native/host/src/main.rs (--record-max-seconds, --record-max-bytes).
  ```
- **Fix.** `limitAboveCeiling`: request a shorter or smaller recording. Raising the ceiling is the owner's decision. `alreadyRecording`: stop the running recording first, through the client that started it. Do not kill the host to clear it.
- **Marker.** `[OWNER DECISION]` only when raising a ceiling.

## K. `.partial` leftovers after a crash

- **Symptom.** A recording folder ends in `.partial` after the host or the app crashed. The user asks why it is not a finished recording.
- **Cause.** Recordings are written to `<id>.partial` and renamed to `<id>.rec` only on a clean finish. After a crash the `.partial` is left as is. It is never deleted or renamed automatically. A fragmented mp4 (1 s fragments) keeps almost all footage: the last 2 to 4 s (per the project's notes) may be lost. A recording shorter than about 1 to 2 s may leave nothing usable. Trajectories follow the same rule (`<id>.partial`, never auto-deleted or exported).
- **Confirm.**
  ```sh
  find <recordings-dir> -maxdepth 1 -name '*.partial'
  # ran on an empty test dir: no output, exit 0
  ```
- **Fix.** Tell the user the file is still there and is recoverable. Try to play the `video.mp4` inside it (`ffprobe -v error -show_entries format=duration -of compact <path>`). Do not delete it. Keeping or deleting it is the user's decision.
- **Marker.** `[OWNER DECISION]` for any delete or rename of a recording.

## L. Recording failed: `writerFailed`

- **Symptom.** The recording ends with a failure. Its `manifest.json` gives reason `writerFailed`.
- **Cause.** The movie writer failed, for example AVFoundation error -16341 at finalize. An earlier build failed in about 2 to 10 percent of runs past about 1 s with fragmented mp4. The cause was B-frame reordering with fragments, and the fix keeps reordering off when fragments are on (`swift/Sources/MonioRecorder/MovieWriter.swift`). If you see it on a current build, the footage is kept as `.partial` with the reason in the manifest.
- **Confirm.**
  ```sh
  grep -r '"writerFailed"' <recordings-dir> 2>/dev/null
  # not run here (no failed recording on this machine). Prints the manifest file that has the reason.
  ```
- **Fix.** Keep the `.partial` (see K), report the build version (`monio_describe` build field), and file the reproduction. Do not retry in a loop.
- **Marker.** None.

## M. Trajectory export denied (default deny)

- **Symptom.** Exporting an agent trajectory is refused, or the user cannot find the trajectory text. Typed text shows only as a length.
- **Cause.** Trajectory export needs both the `artifact.export` capability and the host owner's export policy returning allow. With no policy, export is denied, and a crashing policy is also a deny. Typed text and `set_value` values are stored as their length only, by design (`host/src/trajectory.rs` header, `core/src/trajectory.rs`). A secure field is never recorded.
- **Confirm.** Export is not an MCP tool. The default tools list shows none (see E). Check the embedder's export policy in its own code.
- **Fix.** Do not change the policy to allow export by default. If the user needs an export, the embedder adds an explicit, user-confirmed policy.
- **Marker.** `[OWNER DECISION]` (privacy).

## N. Stale element token, `staleTarget`, `unknownElementToken`

- **Symptom.** A click, type or read with an element token fails with `staleTarget` (reason `staleElementToken`) or `notFound` (reason `unknownElementToken`).
- **Cause.** Element tokens belong to one snapshot. A new snapshot of the same window replaces the old one, and its tokens go stale. A token from another session, or a malformed one, is unknown. A closed or changed window is also stale.
- **Confirm.** Read the window again through MCP (`monio_get_window_state` with the `target` from `monio_list_targets`):
  ```sh
  # not run here with a real target: the synthetic host's targets are FixtureOne / FixtureTwo; use tools/call with name monio_get_window_state and {"target":"<target-id>"} from `monio --runtime-dir <runtime-dir> targets`.
  ```
- **Fix.** Take a new snapshot and use the new token. Do not reuse tokens from an earlier read.
- **Marker.** None.

## O. `secureField` refusal

- **Symptom.** Typing into a password field is refused with `notAuthorized` and reason `secureField`.
- **Cause.** By design. Secure text fields are never read and never typed into by monio, and their values are stripped from the tree.
- **Confirm.** None needed; this is intended.
- **Fix.** Ask the user to type into the field themselves. Do not work around the refusal (for example by typing through a different element).
- **Marker.** None.

## P. `foregroundRequired` and `accessibilityNotGranted` for input

- **Symptom.** An input action is refused with `notAuthorized` and reason `foregroundRequired` (the window is not on screen, so background delivery cannot land), or `consentNeeded` with reason `accessibilityNotGranted`.
- **Cause.** Background input needs the window on screen, and Accessibility to post events. Foreground delivery (`allowForeground`) raises the window and moves the owner's pointer, so it needs the separate `input.control.foreground` grant.
- **Confirm.** The Accessibility state is in `permissions` (see D). The window state comes from `monio_list_windows` (`onScreen`).
- **Fix.** `accessibilityNotGranted`: `[NEVER AUTOMATE]`, the user grants Accessibility by hand, then retries. `foregroundRequired`: either bring the window on screen by hand, or ask the user whether the agent may take the pointer. Do not add the foreground grant without the user's yes.
- **Marker.** `[OWNER DECISION]` for foreground. `[NEVER AUTOMATE]` for the Accessibility grant.

## Q. Background pixel click does not land

- **Symptom.** A click by pixel coordinates into an inactive AppKit window does nothing. A click by element token works.
- **Cause.** Known limitation. A pixel event posted to a process (`CGEventPostToPid`) did not land in an inactive AppKit window in the real test. The result is reported as `delivery.mode: pid-event` with `effect: unverifiable`. Element-token actions (`ax`) and typed values read back as `confirmed` in the real test.
- **Confirm.** Read the `delivery` field of the action result. `effect: unverifiable` means the host could not confirm it.
- **Fix.** Use element tokens (see N). Landing pixel clicks on inactive AppKit windows needs a different route or the foreground fallback, which moves the pointer. That is `[OWNER DECISION]`.
- **Marker.** `[OWNER DECISION]`

## R. Coordinates: picker `--auto-select` and display regions

- **Symptom.** A region picked with `--auto-select` comes out at the wrong height (vertically mirrored), or a display region crop is off.
- **Cause.** Two different coordinate systems:
  - Picker `--auto-select x,y,w,h` uses AppKit global points, bottom-left origin (pinned in the Studio progress record). Example seen in that record: `--auto-select 100,100,300,200` gave a crop whose labels read y=2800 to 3000, because y counts up from the bottom of the display.
  - Display capture `region` (`monio_screenshot_display`) is whole pixels local to the display, top-left origin, y down. A display left of the primary has its own region starting at (0, 0).
- **Confirm.** `monio_list_displays` (MCP, only in a build with the `display` group and only when named in `--tools`) returns each display's frame in global points and its pixel size. Compare the two. The display helper's protocol is in `swift/Sources/MonioDisplayHelper/README.md`. `# not run here` (display group is off in the default build).
- **Fix.** For the picker, pass bottom-left global points. For display regions, convert from top-left pixels of that display. Verify by saving the crop and looking at it.
- **Marker.** None.

## S. Input hook: `policyMissing`, escape chord, `secureInputActive`

- **Symptom.**
  - `policyMissing` (`backendUnavailable` plus reason `policyMissing`): the hook or inject group has no policy file.
  - The hook stops when the user presses a key combination (Ctrl+Opt+Cmd+Esc by default).
  - Key events are missing while a password prompt is up.
- **Cause.** The hook and inject groups need a host-owner policy (`--input-hook-policy FILE`, owner-owned regular file, not group or world writable, at most 64 KiB). The escape chord (two or more modifiers plus Esc or an F-key) always ends the hook; it is never delivered. While macOS secure event input is on, key events are suppressed and counted, never blocked (`secureInputActive`).
- **Confirm.**
  ```sh
  stat -f '%Sp %Su %N' <policy-file>
  # not run here (no policy file on this machine). Expect owner = current user and mode without group/world write bits (for example -rw-------).
  ```
  Use the `secureInputActive` field of the hook state (`inputhook.poll` / `state`, RPC only, not MCP).
- **Fix.** `policyMissing`: the host owner writes the policy (`native/README.md` "Input hook and inject" has the JSON and the owner-only commands). `[OWNER DECISION]`. The escape chord is intended; tell the user the combination. `secureInputActive`: nothing to fix; wait for the secure prompt to close.
- **Marker.** `[OWNER DECISION]` for any policy change. Owner-run commands with Input Monitoring and Accessibility grants are `[NEVER AUTOMATE]`.

## T. Host tests fail spuriously (build-order pitfall)

- **Symptom.** Host tests (for example the describe or s04 layer tests) fail only after a build with different features, or after `cargo test` in another target dir.
- **Cause.** Host tests run whichever `monio` CLI sits beside `monio-host` in the target dir. A default build and a featured build in one target dir overwrite each other's binaries.
- **Confirm.**
  ```sh
  ls -l <build-dir>/debug/monio <build-dir>/debug/monio-host
  # ran: both files present in one target dir; their timestamps show the last build that wrote them
  ```
- **Fix.** Give each feature set its own `CARGO_TARGET_DIR` (for example `<build-dir>-default` and `<build-dir>-featured`), and rebuild both with `cargo build --workspace --bins`. Keep target dirs off the system disk, as the repo's rules require.
- **Marker.** None.

---

## U. `permissions open` refused: "stdin is not a terminal"

- **Symptom.** `monio permissions open screenRecording` exits 2 with `permissions open: refused: stdin is not a terminal` or `MONIO_VIA_MCP or MONIO_VIA_HOST is set`.
- **Cause.** By design: the command only opens a System Settings pane for a person typing in a terminal. An AI assistant's shell, an MCP server, a host-spawned process or a pipe has no TTY on stdin, and embedders set `MONIO_VIA_HOST`.
- **Confirm (read-only).**
  ```sh
  <build-dir>/debug/monio permissions open screenRecording </dev/null; echo "exit=$?"
  # ran 2026-12-18: permissions open: refused: stdin is not a terminal; a person must run this command themselves / exit=2
  ```
- **Fix.** `[NEVER AUTOMATE]` Do not work around it (no `script`, `expect`, unsetting the variable on the user's behalf). Give the user the pane name from `monio permissions guide` and let them run `monio permissions open <pane>` in their own terminal, or open System Settings > Privacy & Security themselves.
- **Marker.** `[NEVER AUTOMATE]`

---

## V. `batch.run` refused or a step failed

- **Symptom.** `batch.run` (or MCP `monio_batch`, CLI `monio batch FILE`) fails as a whole with `resourceLimit` + `tooManySteps` or `badRequest`, or one step reports `nestedBatch`, `notBatchable`, `batchResultTooLarge`, or the same error the call gives alone (for example `notAuthorized` / `notGranted`).
- **Cause.** The host ceiling is 32 steps (a lower `maxSteps` only narrows it). A batch cannot contain a batch, nor `host.hello`, `host.challenge` or `session.stop`. Results over 64 KiB end the batch. A step is authorised exactly as a single call with the session's own grants; a batch never adds a grant, and over MCP the session only holds the grants of the tools named in `--tools`.
- **Confirm.** Read-only: `monio --runtime-dir <runtime-dir> batch <file.json>` with a file of only `host.health` steps, and check `host.describe` lists `batch.run` in `methods`. The first failing step's `error.reason` names the cause.
- **Fix.** Split the batch, remove nested batches, or fix the grant the failing step names (see C). Do not expect a batch to work around a refusal.
- **Marker.** None.

## What is REAL and what is SIMULATED today

Taken from `native/STUDIO-PROGRESS.md` (2026-12-18 record). Do not overstate these to the user.

- REAL on the author's Mac: a host child process; the AppKit overlay panels; the signed ad-hoc bundle (embedded sample); live window screenshots through the Studio app; Swift and Rust host handles starting, restarting and crash-detecting a real `monio-host`; the `MonioStudio` UI; the Swift `AVAssetWriter` recorder on synthetic frames; the record helper and encode on synthetic frames; the editor export of synthetic recordings; the window list and UI tree helpers run once on a fixture window; background input by element token on a fixture window (click, type through AX value, set value).
- SIMULATED: capture frames in most tests (synthetic provider); the display group; the input-hook and inject provider in tests; the record helper source in its unit tests (fake sample buffers).
- NOT VERIFIED: real ScreenCaptureKit region capture from real screens; recordings from real screens; multi-display; high-DPI hardware; T1 attribution (which app macOS charges a grant to); macOS 14 to 25; sleep and wake; Intel; long recordings; microphone-only capture on real hardware; the embedding app's import path.
- NOT DONE: Windows and Linux providers (the Linux `x11` backend is a placeholder); raw or zero-copy frames; pixel background click on inactive AppKit windows (see Q); the foreground fallback (not run).

If a result in the user's setup is not in the REAL list, say it is not verified and show what would verify it.

## What to report back

Give the user: the symptom you matched, the confirm output you saw (paste the real lines), the cause in one sentence, what you did or what they must do by hand, and whether anything is still unverified. Do not claim a permission is granted unless `permissions` or `monio-permissions status --json` shows it on a real host.

## Screen recording: cursor and zoom troubleshooting

Recordings are `<id>.rec/` folders with `manifest.json`, `video.mp4` and, for the `separate` and `both` cursor modes, `pointer.json`. The confirm commands below only read those files. `<rec>` is the recording folder.

Cursor modes: `embedded` (default for RPC and MCP) keeps the cursor in the video pixels. `separate` (Studio default) records a clean video and a pointer track, and the cursor is drawn at export. `both` keeps the cursor in the video and also records the track for auto zoom.

Zoom edits: a zoom you change by hand (start, end, scale, focus) becomes `manual`. "Generate from clicks" skips any generated zoom that overlaps a manual one, so it does not stack a new zoom over an edited one. Use "Remove automatic zooms" to clear only the generated ones.

### The recording shows generated frames, not the screen
- Symptom: a finished recording shows a moving gradient and a tone instead of the screen, or MonioStudio's Record page is badged SIMULATED.
- Cause: the host runs a synthetic recorder. `monio-host` records the real screen only with `--record-provider real`; `--record-helper` alone or `--record-provider synthetic` generates frames. MonioStudio always starts it that way today.
- Confirm: `ps -axo command | grep '[m]onio-host'` shows the record flags, and `host.describe` reports the record provider and `simulated`.
- Fix: in MonioStudio there is none yet. With your own host, start it with `--record-provider real --record-helper <ABS> --recordings-dir <ABS>` and an indicator (from the command line only `--record-indicator stderr`, debug builds only). `[OWNER DECISION]` A real recording captures the user's screen.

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

### The exported video is blurry, especially when zoomed
- Symptom: text looks soft in the export on a Retina display.
- Cause: the take was captured at one pixel per point. A `cursor: "separate"` recording now defaults to the screen's own pixels; other modes, or an explicit `pixelScale`, keep what was asked.
- Confirm: `ffprobe -v error -show_entries stream=width,height -of compact <rec>/video.mp4` and compare with the window or display size in points.
- Fix: record again with `cursor: "separate"` and no `pixelScale`. An existing take cannot gain detail.

### No cursor in a recording an agent made
- Symptom: an agent clicked through an app while recording, but the exported video shows no cursor, or the cursor sits still while things change.
- Cause: the recording was started without `pointer: "virtual"` (the track then follows the REAL mouse, which an agent working in the background never moves), or the agent's calls went to a window other than the recorded one, or the calls came from another MCP session than the one that started the recording.
- Confirm: while it runs, `monio_record_state {recordingId}` shows `pointer` (`virtual` or `sampled`). Each click or move result the agent got has `track`. `written` means it reached the track; `otherTarget`, `outsideTarget`, `noGeometry` or no `track` key say why not. Then `/usr/bin/python3 -I -c 'import json,sys; d=json.load(open(sys.argv[1])); print("samples:", len(d.get("samples") or []), "clicks:", len(d.get("clicks") or []))' <rec>/pointer.json`.
- Fix: start the recording from the same MCP server with `monio_record_start {target, cursor: "separate", pointer: "virtual"}` and act on the recorded window. A recording without a virtual track cannot gain one afterwards.

### Foreground cursor mode refused
- Symptom: a call with `cursorMode: "foreground"` fails with `notAuthorized` + `notGranted`, `unsupported` + `foregroundModeUnsupported`, or stops with `conflict` + `targetNotFrontmost`.
- Cause: `notGranted`: foreground needs both the host operator's `--grant input.control.foreground` and an MCP server started with `--allow-foreground`. `foregroundModeUnsupported`: the input provider has no foreground mode (only the macOS input helper and the test provider have it). `targetNotFrontmost`: another window (a dialog, a notification, another app) was frontmost under the point or took focus, so the helper stopped before sending a button, wheel or key event.
- Confirm: read the refusal's `reason`, which names the case. `ps -axo command | grep '[m]onio'` shows whether the running host's `--grant` lists `input.control.foreground` and the MCP server has `--allow-foreground`.
- Fix: `notGranted`: ask the user whether the agent may take the real pointer, then add the grant and the flag. Or use `cursorMode: "virtual"` with a `pointer: "virtual"` recording, which never moves the real pointer. `targetNotFrontmost`: close or move the covering window, then retry; never retry in a loop while the user is working.
- Marker: `[OWNER DECISION]` for granting foreground.
