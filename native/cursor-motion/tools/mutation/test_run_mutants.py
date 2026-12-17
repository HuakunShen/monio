#!/usr/bin/env python3
"""Safety, fault-injection and behaviour tests for run_mutants.py. Run only on throwaway copies.

Every test copies the native workspace into a new directory under $TMPDIR and plants sentinel
files. Fault tests replace `cargo` with a stand-in (real cargo is used everywhere else) that
misbehaves at one chosen invocation. Expected results:
  exit 0 all killed, 1 survived, 2 baseline failed, 3 refused, 4 aborted (environment or integrity).

The live worktree is only read (copied), never written, and never passed to the runner here.

  TMPDIR=<Data2 dir> CARGO_HOME=<Data2 dir> python3 test_run_mutants.py -v
"""

import importlib.util
import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

sys.dont_write_bytecode = True  # never leave __pycache__ in the tree this file lives in
HERE = pathlib.Path(__file__).resolve().parent
RUNNER = HERE / "run_mutants.py"
LIVE_NATIVE = HERE.parent.parent.parent  # native/ (read only)
HOME = pathlib.Path.home().resolve()
EXIT_OK, EXIT_SURVIVED, EXIT_BASELINE, EXIT_REFUSED, EXIT_ABORTED = 0, 1, 2, 3, 4
OWNER_MARKER = "OWNED-BY-cursor-motion-run_mutants"

FAKE_CARGO = r"""#!/bin/sh
# Stand-in for cargo. Real cargo runs unless this invocation is the one named by FAKE_AT.
state="$FAKE_STATE"
case " $* " in
  *" --no-run "*)
    n=$(cat "$state/build_n" 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > "$state/build_n"
    if [ "$FAKE_MODE" = build-fail ] && [ "$n" = "$FAKE_AT" ]; then
      echo "error[E0308]: mismatched types" >&2; exit 1
    fi
    exec "$FAKE_REAL_CARGO" "$@" ;;
esac
n=$(cat "$state/test_n" 2>/dev/null || echo 0); n=$((n + 1)); echo "$n" > "$state/test_n"
if [ "$n" != "$FAKE_AT" ] || [ "$FAKE_MODE" = none ]; then
  exec "$FAKE_REAL_CARGO" "$@"
fi
run=$(dirname "$(pwd)")   # cwd is <run>/native
case "$FAKE_MODE" in
  nofail) echo "error: something went wrong" >&2; exit 1 ;;
  signal) kill -9 $$ ;;
  diskfull) echo "error: No space left on device (os error 28)" >&2; exit 101 ;;
  remove-marker) rm -f "$run/OWNED-BY-cursor-motion-run_mutants" ;;
  replace-copy-marker)
    mv "$run" "$run.away" && mkdir "$run" &&
    cp "$run.away/OWNED-BY-cursor-motion-run_mutants" "$run/" &&
    echo replacement > "$run/REPLACEMENT-SENTINEL.txt" ;;
  replace-symlink) mv "$run" "$run.away" && ln -s "$FAKE_USERDIR" "$run" ;;
  replace-work)
    work=$(dirname "$run")
    mv "$work" "$work.away" && mkdir "$work" && mv "$work.away/$(basename "$run")" "$work/" ;;
  *) echo "unknown FAKE_MODE" >&2; exit 99 ;;
esac
exec "$FAKE_REAL_CARGO" "$@"
"""


def require_safe_env() -> pathlib.Path:
    tmp = os.environ.get("TMPDIR")
    if not tmp:
        raise SystemExit("set TMPDIR to a directory on Data2 (not $HOME, not /tmp)")
    tmp_path = pathlib.Path(tmp).resolve()
    if is_inside(tmp_path, HOME) or is_inside(tmp_path, pathlib.Path("/tmp")):
        raise SystemExit(f"TMPDIR {tmp_path} is under $HOME or /tmp")
    if is_inside(tmp_path, LIVE_NATIVE.resolve()):
        raise SystemExit(f"TMPDIR {tmp_path} is inside the live native/ tree")
    cargo_home = os.environ.get("CARGO_HOME")
    if not cargo_home:
        raise SystemExit("set CARGO_HOME to a directory outside $HOME")
    if is_inside(pathlib.Path(cargo_home).resolve(), HOME):
        raise SystemExit("CARGO_HOME is under $HOME")
    return tmp_path


