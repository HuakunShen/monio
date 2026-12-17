#!/usr/bin/env python3
"""Mutation check for native/cursor-motion: every mutant of src/lib.rs must make the tests fail.

Steps:
  1. Refuse unsafe paths before writing anything (exit 3). Paths are compared by file identity
     (device and inode), so case-insensitive and symlinked spellings are caught too.
  2. Create one new directory under --work with os.mkdir(name, 0o700, dir_fd=...). An existing
     name is never adopted. Keep handles (file descriptors) for --work and the run directory.
     Every later check compares identities (device and inode) with those handles.
  3. Copy native/ (without target/) into the run directory. Run the unmutated tests. They must
     pass with at least 10 tests, or the runner stops with exit 2.
  4. For each mutant: apply it to the copy's src/lib.rs, build, run the tests, restore the file,
     and check identities again. Only a real test failure counts as KILLED. Anything else
     (Cargo build error, signal, disk full, a changed run directory) aborts with exit 4.
  5. Run the unmutated tests once more. Then delete the run directory through the kept handles
     only, never by path. A replaced or moved directory is not deleted: the runner aborts with
     exit 4 and names the paths it left alone.

Exit status:
  0  all mutants killed
  1  at least one mutant survived (the tests still pass with it)
  2  the unmutated baseline does not pass
  3  refused: unsafe or ambiguous paths (nothing written or deleted)
  4  environment or integrity error: the run was aborted (cleanup done only if it was safe)

Usage:
  run_mutants.py --native-dir <repo>/native --work <existing directory outside $HOME>

Set CARGO_HOME and TMPDIR to directories outside $HOME before running. The script sets
CARGO_TARGET_DIR itself, inside its run directory.
Equivalent mutants (no observable change for any input) are not in this list by design.
"""

import argparse
import errno
import os
import pathlib
import re
import secrets
import shutil
import stat
import subprocess
import sys

OWNER_MARKER = "OWNED-BY-cursor-motion-run_mutants"
MIN_BASELINE_TESTS = 10
EXIT_OK, EXIT_SURVIVED, EXIT_BASELINE, EXIT_REFUSED, EXIT_ABORTED = 0, 1, 2, 3, 4

# Text that marks an environment failure even when a test summary is also present.
ENV_MARKERS = (
    "No space left on device",
    "error[E",
    "could not compile",
    "Segmentation fault",
    "out of memory",
    "Too many open files",
    "Killed",
    "Aborted",
    "Bus error",
)
OK_RE = re.compile(r"test result: ok\. (\d+) passed")
FAILED_RE = re.compile(r"test result: FAILED\. (\d+) passed; (\d+) failed")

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
    """An unsafe or ambiguous path. Nothing has been written or deleted."""


class Abort(Exception):
    """An environment or integrity failure. The run stops with exit 4."""


# ---------------------------------------------------------------- identity helpers

def ident_path(path: pathlib.Path) -> tuple[int, int, int]:
    st = os.lstat(path)
    return (st.st_dev, st.st_ino, stat.S_IFMT(st.st_mode))


def ident_fd(fd: int) -> tuple[int, int, int]:
    st = os.fstat(fd)
    return (st.st_dev, st.st_ino, stat.S_IFMT(st.st_mode))


def ident_name(dir_fd: int, name: str) -> tuple[int, int, int]:
    st = os.stat(name, dir_fd=dir_fd, follow_symlinks=False)
    return (st.st_dev, st.st_ino, stat.S_IFMT(st.st_mode))


def same_file(a: pathlib.Path, b: pathlib.Path) -> bool:
    try:
        return os.path.samefile(a, b)
    except OSError:
        return False


def ancestors_including(p: pathlib.Path):
    yield p
    yield from p.parents


# ---------------------------------------------------------------- path checks

