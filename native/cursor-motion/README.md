# monio-cursor-motion

Pure cursor motion planning for the agent cursor (LC-1 in the Linux and Windows
design packs). No dependencies, no `unsafe`, no OS, graphics, window or input APIs,
no pointer calls. It only computes positions, headings and speeds over time.

## Source of truth

Line-by-line port of `swift/Sources/MonioAgentCursor/CursorMotion.swift`:

- source commit: `3fd04df` on `origin/feat/native-host` (also `6ad38e3`; the file is unchanged between them)
- blob `CursorMotion.swift`: `e76eb54a2060a93060b7ded833c0720860ff19ba`
- blob `MotionTests.swift` (the 7 ported tests): `deb5d59339c36031a5d84d946a19cd5ccce792fb`

Behaviour that the design text must match (design R-11): `fixed_ms` is clamped to the
Fitts range `min_ms..=max_ms` (280..=1100 by default). `Some(100.0)` gives 280 ms and
`Some(5000.0)` gives 1100 ms. The Swift code does this; the design text said `minimum 1`.

## Tests

- `tests/swift_port.rs`: the 7 Swift tests ported 1:1, plus the `fixed_ms` clamp.
- `tests/golden.rs`: recomputes every value in `testdata/golden-vectors.txt` and requires
  1e-9 agreement (flags exact). A literal-value test checks 100 to 280, 5000 to 1100, 900 to 900.
- `testdata/golden-vectors.txt`: 18 cases (defaults, spring settle, straight, zero and
  sub-half-point distances, fixed clamps, Fitts near/far/small/large target, negative and
  oversized inputs). Inputs are `case` lines; expected outputs are `plan` and `sample` lines.
- `examples/golden_vectors.rs`: regenerates the file from the Rust port
  (`cargo run -p monio-cursor-motion --example golden_vectors > native/cursor-motion/testdata/golden-vectors.txt`).

## Swift cross-check (Mac, NOT YET RUN)

`tools/swift/main.swift` reads the same vector file and recomputes every `plan` and
`sample` line with the Swift code. It compiles against the Swift sources without
modifying them:

```sh
swiftc swift/Sources/MonioAgentCursor/CursorMotion.swift \
       native/cursor-motion/tools/swift/main.swift \
       -o "$TMPDIR_OUT/cm-golden-check"
"$TMPDIR_OUT/cm-golden-check" native/cursor-motion/testdata/golden-vectors.txt
```

Use a temporary directory outside the home folder for `$TMPDIR_OUT`. Exit status 0 means
Swift agrees with the vectors within 1e-9. Until this runs on a Mac, the vectors are only
checked against the Rust port, so they catch Rust regressions, not Swift drift.

## Limitations

- The expected values come from the Rust port. The Swift check has not run (no Swift toolchain on the Linux host).
- NaN and infinite inputs are not covered by the parity claim.
- No overlay, window, focus, grab or input code is in this crate. The overlay (LC-2) is not implemented.
- Workspace membership (`native/Cargo.toml`, `native/Cargo.lock`) needs the Mac workspace check (MF-11) before merge.