def is_inside(child: pathlib.Path, parent: pathlib.Path) -> bool:
    try:
        child.relative_to(parent)
        return True
    except ValueError:
        return False


def load_runner_module():
    spec = importlib.util.spec_from_file_location("run_mutants", RUNNER)
    module = importlib.util.module_from_spec(spec)
    spec.loader.exec_module(module)
    return module


class ClassifierUnit(unittest.TestCase):
    """Pure unit tests: what counts as a kill and what aborts."""

    @classmethod
    def setUpClass(cls):
        cls.rm = load_runner_module()

    def test_real_assertion_failure_is_killed(self):
        out = "test result: FAILED. 7 passed; 1 failed; 0 ignored\n"
        self.assertEqual(self.rm.classify_tests(101, out), ("killed", 1))

    def test_passing_run_is_pass(self):
        out = "test result: ok. 2 passed; 0 failed\ntest result: ok. 8 passed; 0 failed\n"
        self.assertEqual(self.rm.classify_tests(0, out), ("pass", 10))

    def test_nonzero_without_failed_test_aborts(self):
        with self.assertRaises(self.rm.Abort):
            self.rm.classify_tests(1, "error: something went wrong\n")

    def test_signal_aborts(self):
        with self.assertRaises(self.rm.Abort):
            self.rm.classify_tests(-9, "")

    def test_disk_full_aborts_even_with_a_failed_test_line(self):
        out = "test result: FAILED. 0 passed; 1 failed\nNo space left on device (os error 28)\n"
        with self.assertRaises(self.rm.Abort):
            self.rm.classify_tests(101, out)

    def test_zero_tests_reported_aborts(self):
        with self.assertRaises(self.rm.Abort):
            self.rm.classify_tests(0, "running 0 tests\n")