def check_paths(native_arg: pathlib.Path, work_arg: pathlib.Path) -> tuple[pathlib.Path, pathlib.Path]:
    """Return (native, work) as resolved paths, or raise Refusal. Writes nothing."""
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

    # Identity comparisons, so a case-insensitive file system cannot hide a match.
    if any(same_file(a, native) for a in ancestors_including(work)):
        raise Refusal("--work is the same as, or inside, --native-dir")
    if any(same_file(a, work) for a in ancestors_including(native)):
        raise Refusal("--work is an ancestor of --native-dir (this includes the repository root)")

    # Symlinks anywhere under native/ (except target/, which is build output and never copied).
    for dirpath, dirnames, filenames in os.walk(native, followlinks=False):
        if "target" in dirnames:
            dirnames.remove("target")
        for name in dirnames + filenames:
            if (pathlib.Path(dirpath) / name).is_symlink():
                raise Refusal(f"symlink inside --native-dir: {pathlib.Path(dirpath) / name}")
    return native, work


# ---------------------------------------------------------------- run directory with handles

def rm_children(dir_fd: int) -> None:
    """Delete everything inside the directory referenced by dir_fd, using only dir_fd operations."""
    for name in os.listdir(dir_fd):
        st = os.stat(name, dir_fd=dir_fd, follow_symlinks=False)
        if stat.S_ISDIR(st.st_mode):
            sub = os.open(name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=dir_fd)
            try:
                rm_children(sub)
            finally:
                os.close(sub)
            os.rmdir(name, dir_fd=dir_fd)
        else:
            os.unlink(name, dir_fd=dir_fd)


class RunDirectory:
    """One run directory, identified by the handles and identities recorded at creation."""

    def __init__(self, work_path: pathlib.Path):
        self.work_path = work_path
        self.work_id = ident_path(work_path)
        self.work_fd = os.open(work_path, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW)
        self.run_fd = None
        self.marker_token = secrets.token_hex(16)
        self.copy_id = None
        self.name = f"cm-mutants-run-{secrets.token_hex(8)}"
        try:
            if ident_fd(self.work_fd) != self.work_id:
                raise Abort("--work changed while it was being opened")
            os.mkdir(self.name, 0o700, dir_fd=self.work_fd)  # FileExistsError: never adopted
            self.run_fd = os.open(self.name, os.O_RDONLY | os.O_DIRECTORY | os.O_NOFOLLOW, dir_fd=self.work_fd)
            self.run_id = ident_fd(self.run_fd)
            if ident_name(self.work_fd, self.name) != self.run_id:
                raise Abort("run directory changed right after creation")
            self.run_path = work_path / self.name
            marker_fd = os.open(OWNER_MARKER, os.O_WRONLY | os.O_CREAT | os.O_EXCL | os.O_NOFOLLOW,
                                0o600, dir_fd=self.run_fd)
            try:
                os.write(marker_fd, self.marker_token.encode("ascii"))
                self.marker_id = ident_fd(marker_fd)
            finally:
                os.close(marker_fd)
        except BaseException:
            self.discard_partial()
            self.close_handles()
            raise

    def discard_partial(self) -> None:
        """Remove a directory that this constructor created but could not finish (same rules)."""
        if self.run_fd is None or self.work_fd is None:
            return
        try:
            if ident_name(self.work_fd, self.name) == self.run_id and ident_fd(self.run_fd) == self.run_id:
                rm_children(self.run_fd)
                if ident_name(self.work_fd, self.name) == self.run_id:
                    os.rmdir(self.name, dir_fd=self.work_fd)
        except OSError:
            pass  # left in place: reported by the caller's exit status path

    def copy_tree(self, native: pathlib.Path) -> None:
        self.check("before copy")
        shutil.copytree(native, self.run_path / "native", symlinks=False,
                        ignore=shutil.ignore_patterns("target"))
        self.copy_id = ident_name(self.run_fd, "native")
        self.check("after copy")

    def check(self, where: str) -> None:
        """Raise Abort unless every recorded identity still matches. Never deletes anything."""
        try:
            self._check(where)
        except OSError as exc:
            raise Abort(f"{where}: a recorded path is missing or unreadable ({exc.strerror}); "
                        f"left alone: {self.run_path}") from exc

    def _check(self, where: str) -> None:
        if ident_path(self.work_path) != self.work_id or ident_fd(self.work_fd) != self.work_id:
            raise Abort(f"{where}: --work was replaced; left alone: {self.work_path}")
        if ident_name(self.work_fd, self.name) != self.run_id or ident_fd(self.run_fd) != self.run_id:
            raise Abort(f"{where}: run directory was replaced or moved; left alone: {self.run_path}")
        if self.copy_id is not None and ident_name(self.run_fd, "native") != self.copy_id:
            raise Abort(f"{where}: the copied native/ folder was replaced; left alone")
        try:
            marker_now = ident_name(self.run_fd, OWNER_MARKER)
        except FileNotFoundError as exc:
            raise Abort(f"{where}: owner marker was removed; left alone") from exc
        if marker_now != self.marker_id:
            raise Abort(f"{where}: owner marker was replaced; left alone")
        fd = os.open(OWNER_MARKER, os.O_RDONLY | os.O_NOFOLLOW, dir_fd=self.run_fd)
        try:
            token = os.read(fd, 1024).decode("ascii", errors="replace")
        finally:
            os.close(fd)
        if token != self.marker_token:
            raise Abort(f"{where}: owner marker content changed")

    def destroy(self) -> None:
        """Delete the run directory through the handles. Only called after a passing check."""
        self.check("cleanup")
        rm_children(self.run_fd)  # only inside the directory this run created (handle-based)
        if ident_name(self.work_fd, self.name) != self.run_id:
            raise Abort("cleanup: the run directory name no longer refers to the directory this run "
                        "created; its contents were removed, the empty folder was left in place")
        os.rmdir(self.name, dir_fd=self.work_fd)

    def close_handles(self) -> None:
        for fd in (self.run_fd, self.work_fd):
            if fd is not None:
                os.close(fd)
        self.run_fd = None
        self.work_fd = None


