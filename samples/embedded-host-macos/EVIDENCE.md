# EVIDENCE: S02 embedded-host sample (design 19 X2 / T1)

Branch `feat/studio-s02`, worktree `/Volumes/Portable2TB/ExtDev/monio-worktrees/s02`, base `5effa9b`.
Build outputs: `/Volumes/Portable2TB/build/monio-s02/` (kept for the lead). Date 2026-12-18.
Run evidence: `/Volumes/Portable2TB/build/monio-s02/t1-20261218-002239/` (run 3, the valid run) and `t1-20261218-002100/` (run 1, superseded, see finding 1).

## Build (DONE)
- `cargo build --release -p monio-native-host -p monio-native-client --bin monio-host --bin monio` (CARGO_TARGET_DIR on the external volume): OK, cold 56 s, host 1.5 MB, CLI 6.8 MB.
- `swift build -c release --product monio-capture-helper` (repo `swift/` package): OK.
- `swift build -c release --product EmbeddedHostDemo` (this sample, tools 5.10): OK after one fix (`close` inside `Wire` resolved to the method; now `Darwin.close`).
- `scripts/build-app.sh`: OK. `plutil -lint` OK, `codesign --verify --strict` OK, "satisfies its Designated Requirement".

## Signing (DONE, real identity)
```
Identifier=one.monio.embedded-host-demo
CodeDirectory v=20500 size=552 flags=0x10000(runtime) hashes=10+3 location=embedded
Authority=Apple Development: Huakun Shen (97ARG4YFHU)
Authority=Apple Worldwide Developer Relations Certification Authority
Authority=Apple Root CA
TeamIdentifier=25MFJJYA8J
Runtime Version=13.0.0
$ codesign -d -r-
designated => identifier "one.monio.embedded-host-demo" and anchor apple generic and certificate leaf[subject.CN] = "Apple Development: Huakun Shen (97ARG4YFHU)" and certificate 1[field.1.2.840.113635.100.6.2.1] /* exists */
```
Helpers `monio-host`, `monio`, `monio-capture-helper` are each signed with the same identity (TeamIdentifier 25MFJJYA8J, own identifiers `monio-host`, `monio`, `monio-capture-helper`). Ad-hoc signing was not used.

## T1 automated part (run 3, DONE, REAL)
- Launched `Contents/MacOS/EmbeddedHostDemo` directly (no `open`). Process tree 3 s after launch:
  - app pid 23228, parent is the launching shell;
  - host child pid 23235 (ppid 23228): `Helpers/monio-host --runtime-dir ~/.xross-tmp/embed-23228 --token-fd 3 --require-challenge --peer-requirement 'anchor apple generic and identifier "one.monio.embedded-host-demo"' --helper .../monio-capture-helper`;
  - capture helper pid 23242 (ppid 23235 = host).
- Runtime dir `drwx------` owned by hk, created by the app.
- Token over fd 3: the host started, so the token arrived. No `host.token` file was written.
- Handshake (challenge + HMAC proofs, host proof verified) OK. The anchored peer requirement accepted the app's own connection.
- `host.describe` returned: protocol 0.1, registry 1, groups core/screen/audio-system available, `ui-act` available (simulated fixture only), `window` backendUnavailable, the rest notCompiledIn.
- `permissions.check(screen.read)` returned `{"state":"granted","evidence":"osQuery","canRequest":false,"owner":null}`. This happened with no owner action and no capture call. See finding 2.
- No capture was requested. No prompt was triggered (the app never calls a request API).
- SIGTERM to app pid 23228: app exit 0; host 23235 gone (`kill -0` fails); runtime dir removed. Logged `shutdown-begin` then `shutdown-done`, `runtimeDirRemoved: true`.
- kill -9 to the relaunched app (pid 23368): host 23370 SURVIVED as an orphan (ppid 1). Its helper exited when the host was stopped by the script. The orphan runtime dir stayed behind until the script removed it.

## Findings
1. Run 1 (`t1-20261218-002100`, superseded): the app had ignored SIGTERM with `signal(SIG_IGN)`. SIG_IGN is inherited across exec, so the host ignored SIGTERM and the app had to SIGKILL it after 5 s. Fixed in the sample with `posix_spawnattr_setsigdefault` (SIGTERM/SIGINT back to default in the child). Run 3 stops the host within the wait.
2. `permissions.check` says `granted` for `screen.read` before any owner action. This is NOT evidence that EmbeddedHostDemo holds Screen Recording. The host's preflight (`osQuery`) is attributed to whichever responsible process macOS picks. Here that is most likely the launching shell's app, which is the inference the design calls unproven. The sample cannot tell the two apart. The T1 owner steps below separate them.
3. Orphan (kill -9 of the embedder): the host survives, reparented to launchd. This is a real gap. Recommendation, not fixed here: the host must exit when its parent dies. Options: poll the inherited token pipe for EOF or HUP (the embedder keeps the write end open and closes it on death); or on macOS use `kqueue` `EVFILT_PROC`/`NOTE_EXIT` on `getppid()` recorded at start; plus a `getppid()` check in the main loop. Also the helper should exit on host exit (it does, via stdin EOF).
4. The host's `ready` log line says "(synthetic, simulated)" even when started with `--helper` (real capture). Misleading in embedded logs; not fixed here (host code is out of this lane).
5. `monio` CLI and `swift/MonioHostClient` both read `host.token` from the runtime dir (`client/src/lib.rs` `Client::connect`, `MonioHostClient.connect(runtimeDir:)`). They cannot connect to a host started with `--token-fd`. Embedders must use a token-taking connect. This sample uses its own client. Filed for the lead.

## T1 state (NOT RUN: owner step)
Not run by this worker. Automated run 3 covered only the process, handshake, describe and exit parts.

Not done, and why:
- Granting Screen Recording to `EmbeddedHostDemo.app` is an owner click in System Settings. This worker did not click, script or answer any permission dialog. It did not run `tccutil` and did not edit `TCC.db`.
- Capture through the helper (one request). Only `OWNER_GRANTED=1` does it, and only if permission already reads `granted`.
- Revoke test (revoked → `denied` with no prompt). Owner toggle required.
- Rebuild under the stable identity keeps the grant. Needs a second build after the owner grant.
- A second differently signed client being refused. Not built.

Owner steps, in this order:
1. Open System Settings → Privacy & Security → Screen Recording. Note whether `EmbeddedHostDemo` is listed and whether it is on. Also note what else is on. This shows what the `granted` above came from. Do not change anything yet.
2. Quit the terminal/app that launched the run if it is listed as having Screen Recording, or launch the run from a shell whose app has no Screen Recording (the discriminating test for finding 2).
3. Grant `EmbeddedHostDemo` by the usual manual toggle, then run:
   `OWNER_GRANTED=1 samples/embedded-host-macos/scripts/run-t1.sh`
   The run writes `tcc-log-show.txt` (TCC lines for the sample and host) and makes one capture request only if `permissions.check` reads `granted`.
4. Revoke test: toggle `EmbeddedHostDemo` off, run `scripts/run-t1.sh` again. Expected: `permissions.check` no longer says `granted`, and no prompt appeared. If it still says `granted`, the grant came from the launcher and the design's TCC claim is wrong.

Commands the lead runs afterwards: the two `run-t1.sh` runs above, then `codesign -d -r-` on the rebuilt bundle to confirm the designated requirement is unchanged after a rebuild.
