# Windows merge I-1 (2026-12-18): origin/feat/native-windows into feat/native-host

Branch `feat/win-merge`, merge base `56a10e6`. Rule applied: macOS behaviour and every existing macOS test unchanged; the Windows side adapts.

## Conflicts and resolutions
| File | Resolution |
|---|---|
| `native/Cargo.toml` | members = native-host list + `windows` |
| `native/Cargo.lock` | regenerated from the native-host side by cargo |
| `native/client/Cargo.toml` | kept all native-host features/examples; added `win-test-transport`, the `cfg(windows)` `windows` dependency and the `monio-native-host` dev-dependency; `libc` moved to `cfg(unix)` |
| `native/host/Cargo.toml` | merged the two `[features]` tables; `win-test-transport` kept (off by default) |
| `native/client/src/lib.rs` | kept `handle`, `inputhook`, `mcp` modules and added the Windows `transport` module |
| `native/core/src/{lib,capture,audio}.rs` | native-host side (the `audio` feature gate and host-scoped ids); Windows branch had the ungated older version |
| `native/host/src/lib.rs` | union of modules; `HostOptions` and `pub mod transport` exported |
| `native/host/src/server.rs` | native-host body kept; Windows transport seam (`prepare_endpoint`, `bind_listener`, `Stream`, `admit`) used; `serve_data` rebuilt from the native-host version with the Windows data-channel refusal in front (`data_channel_disabled_on_windows`, also in `audio.dataChannel`); test-module `Shared` initializer gained the new native-host fields |
| `native/host/src/helper.rs` | native-host side (audio feature gates) |
| `native/host/src/main.rs` | native-host side; `--token-fd`, `--approval-cmd`, signals and parent watch gated `cfg(unix)`; on Windows the binary runs the C-04 privilege check (`win_priv`, ported with its test) and then exits 1 (disabled until W-S5b), done with `cfg!(windows)` so the rest stays compiled |
| `native/host/src/parent_watch.rs` | `current_ppid` returns 0 on non-unix (no libc) |
| `native/host/tests/{cli,audio}.rs` | cli: native-host `hostguard` module + `cfg(unix)`; audio: Windows `Stream`/`connect_raw` types, native-host `cfg(feature = "audio")` kept |
| Swift: `Package.swift`, `MonioHostClient`, `HostWindowSource`, `TestSources`, `HubTests`, `App.swift`, `native/scripts/build-sample-app.sh`, `DESIGN-obs-bridge.md` | native-host side. The Windows branch carried older copies of the same media commits (add/add); the native-host copies are newer. `OBSClientTests` merged without conflict |

## The one real API clash: `start_with`
native-host `start_with(cfg, provider, DesktopBackends)` (macOS, used by `monio-host`) vs Windows `start_with(cfg, provider, HostOptions)`. Kept the macOS signature. The Windows API became `start_with_options(cfg, provider, HostOptions)` (empty options map to `DesktopBackends::default()`). `host/tests/options.rs` now calls `start_with_options`. `HostOptions` stays `#[non_exhaustive]` with its compile_fail doctest.

## Windows-only (all behind `cfg(windows)`, `cfg(not(unix))` or the crate feature `win-test-transport`)
`host/src/transport/{windows,windows_wire,stub}`, `host/tests/{win_seam,win_ws1b}.rs`, `client/tests/win_seam.rs`, `native/windows` crate (`monio-native-windows`, all features empty, `native/scripts/win-feature-gate.py`), `win_priv` in `main.rs`. Added in this merge: `#![cfg(unix)]` on 21 macOS-written integration tests in `native/host/tests` (they use Unix sockets or `libc`).

## What was compile-checked
On the Mac, target `x86_64-pc-windows-msvc` (installed): `cargo check` and `cargo clippy -D warnings` of `monio-native-host`, `monio-native-client`, `monio-native-windows` with `--all-targets`; also host with `win-test-transport` and host `--no-default-features --lib`. All clean. No linking, no Windows test run. NOT checked: other crates (`core`, `record-manifest`) for Windows; the Windows feature-gate script; features `record`, `trajectory`, `display`, `input-hook`, `input-inject` on Windows.

## Run on rog16 (owner)
```
cd native
cargo test -p monio-native-host --lib
cargo test -p monio-native-host --test win_seam --test win_ws1b --features win-test-transport
cargo test -p monio-native-client --test win_seam
cargo clippy -p monio-native-host -p monio-native-client -p monio-native-windows --all-targets -- -D warnings
python native/scripts/win-feature-gate.py   # with CARGO_TARGET_DIR outside the repo
```
Known open: the host binary on Windows is disabled; the data channel is refused on Windows (W-S5b).
Known flake (macOS, not from this merge): `record_helper` lib unit tests failed once in 4 runs when run in parallel with `--features record,...` (fake `/bin/sh` helper, `SourceFailed`/`NotFound`); they pass on rerun.
