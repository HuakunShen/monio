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
- `tools/mutation/run_mutants.py`: 36 single-line mutants of `src/lib.rs` (34 written for review 19 plus
  M35 and M36 from review 21: min or max limit ignored, default kept). Each mutant must make the
  tests fail. Before any mutant, it runs the unmutated tests on its copy; if they fail or run
  fewer than 10 tests, it stops with exit status 2 and reports no mutant results.

  It never writes to the live tree. It creates one new directory with `mkdtemp` under `--work`
  (which must already exist and must not be a symlink), copies `native/` there, and deletes only
  that directory, after checking its marker. It refuses (exit 3, nothing written or deleted)
  when `--work` is the same as, inside, or an ancestor of `--native-dir` (so the repository root
  is refused), when either path is a symlink, or when `native/` contains a symlink. Run it from a
  Data2 scratch area, with `TMPDIR` and `CARGO_HOME` outside `$HOME`:

  ```sh
  python3 native/cursor-motion/tools/mutation/run_mutants.py \
    --native-dir <copy-or-tree>/native --work <existing scratch directory>
  ```

  `tools/mutation/test_run_mutants.py` (10 tests) checks the refusals, the baseline stop, and
  cleanup on sentinel-marked throwaway copies under `$TMPDIR`. Run it with `TMPDIR` on Data2.
  Against the previous runner (commit f048f12) all 10 tests fail.

  Equivalent mutants (no observable change for any input) are not in this list by design.
  Two were found: the heading fade starting at 0.6 instead of 0.65 (the fade term is 0 at its
  start, so both versions give 1 there), and removing the distance check inside `sample`
  (`plan` already sets the duration to 0 for distances under 0.5).

## Swift cross-check (Mac)

v1 (18 cases): run on a Mac, `checks 918 failures 0` (MBP report task_191212ae3479).

v2 (29 cases, fraction samples): NOT YET RUN. The Mac run is pending. `tools/swift/main.swift`
reads the same vector file and recomputes every `plan` and `sample` line with the Swift code,
including the 11 new cases. It compiles against the Swift sources without modifying them:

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
- The native workspace build on macOS (`cargo build --workspace --locked`, then
  `cargo test --workspace --locked`) is not done; it needs a separate Mac run (MF-2 in review 19).
