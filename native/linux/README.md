# monio-native-linux (LS-0 skeleton)

Empty Linux-only crate: modules `probe`, `x11` and `fixtures`, no code yet.

## Rules (LS-0 exit, review 09 R-06)

1. The crate has `#![cfg(target_os = "linux")]` at the root and on every module. On macOS and
   Windows it compiles to nothing and pulls no dependency.
2. Linux dependencies go only in `[target.'cfg(target_os = "linux")'.dependencies]`.
3. A binary (none in LS-0) must either sit behind a non-default feature with `required-features`,
   or have a non-Linux `main` that prints `unsupported` to stderr and exits with status 2.
   A binary never builds on another OS by accident.
