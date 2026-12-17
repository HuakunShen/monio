# EmbeddedHostDemo: UI-less embedder sample (macOS)

A signed, windowless app (`LSUIElement`) that stands in for an embedder such as Xross (design 19 §3.1, step X2 / test T1).
It contains `monio-host`, `monio` and `monio-capture-helper` under `Contents/Helpers`, spawns the host itself as a child
(no `open`, no LaunchServices), connects as a client, and reports `host.describe` and `permissions.check(screen.read)`.
It never calls capture unless `OWNER_GRANTED=1` and permission already reads `granted`. It never triggers a prompt.

## Layout
- `Package.swift`: one executable product, `EmbeddedHostDemo`.
- `Sources/EmbeddedHostDemo/main.swift`: spawns `Helpers/monio-host --runtime-dir <base>/embed-<pid> --token-fd 3 --require-challenge --peer-requirement '<anchored>' --helper Helpers/monio-capture-helper` with the token on an inherited pipe. Its client is a small in-file implementation of the host framing and HMAC handshake. `MonioHostClient` cannot be used because it reads `host.token` from disk, which `--token-fd` never writes.
- `scripts/build-app.sh`: builds the Rust host and CLI, the Swift helper and the sample, assembles and signs the bundle. Everything goes under `BUILD_ROOT` (default `/Volumes/Portable2TB/build/monio-s02`).
- `scripts/run-t1.sh`: the T1 harness. Process tree, JSON answers, designated requirement, SIGTERM and kill -9 behaviour. With `OWNER_GRANTED=1` it also captures the `log show` TCC lines and makes one capture request, only if permission already reads `granted`.
- `EVIDENCE.md`: what was actually run, with outputs and the owner-only T1 state.

## Run
```
samples/embedded-host-macos/scripts/build-app.sh      # build + sign (identity via SIGN_IDENTITY)
samples/embedded-host-macos/scripts/run-t1.sh         # automated part of T1
OWNER_GRANTED=1 samples/embedded-host-macos/scripts/run-t1.sh   # after the owner grants Screen Recording by hand
```
The app runs under `$EMBED_TMP_BASE` (default `~/.xross-tmp`) as `embed-<pid>/` (0700) with logs `embed-<pid>.log` and `embed-<pid>.host.log`. SIGTERM or SIGINT stops the host child and removes the runtime dir.

## Not in this sample
- No `HostHandle`, no restart generations, no second-client refusal test (T1 scope in EVIDENCE.md).
- The anchored `--peer-requirement` is passed to the host; a second, differently signed client is not tested here.
- The host does not exit when its parent dies (see EVIDENCE.md, orphan finding). The sample kills the host on normal exit only.