# ---------------------------------------------------------------- cargo and classification

def run_cargo(args: list[str], cwd: pathlib.Path, env: dict) -> tuple[int, str]:
    proc = subprocess.run(["cargo", *args], cwd=cwd, capture_output=True, text=True, env=env)
    return proc.returncode, proc.stdout + proc.stderr


def test_args(build_only: bool) -> list[str]:
    args = ["test", "-p", "monio-cursor-motion", "--locked", "--quiet"]
    return args + ["--no-run"] if build_only else args


def classify_tests(rc: int, out: str) -> tuple[str, int]:
    """Return ("pass", ok_tests) or ("killed", failed_tests). Raise Abort for anything else."""
    if rc < 0:
        raise Abort(f"cargo was killed by signal {-rc}")
    for marker in ENV_MARKERS:
        if marker in out:
            raise Abort(f"environment error in cargo output: {marker!r}")
    ok_tests = sum(int(m) for m in OK_RE.findall(out))
    failed_lines = FAILED_RE.findall(out)
    failed_tests = sum(int(f) for _, f in failed_lines)
    if rc == 0:
        if ok_tests == 0:
            raise Abort("cargo exited 0 but reported no passing test results")
        return "pass", ok_tests
    if failed_lines and failed_tests >= 1:
        return "killed", failed_tests
    raise Abort(f"cargo exited {rc} without a failed test result (not a test failure)")


def run_checked_tests(cwd: pathlib.Path, env: dict) -> tuple[str, int]:
    rc, out = run_cargo(test_args(build_only=False), cwd, env)
    return classify_tests(rc, out)


def run_build(cwd: pathlib.Path, env: dict) -> None:
    rc, out = run_cargo(test_args(build_only=True), cwd, env)
    if rc != 0:
        tail = "\n".join(out.splitlines()[-15:])
        raise Abort(f"a mutant did not build (exit {rc}); the mutant list or the environment is wrong:\n{tail}")