class RunnerSafety(unittest.TestCase):
    base_tmp: pathlib.Path

    @classmethod
    def setUpClass(cls):
        cls.base_tmp = require_safe_env()
        cls.real_cargo = shutil.which("cargo")
        if not cls.real_cargo:
            raise SystemExit("cargo not found on PATH")

    def setUp(self):
        self.base = pathlib.Path(tempfile.mkdtemp(prefix="cm-selftest-", dir=self.base_tmp))
        self.repo = self.base / "repo"
        shutil.copytree(LIVE_NATIVE, self.repo / "native", symlinks=False)
        self.work = self.base / "work"
        self.work.mkdir()
        self.sentinels = [
            self.repo / "ROOT-SENTINEL.txt",
            self.repo / "native" / "SENTINEL.txt",
        ]
        for path in self.sentinels:
            path.write_text("sentinel: must survive\n", encoding="utf-8")
        self.lib = self.repo / "native" / "cursor-motion" / "src" / "lib.rs"
        self.lib_before = self.lib.read_text(encoding="utf-8")
        self.fake_dir = self.base / "fakebin"
        self.fake_dir.mkdir()
        self.state = self.base / "state"
        self.state.mkdir()
        self.user_dir = self.base / "user-folder"
        (self.user_dir / "native" / "cursor-motion" / "src").mkdir(parents=True)
        (self.user_dir / "USER-SENTINEL.txt").write_text("user\n", encoding="utf-8")
        (self.user_dir / "native" / "cursor-motion" / "src" / "lib.rs").write_text("USER\n", encoding="utf-8")
        cargo = self.fake_dir / "cargo"
        cargo.write_text(FAKE_CARGO, encoding="utf-8")
        cargo.chmod(0o755)

    def tearDown(self):
        shutil.rmtree(self.base, ignore_errors=True)

    def run_runner(self, native, work, cwd=None, fake=None, at=5):
        env = dict(os.environ)
        if fake:
            env.update(
                PATH=f"{self.fake_dir}{os.pathsep}{env['PATH']}",
                FAKE_MODE=fake,
                FAKE_AT=str(at),
                FAKE_STATE=str(self.state),
                FAKE_REAL_CARGO=self.real_cargo,
                FAKE_USERDIR=str(self.user_dir),
            )
        return subprocess.run(
            [sys.executable, str(RUNNER), "--native-dir", str(native), "--work", str(work)],
            cwd=cwd or self.base, capture_output=True, text=True, env=env,
        )

    def assert_sentinels(self):
        for path in self.sentinels:
            self.assertTrue(path.is_file(), f"sentinel deleted: {path}")
            self.assertEqual(path.read_text(encoding="utf-8"), "sentinel: must survive\n")
        self.assertEqual(self.lib.read_text(encoding="utf-8"), self.lib_before)

    def assert_refused(self, proc):
        self.assertEqual(proc.returncode, EXIT_REFUSED, proc.stdout + proc.stderr)
        self.assertIn("REFUSED", proc.stderr)
        self.assert_sentinels()

    def assert_aborted(self, proc):
        self.assertEqual(proc.returncode, EXIT_ABORTED, proc.stdout + proc.stderr)
        self.assertIn("ABORTED", proc.stderr)
        self.assertNotIn("total ", proc.stdout, "an aborted run must not print a result")
        self.assertNotIn("KILLED", proc.stdout)
        self.assert_sentinels()

    # ---- refusals (paths)

    def test_work_is_repo_root_refused(self):
        self.assert_refused(self.run_runner(self.repo / "native", self.repo))

    def test_work_dot_from_repo_root_refused(self):
        self.assert_refused(self.run_runner(self.repo / "native", pathlib.Path("."), cwd=self.repo))

    def test_work_is_native_dir_refused(self):
        self.assert_refused(self.run_runner(self.repo / "native", self.repo / "native"))

    def test_work_inside_native_refused(self):
        self.assert_refused(self.run_runner(self.repo / "native", self.repo / "native" / "cursor-motion" / "src"))

    def test_work_symlink_refused(self):
        real = self.base / "realwork"
        real.mkdir()
        (real / "REAL-SENTINEL.txt").write_text("keep\n", encoding="utf-8")
        link = self.base / "worklink"
        link.symlink_to(real, target_is_directory=True)
        self.assert_refused(self.run_runner(self.repo / "native", link))
        self.assertEqual((real / "REAL-SENTINEL.txt").read_text(encoding="utf-8"), "keep\n")

    def test_symlink_inside_native_refused(self):
        outside = self.base / "outside"
        outside.mkdir()
        (outside / "OUTSIDE-SENTINEL.txt").write_text("keep\n", encoding="utf-8")
        (self.repo / "native" / "cursor-motion" / "evil").symlink_to(outside, target_is_directory=True)
        self.assert_refused(self.run_runner(self.repo / "native", self.work))
        self.assertTrue((outside / "OUTSIDE-SENTINEL.txt").is_file())

    def test_native_dir_symlink_refused(self):
        link = self.base / "native-link"
        link.symlink_to(self.repo / "native", target_is_directory=True)
        self.assert_refused(self.run_runner(link, self.work))

    def test_missing_work_refused(self):
        self.assert_refused(self.run_runner(self.repo / "native", self.base / "does-not-exist"))

    def test_target_directory_is_ignored_by_the_symlink_check(self):
        target = self.repo / "native" / "target" / "debug"
        target.mkdir(parents=True)
        (target / "stray-link").symlink_to(self.base, target_is_directory=True)
        rm = load_runner_module()
        native, work = rm.check_paths(self.repo / "native", self.work)  # must not raise
        self.assertEqual(native, (self.repo / "native").resolve())
        self.assertEqual(work, self.work.resolve())

    # ---- baseline and a clean run

    def test_broken_baseline_exits_2_with_no_mutant_rows(self):
        golden = self.repo / "native" / "cursor-motion" / "testdata" / "golden-vectors.txt"
        text = golden.read_text(encoding="utf-8")
        broken = text.replace("plan fixed_100_clamps_to_280 0.28 ", "plan fixed_100_clamps_to_280 0.29 ", 1)
        self.assertNotEqual(text, broken)
        golden.write_text(broken, encoding="utf-8")
        proc = self.run_runner(self.repo / "native", self.work)
        self.assertEqual(proc.returncode, EXIT_BASELINE, proc.stdout + proc.stderr)
        self.assertIn("BASELINE FAILED", proc.stderr)
        self.assertNotIn("KILLED", proc.stdout)
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), [], "run directory not cleaned")
        self.assert_sentinels()

    def test_good_run_kills_all_and_deletes_only_its_run_directory(self):
        other = self.work / "OTHER-PROJECT-SENTINEL.txt"
        other.write_text("keep\n", encoding="utf-8")
        stale = self.work / "cm-mutants-run-pretend"
        stale.mkdir()
        (stale / "KEEP.txt").write_text("not ours\n", encoding="utf-8")
        proc = self.run_runner(self.repo / "native", self.work)
        self.assertEqual(proc.returncode, EXIT_OK, proc.stdout + proc.stderr)
        self.assertIn("total 36 killed 36 survived 0", proc.stdout)
        self.assertIn("cleanup: run directory removed", proc.stderr)
        self.assertTrue(other.is_file())
        self.assertTrue((stale / "KEEP.txt").is_file())
        self.assertEqual(sorted(p.name for p in self.work.iterdir()),
                         sorted(["OTHER-PROJECT-SENTINEL.txt", "cm-mutants-run-pretend"]))
        self.assert_sentinels()

    # ---- environment faults: each must abort with exit 4 and no kill is reported

    def test_cargo_failure_without_failed_test_aborts(self):
        self.assert_aborted(self.run_runner(self.repo / "native", self.work, fake="nofail"))
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), [], "intact run must be cleaned")

    def test_cargo_killed_by_signal_aborts(self):
        self.assert_aborted(self.run_runner(self.repo / "native", self.work, fake="signal"))
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), [], "intact run must be cleaned")

    def test_disk_full_aborts(self):
        self.assert_aborted(self.run_runner(self.repo / "native", self.work, fake="diskfull"))
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), [], "intact run must be cleaned")

    def test_mutant_build_failure_aborts(self):
        self.assert_aborted(self.run_runner(self.repo / "native", self.work, fake="build-fail", at=3))
        self.assertEqual(sorted(p.name for p in self.work.iterdir()), [], "intact run must be cleaned")

    # ---- integrity faults: the run directory is changed during the run

    def test_marker_removed_during_run_aborts_and_keeps_directory(self):
        proc = self.run_runner(self.repo / "native", self.work, fake="remove-marker")
        self.assert_aborted(proc)
        self.assertIn("owner marker", proc.stderr)
        # Nothing is deleted when the directory cannot be proven to be ours.
        self.assertEqual(len(list(self.work.iterdir())), 1)

    def test_marker_copied_into_replacement_folder_is_not_deleted(self):
        proc = self.run_runner(self.repo / "native", self.work, fake="replace-copy-marker")
        self.assert_aborted(proc)
        replacement = [p for p in self.work.iterdir() if (p / "REPLACEMENT-SENTINEL.txt").is_file()]
        self.assertEqual(len(replacement), 1, "replacement folder with a copied marker was deleted")
        self.assertIn("replaced or moved", proc.stderr)

    def test_work_folder_replaced_during_run_aborts_and_deletes_nothing(self):
        proc = self.run_runner(self.repo / "native", self.work, fake="replace-work")
        self.assert_aborted(proc)
        names = [p.name for p in self.work.iterdir()]
        self.assertEqual(len([n for n in names if n.startswith("cm-mutants-run-")]), 1,
                         "run directory inside the replacement --work was deleted")
        self.assertIn("--work was replaced", proc.stderr)

    def test_run_directory_replaced_by_symlink_does_not_touch_the_target(self):
        proc = self.run_runner(self.repo / "native", self.work, fake="replace-symlink")
        self.assert_aborted(proc)
        self.assertEqual((self.user_dir / "USER-SENTINEL.txt").read_text(encoding="utf-8"), "user\n")
        self.assertEqual((self.user_dir / "native" / "cursor-motion" / "src" / "lib.rs").read_text(encoding="utf-8"),
                         "USER\n", "a file behind a replaced run directory was written or deleted")


if __name__ == "__main__":
    unittest.main()
