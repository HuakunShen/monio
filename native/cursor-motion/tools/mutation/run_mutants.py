#!/usr/bin/env python3
"""Mutation check for native/cursor-motion: every mutant of src/lib.rs must make the tests fail.

The script copies the native workspace to a work directory (never the live worktree), applies
one textual mutant at a time to the copy's src/lib.rs, runs `cargo test -p monio-cursor-motion`,
and restores the file. A mutant is KILLED when the test run fails. It is SURVIVED when all tests
pass, and BUILD-ERROR when the mutant does not compile (those do not count as kills).

Usage:
  run_mutants.py --native-dir <repo>/native --work <tmp dir outside $HOME>

Set CARGO_TARGET_DIR and CARGO_HOME to directories outside $HOME before running.
Equivalent mutants (no observable change for any input) are not in this list by design.
"""

import argparse
import os
import pathlib
import shutil
import subprocess
import sys

# (id, description, old, new). Each `old` must occur exactly once in src/lib.rs.
MUTANTS = [
    ("M01", "min-jerk coefficient 15 -> 14", "(10.0 - 15.0 * u", "(10.0 - 14.0 * u"),
    ("M02", "min-jerk coefficient 6 -> 5", "+ 6.0 * u * u)", "+ 5.0 * u * u)"),
    ("M03", "bezier p1 weight 3 -> 2", "p1 * (3.0 * u * u * t)", "p1 * (2.0 * u * u * t)"),
    ("M04", "bezier p2 weight 3 -> 2", "p2 * (3.0 * u * t * t)", "p2 * (2.0 * u * t * t)"),
    ("M05", "bezier p3 term t^3 -> t^2", "p3 * (t * t * t)", "p3 * (t * t)"),
    ("M06", "tangent (p1-p0) weight 3 -> 2", "(p1 - p0) * (3.0 * u * u)", "(p1 - p0) * (2.0 * u * u)"),
    ("M07", "tangent (p2-p1) weight 6 -> 5", "(p2 - p1) * (6.0 * u * t)", "(p2 - p1) * (5.0 * u * t)"),
    ("M08", "speed numerator 30 -> 29", "(30.0 * t * t", "(29.0 * t * t"),
    ("M09", "speed divided by 2x travel", "(1.0 - t)) / self.travel_seconds;", "(1.0 - t)) / (self.travel_seconds * 2.0);"),
    ("M10", "heading sign flipped", "tan.x.atan2(-tan.y)", "tan.x.atan2(tan.y)"),
    ("M11", "heading fade starts at 0.7", "if t > 0.65 {", "if t > 0.7 {"),
    ("M12", "heading fade width 0.35 -> 0.30", "(t - 0.65) / 0.35", "(t - 0.65) / 0.30"),
    ("M13", "heading without fade", "heading = raw * fade;", "heading = raw;"),
    ("M14", "arrived at t > 1 (not >= 1)", "let mut arrived = t >= 1.0;", "let mut arrived = t > 1.0;"),
    ("M15", "finished at t > 1 (not >= 1)", "let mut finished = t >= 1.0 &&", "let mut finished = t > 1.0 &&"),
    ("M16", "settle progress capped at 0.9", "settle_seconds).min(1.0);", "settle_seconds).min(0.9);"),
    ("M17", "wobble frequency 1.5 -> 1.4", "(2.0 * PI * 1.5 * s)", "(2.0 * PI * 1.4 * s)"),
    ("M18", "wobble decay 4.5 -> 4.0", "(-4.5 * s)", "(-4.0 * s)"),
    ("M19", "settle_amount default 0.05 -> 0.06", "settle_amount: 0.05,", "settle_amount: 0.06,"),
    ("M20", "settle cap 9 -> 18", ".min(self.params.settle_max_pt);", ".min(self.params.settle_max_pt * 2.0);"),
    ("M21", "settle duration 0.42 -> 0.40", "            0.42\n", "            0.40\n"),
    ("M22", "spring settle threshold 0.5 -> 0.25", "SpringSettle && d >= 0.5 {", "SpringSettle && d >= 0.25 {"),
    ("M23", "sub-half-point limit 0.5 -> 0.35", "if d < 0.5 {", "if d < 0.35 {"),
    ("M24", "sub-half-point limit 0.5 -> 5", "if d < 0.5 {", "if d < 5.0 {"),
    ("M25", "clamp order: max_ms before min_ms", "ms = ms.max(params.min_ms).min(params.max_ms);", "ms = ms.min(params.max_ms).max(params.min_ms);"),
    ("M26", "no max_ms clamp", "ms = ms.max(params.min_ms).min(params.max_ms);", "ms = ms.max(params.min_ms);"),
    ("M27", "no min_ms clamp", "ms = ms.max(params.min_ms).min(params.max_ms);", "ms = ms.min(params.max_ms);"),
    ("M28", "fixed_ms no floor of 1 ms", "ms = ms.max(1.0);", "ms = ms;"),
    ("M29", "smallest target width 1 -> 2", "params.target_width.max(1.0)", "params.target_width.max(2.0)"),
    ("M30", "Fitts log2 -> ln", "(d / params.target_width.max(1.0) + 1.0).log2()", "(d / params.target_width.max(1.0) + 1.0).ln()"),
    ("M31", "control point 1 bulge 0.9 -> 0.8", "n * (bulge * 0.9)", "n * (bulge * 0.8)"),
    ("M32", "normal vector sign flipped", "Pt::new(-line.y / d, line.x / d)", "Pt::new(line.y / d, -line.x / d)"),
    ("M33", "arc size clamp upper 1 -> 2", "params.arc_size.clamp(0.0, 1.0)", "params.arc_size.clamp(0.0, 2.0)"),
    ("M34", "straight style keeps the bulge", "if params.style == MotionStyle::Straight {", "if false {"),
]


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--native-dir", required=True, type=pathlib.Path)
    parser.add_argument("--work", required=True, type=pathlib.Path)
    args = parser.parse_args()

    work = args.work / "native"
    if work.exists():
        shutil.rmtree(work)
    shutil.copytree(args.native_dir, work, ignore=shutil.ignore_patterns("target"))
    # A private target directory: the copy has the same package hash as the live tree, so a
    # shared target could reuse a mutant's binary for the live tree (stale mtime after restore).
    env = dict(os.environ, CARGO_TARGET_DIR=str(args.work / "mutant-target"))
    lib = work / "cursor-motion" / "src" / "lib.rs"
    original = lib.read_text(encoding="utf-8")

    if len(MUTANTS) != 34:
        print(f"expected 34 mutants, have {len(MUTANTS)}", file=sys.stderr)
        return 2
    ids = [m[0] for m in MUTANTS]
    if len(set(ids)) != len(ids):
        print("duplicate mutant id", file=sys.stderr)
        return 2

    killed = survived = build_error = 0
    rows = []
    for mid, desc, old, new in MUTANTS:
        count = original.count(old)
        if count != 1:
            print(f"{mid}: pattern occurs {count} times, need exactly 1: {old!r}", file=sys.stderr)
            return 2
        lib.write_text(original.replace(old, new, 1), encoding="utf-8")
        try:
            build = subprocess.run(
                ["cargo", "test", "-p", "monio-cursor-motion", "--no-run", "--quiet"],
                cwd=work, capture_output=True, text=True, env=env,
            )
            if build.returncode != 0:
                status = "BUILD-ERROR"
                build_error += 1
            else:
                run = subprocess.run(
                    ["cargo", "test", "-p", "monio-cursor-motion", "--quiet"],
                    cwd=work, capture_output=True, text=True, env=env,
                )
                if run.returncode != 0:
                    status = "KILLED"
                    killed += 1
                else:
                    status = "SURVIVED"
                    survived += 1
        finally:
            lib.write_text(original, encoding="utf-8")
        rows.append(f"{mid}  {status:<11} {desc}")

    shutil.rmtree(work)
    shutil.rmtree(args.work / "mutant-target", ignore_errors=True)
    print("\n".join(rows))
    print(f"total {len(MUTANTS)} killed {killed} survived {survived} build-error {build_error}")
    return 0 if survived == 0 and build_error == 0 else 1


if __name__ == "__main__":
    sys.exit(main())
