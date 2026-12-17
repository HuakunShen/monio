#!/usr/bin/env python3
"""Mutation check for native/cursor-motion: every mutant of src/lib.rs must make the tests fail.

What it does:
  1. Refuses unsafe paths before touching anything (see `check_paths`).
  2. Creates one new directory under --work with tempfile.mkdtemp and copies the native
     workspace into it. The live tree is never written.
  3. Runs the unmutated tests in the copy. If they do not pass (or ran fewer than 10 tests),
     it stops with exit status 2 and reports no mutant result.
  4. Applies one textual mutant at a time to the copy's src/lib.rs, runs the tests, and
     restores the file. KILLED: tests fail. SURVIVED: tests pass. BUILD-ERROR: no compile.
  5. Deletes only the directory it created in step 2, and only after checking its marker.

Usage:
  run_mutants.py --native-dir <repo>/native --work <existing directory outside $HOME>

The script sets CARGO_TARGET_DIR itself, inside its run directory. Set CARGO_HOME and TMPDIR
to directories outside $HOME before running.
Equivalent mutants (no observable change for any input) are not in this list by design.
"""

import argparse
import os
import pathlib
import re
import secrets
import shutil
import subprocess
import sys
import tempfile

OWNER_MARKER = "OWNED-BY-cursor-motion-run_mutants"
MIN_BASELINE_TESTS = 10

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
    ("M35", "min_ms ignored, default 280 kept (review 21)", "ms = ms.max(params.min_ms).min(params.max_ms);", "ms = ms.max(280.0).min(params.max_ms);"),
    ("M36", "max_ms ignored, default 1100 kept (review 21)", "ms = ms.max(params.min_ms).min(params.max_ms);", "ms = ms.max(params.min_ms).min(1100.0);"),
]


class Refusal(Exception):
    """A path or input is unsafe; nothing has been deleted or written."""


def is_within(child: pathlib.Path, parent: pathlib.Path) -> bool:
    try:
        child.relative_to(parent)
        return True
    except ValueError:
        return False


