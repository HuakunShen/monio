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
  1e-9 agreement (flags exact). It also checks the case count (29), and literal values:
  100 to 280, 5000 to 1100, 900 to 900.
- `testdata/golden-vectors.txt` (format v2): 29 cases. The 18 v1 cases cover defaults, spring
  settle, straight, zero and sub-half-point distances, fixed clamps, Fitts near/far/small/large
  target, and negative and oversized inputs. The 11 added in v2 (review 19, MF-1) cover a custom
  minimum, `fixed_ms` 0 with the 1 ms floor, a custom maximum, reversed limits, target width 0
  on a short move, distances 0.4 and 0.6 around the 0.5 limit, settle below the cap, and straight
  left, up and down.
  Inputs are `case` lines. A `sample` line has mode `s` (absolute seconds) or `f` (a fraction of
  each implementation's own travel time). Fractions include the exact end of travel (1.0) and
  0.67 and 0.8 for the heading fade. Expected outputs are `plan` and `sample` lines.
  The file holds 464 sample lines: 16 per case.
- `examples/golden_vectors.rs`: regenerates the file from the Rust port
  (`cargo run -p monio-cursor-motion --example golden_vectors > native/cursor-motion/testdata/golden-vectors.txt`).
- Mutation check: a one-off scratch tool (not part of this crate) ran 36 single-line mutants of
  `src/lib.rs` against the tests and killed all of them. The tool was removed from the repository
  (see the commit that removed it); its logs are kept outside the repository. Two equivalent
  mutants can never be killed and were left out: the heading fade starting at 0.6 instead of
  0.65 (the fade term is 0 at its start), and removing the distance check inside `sample`
  (`plan` already sets the duration to 0 for distances under 0.5).

## Swift cross-check (Mac)

Evidence (Mac reports; the hashes of the vector file, the Swift tool and `CursorMotion.swift`
match git):

- v1 (18 cases): `checks 918 failures 0` on a Mac (MBP report task_191212ae3479).
- v2 (29 cases, fraction samples, 2,871 checks): `checks 2871 failures 0`, largest difference 0.0,
  run on a Mac on the commit `f048f12`. Its source, vectors and Swift tool are identical to
  `d2f00b6` (the crate changed only in its README and in removed scripts since then).
  The Mac run did NOT use `d2f00b6` itself.

The Swift check tool (`tools/swift/main.swift`) reads the same vector file and recomputes every
`plan` and `sample` line with the Swift code. It compiles against the Swift sources without
modifying them:

```sh
swiftc swift/Sources/MonioAgentCursor/CursorMotion.swift \
       native/cursor-motion/tools/swift/main.swift \
       -o "$TMPDIR_OUT/cm-golden-check"
"$TMPDIR_OUT/cm-golden-check" native/cursor-motion/testdata/golden-vectors.txt
```

Use a temporary directory outside the home folder for `$TMPDIR_OUT`. Exit status 0 means
Swift agrees with the vectors within 1e-9 and at least one check ran. The Swift run is an
independent recomputation against values produced by the Rust port; it is not a separate
generator.

## Limitations

- Expected values come from the Rust port. Swift agreement is shown only by the Mac run.
- NaN and infinite inputs are not covered by the parity claim. LC-2 must reject non-finite input.
- No overlay, window, focus, grab or input code is in this crate. The overlay (LC-2) is not implemented.
- The macOS workspace build was reported as passing for `f048f12` (native: 67 tests pass; root:
  74 pass, 1 ignored; `clippy` and `fmt` clean; MF-2 of review 19). It has not been run for
  `d2f00b6`. Any change to the crate source, its tests or its Cargo files needs a new Mac run.
