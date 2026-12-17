# monio-native-linux (LS-0 skeleton)

Linux-only crate. `probe` (LS-C) is pure code; `x11` and `fixtures` are still placeholders.

## Rules (LS-0 exit, review 09 R-06)

1. The crate has `#![cfg(target_os = "linux")]` at the root and on every module. On macOS and
   Windows it compiles to nothing and pulls no dependency.
2. Linux dependencies go only in `[target.'cfg(target_os = "linux")'.dependencies]`.
3. A binary must have a `main` for Linux and a second `main` for every other OS. The second `main`
   prints `unsupported on this platform` to stderr and exits with status 2. This is required even when
   the binary sits behind a feature: a feature alone is not enough, because `--all-features` then
   compiles the binary on every target and fails with E0601 (`main` not found) where the Linux `main`
   is cfg'd out. The sample binary `monio-linux-sample` (feature `test-bins`) shows the rule and is
   tested on every OS by `tests/sample_bin.rs` (run with `--features test-bins`).

## Session probe (LS-C, design 01 5.1)

`probe::probe(&dyn Source)` returns `SessionFacts` (env clues, X outcome, portal owner). It makes
no connection itself. `Source` is the only way in: `EnvSource` (real) reads environment variables
only; X and D-Bus return `None` ("not tested"). `DbusCall` always carries the no-auto-start flag and
has no constructor that clears it.

- Environment clues never decide the provider. Unmeasured or unknown facts give
  `Decision::NotDetermined`, never `Decision::None`.
- Property reads happen only when `org.freedesktop.portal.Desktop` has an owner.
- Tests (`tests/probe_fake.rs`) use fake sources only. Seven mutants (decision, probe and
  no-auto-start) were each checked to fail the suite on a Data2 copy.

Not tested in LS-C, and BLOCKED until the private-harness GO (R-03): a real X connection, a real
D-Bus session, any portal call, PipeWire, `/dev`, and any autostart. The host CLI is not wired to
the probe.