def check_paths(native_arg: pathlib.Path, work_arg: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    """Return (native, work) as resolved paths, or raise Refusal. Pure checks, no writes."""
    if native_arg.is_symlink():
        raise Refusal(f"--native-dir is a symlink: {native_arg}")
    if not native_arg.is_dir():
        raise Refusal(f"--native-dir is not a directory: {native_arg}")
    if work_arg.is_symlink():
        raise Refusal(f"--work is a symlink: {work_arg}")
    if not work_arg.is_dir():
        raise Refusal(f"--work must be an existing directory: {work_arg}")

    native = native_arg.resolve(strict=True)
    work = work_arg.resolve(strict=True)

    if work == native:
        raise Refusal("--work is the same directory as --native-dir")
    if is_within(work, native):
        raise Refusal("--work is inside --native-dir")
    if is_within(native, work):
        raise Refusal("--work is an ancestor of --native-dir (this includes the repository root)")

    for dirpath, dirnames, filenames in os.walk(native, followlinks=False):
        for name in dirnames + filenames:
            if (pathlib.Path(dirpath) / name).is_symlink():
                raise Refusal(f"symlink inside --native-dir: {pathlib.Path(dirpath) / name}")
    return native, work


def run_tests(cwd: pathlib.Path, env: dict) -> tuple[int, int, str]:
    """Return (exit code, passed test count, combined output) for `cargo test` in cwd."""
    proc = subprocess.run(
        ["cargo", "test", "-p", "monio-cursor-motion", "--locked", "--quiet"],
        cwd=cwd, capture_output=True, text=True, env=env,
    )
    out = proc.stdout + proc.stderr
    passed = sum(int(m) for m in re.findall(r"test result: ok\. (\d+) passed", out))
    return proc.returncode, passed, out


def run_build_only(cwd: pathlib.Path, env: dict) -> int:
    proc = subprocess.run(
        ["cargo", "test", "-p", "monio-cursor-motion", "--locked", "--no-run", "--quiet"],
        cwd=cwd, capture_output=True, text=True, env=env,
    )
    return proc.returncode


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--native-dir", required=True, type=pathlib.Path)
    parser.add_argument("--work", required=True, type=pathlib.Path)
    args = parser.parse_args()

    if len(MUTANTS) != 36:
        print(f"expected 36 mutants, have {len(MUTANTS)}", file=sys.stderr)
        return 2
    ids = [m[0] for m in MUTANTS]
    if len(set(ids)) != len(ids):
        print("duplicate mutant id", file=sys.stderr)
        return 2

    try:
        native, work = check_paths(args.native_dir, args.work)
    except Refusal as exc:
        print(f"REFUSED: {exc}. Nothing was written or deleted.", file=sys.stderr)
        return 3

    # The only directory this script creates and later deletes. mkdtemp fails if the name
    # exists, so an existing directory is never adopted.
    run_root = pathlib.Path(tempfile.mkdtemp(prefix="cm-mutants-run-", dir=work))
    marker = run_root / OWNER_MARKER
    token = secrets.token_hex(16)
    try:
        marker.write_text(token, encoding="utf-8")
        env = dict(os.environ, CARGO_TARGET_DIR=str(run_root / "target"))
        copy = run_root / "native"
        shutil.copytree(native, copy, symlinks=False)
        lib = copy / "cursor-motion" / "src" / "lib.rs"
        original = lib.read_text(encoding="utf-8")

        code, passed, out = run_tests(copy, env)
        if code != 0 or passed < MIN_BASELINE_TESTS:
            print("BASELINE FAILED: unmutated tests must pass before any mutant is applied.")
            print(f"exit {code}, passed {passed} (need at least {MIN_BASELINE_TESTS}). No mutant result is reported.")
            print(out[-2000:])
            return 2
        print(f"baseline: unmutated tests pass ({passed} tests)")

        killed = survived = build_error = 0
        rows = []
        for mid, desc, old, new in MUTANTS:
            count = original.count(old)
            if count != 1:
                print(f"{mid}: pattern occurs {count} times, need exactly 1: {old!r}", file=sys.stderr)
                return 2
            lib.write_text(original.replace(old, new, 1), encoding="utf-8")
            try:
                if run_build_only(copy, env) != 0:
                    status = "BUILD-ERROR"
                    build_error += 1
                else:
                    run_code, _, _ = run_tests(copy, env)
                    if run_code != 0:
                        status = "KILLED"
                        killed += 1
                    else:
                        status = "SURVIVED"
                        survived += 1
            finally:
                lib.write_text(original, encoding="utf-8")
            if lib.read_text(encoding="utf-8") != original:
                print("internal error: copy's lib.rs was not restored", file=sys.stderr)
                return 2
            rows.append(f"{mid}  {status:<11} {desc}")

        print("\n".join(rows))
        print(f"total {len(MUTANTS)} killed {killed} survived {survived} build-error {build_error}")
        return 0 if survived == 0 and build_error == 0 else 1
    finally:
        # Delete only run_root, and only if it is still our directory: a real directory,
        # not a symlink, directly under --work, with our marker holding our token.
        if run_root.is_symlink() or not run_root.is_dir():
            print(f"cleanup skipped, unexpected state at {run_root}", file=sys.stderr)
        elif not is_within(run_root.resolve(strict=True), work) or run_root.resolve(strict=True).parent != work:
            print(f"cleanup skipped, {run_root} is not directly under --work", file=sys.stderr)
        elif not marker.is_file() or marker.read_text(encoding="utf-8") != token:
            print(f"cleanup skipped, marker changed in {run_root}", file=sys.stderr)
        else:
            shutil.rmtree(run_root)


if __name__ == "__main__":
    sys.exit(main())
