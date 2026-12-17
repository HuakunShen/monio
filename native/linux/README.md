# monio-native-linux (LS-0 skeleton)

Empty Linux-only crate: modules `probe`, `x11` and `fixtures`, no code yet.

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