# ---------------------------------------------------------------- main

def restore_lib(run: "RunDirectory", lib: pathlib.Path, original: str, where: str) -> None:
    run.check(where)
    lib.write_text(original, encoding="utf-8")
    if lib.read_text(encoding="utf-8") != original:
        raise Abort(f"{where}: src/lib.rs does not match the original after restore")


def main() -> int:
    parser = argparse.ArgumentParser()
    parser.add_argument("--native-dir", required=True, type=pathlib.Path)
    parser.add_argument("--work", required=True, type=pathlib.Path)
    args = parser.parse_args()

    if len(MUTANTS) != 36:
        print(f"expected 36 mutants, have {len(MUTANTS)}", file=sys.stderr)
        return EXIT_ABORTED
    ids = [m[0] for m in MUTANTS]
    if len(set(ids)) != len(ids):
        print("duplicate mutant id", file=sys.stderr)
        return EXIT_ABORTED

    try:
        native, work = check_paths(args.native_dir, args.work)
    except Refusal as exc:
        print(f"REFUSED: {exc}. Nothing was written or deleted.", file=sys.stderr)
        return EXIT_REFUSED

    run = None
    try:
        run = RunDirectory(work)
        run.copy_tree(native)
        env = dict(os.environ, CARGO_TARGET_DIR=str(run.run_path / "target"))
        lib = run.run_path / "native" / "cursor-motion" / "src" / "lib.rs"
        original = lib.read_text(encoding="utf-8")

        kind, passed = run_checked_tests(run.run_path / "native", env)
        if kind != "pass" or passed < MIN_BASELINE_TESTS:
            print(f"BASELINE FAILED: unmutated tests must pass ({kind}, {passed} passed, need "
                  f"{MIN_BASELINE_TESTS}). No mutant result is reported.", file=sys.stderr)
            return EXIT_BASELINE
        print(f"baseline: unmutated tests pass ({passed} tests)")

        killed = survived = 0
        rows = []
        for mid, desc, old, new in MUTANTS:
            count = original.count(old)
            if count != 1:
                raise Abort(f"{mid}: pattern occurs {count} times, need exactly 1: {old!r}")
            run.check(f"before {mid}")
            mutated = original.replace(old, new, 1)
            lib.write_text(mutated, encoding="utf-8")
            try:
                run.check(f"after writing {mid}")
                run_build(run.run_path / "native", env)
                kind, _ = run_checked_tests(run.run_path / "native", env)
                run.check(f"after testing {mid}")
            except BaseException:
                # Restore only through a verified run directory; never write into a replacement.
                try:
                    restore_lib(run, lib, original, f"restore after failed {mid}")
                except Abort:
                    pass
                raise
            restore_lib(run, lib, original, f"restore after {mid}")
            if kind == "killed":
                killed += 1
                status = "KILLED"
            else:
                survived += 1
                status = "SURVIVED"
            rows.append(f"{mid}  {status:<9} {desc}")

        kind, passed = run_checked_tests(run.run_path / "native", env)
        if kind != "pass" or passed < MIN_BASELINE_TESTS:
            raise Abort("the unmutated tests no longer pass after all mutants were restored")
        run.check("final baseline")

        print("\n".join(rows))
        print(f"total {len(MUTANTS)} killed {killed} survived {survived}")
        return EXIT_OK if survived == 0 else EXIT_SURVIVED
    except (Abort, OSError) as exc:
        print(f"ABORTED: {exc}", file=sys.stderr)
        return EXIT_ABORTED
    finally:
        if run is not None:
            try:
                run.destroy()
                print("cleanup: run directory removed", file=sys.stderr)
            except Abort as exc:
                print(f"cleanup refused: {exc}", file=sys.stderr)
            except OSError as exc:
                print(f"cleanup failed: {exc}", file=sys.stderr)
            finally:
                run.close_handles()


if __name__ == "__main__":
    sys.exit(main())
