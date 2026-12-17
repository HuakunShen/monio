#!/usr/bin/env python3
"""Safety and behaviour tests for run_mutants.py. Run only on throwaway copies.

Every test copies the native workspace into a new directory under $TMPDIR (which must be set
and must not be under $HOME or /tmp), plants sentinel files, and checks that the runner refuses
or cleans up without deleting any sentinel. The live worktree is only read, never written.

  TMPDIR=<Data2 dir> CARGO_HOME=<Data2 dir> python3 test_run_mutants.py -v
"""

import os
import pathlib
import shutil
import subprocess
import sys
import tempfile
import unittest

HERE = pathlib.Path(__file__).resolve().parent
RUNNER = HERE / "run_mutants.py"
LIVE_NATIVE = HERE.parent.parent.parent  # native/
HOME = pathlib.Path.home().resolve()


def require_safe_env() -> pathlib.Path:
    tmp = os.environ.get("TMPDIR")
    if not tmp:
        raise SystemExit("set TMPDIR to a directory on Data2 (not $HOME, not /tmp)")
    tmp_path = pathlib.Path(tmp).resolve()
    if is_inside(tmp_path, HOME) or is_inside(tmp_path, pathlib.Path("/tmp")):
        raise SystemExit(f"TMPDIR {tmp_path} is under $HOME or /tmp")
    if not os.environ.get("CARGO_HOME"):
        raise SystemExit("set CARGO_HOME to a directory outside $HOME")
    if is_inside(pathlib.Path(os.environ["CARGO_HOME"]).resolve(), HOME):
        raise SystemExit("CARGO_HOME is under $HOME")
    return tmp_path


def is_inside(child: pathlib.Path, parent: pathlib.Path) -> bool:
    try:
        child.relative_to(parent)
        return True
    except ValueError:
        return False


class RunnerSafety(unittest.TestCase):
    base_tmp: pathlib.Path

    @classmethod
    def setUpClass(cls):
        cls.base_tmp = require_safe_env()

    def setUp(self):
        self.base = pathlib.Path(tempfile.mkdtemp(prefix="cm-selftest-", dir=self.base_tmp))
        self.repo = self.base / "repo"
        shutil.copytree(LIVE_NATIVE, self.repo / "native", symlinks=False)
        self.sentinels = [
            self.repo / "ROOT-SENTINEL.txt",
            self.repo / "native" / "SENTINEL.txt",
            self.repo / "native" / "cursor-motion" / "src" / "lib.rs",
        ]
        for path in self.sentinels[:2]:
            path.write_text("sentinel: must survive\n", encoding="utf-8")
        self.lib_before = self.sentinels[2].read_text(encoding="utf-8")

    def tearDown(self):
        shutil.rmtree(self.base, ignore_errors=True)

    def run_runner(self, native, work, cwd=None):
        return subprocess.run(
            [sys.executable, str(RUNNER), "--native-dir", str(native), "--work", str(work)],
            cwd=cwd or self.base, capture_output=True, text=True,
        )

    def assert_intact(self):
        for path in self.sentinels[:2]:
            self.assertTrue(path.is_file(), f"sentinel deleted: {path}")
            self.assertEqual(path.read_text(encoding="utf-8"), "sentinel: must survive\n")
        self.assertEqual(self.sentinels[2].read_text(encoding="utf-8"), self.lib_before)

    def assert_refused(self, proc):
        self.assertEqual(proc.returncode, 3, proc.stdout + proc.stderr)
        self.assertIn("REFUSED", proc.stderr)
        self.assert_intact()

    def test_work_is_repo_root_refused(self):
        proc = self.run_runner(self.repo / "native", self.repo)
        self.assert_refused(proc)

    def test_work_dot_from_repo_root_refused(self):
        proc = self.run_runner(self.repo / "native", pathlib.Path("."), cwd=self.repo)
        self.assert_refused(proc)

    def test_work_is_native_dir_refused(self):
        proc = self.run_runner(self.repo / "native", self.repo / "native")
        self.assert_refused(proc)

    def test_work_inside_native_refused(self):
        inside = self.repo / "native" / "cursor-motion" / "src"
        proc = self.run_runner(self.repo / "native", inside)
        self.assert_refused(proc)

    def test_work_symlink_refused(self):
        real = self.base / "realwork"
        real.mkdir()
        (real / "REAL-SENTINEL.txt").write_text("keep\n", encoding="utf-8")
        link = self.base / "worklink"
        link.symlink_to(real, target_is_directory=True)
        proc = self.run_runner(self.repo / "native", link)
        self.assert_refused(proc)
        self.assertEqual((real / "REAL-SENTINEL.txt").read_text(encoding="utf-8"), "keep\n")

    def test_symlink_inside_native_refused(self):
        outside = self.base / "outside"
        outside.mkdir()
        (outside / "OUTSIDE-SENTINEL.txt").write_text("keep\n", encoding="utf-8")
        (self.repo / "native" / "cursor-motion" / "evil").symlink_to(outside, target_is_directory=True)
        work = self.base / "work"
        work.mkdir()
        proc = self.run_runner(self.repo / "native", work)
        self.assert_refused(proc)
        self.assertTrue((outside / "OUTSIDE-SENTINEL.txt").is_file())

    def test_native_dir_symlink_refused(self):
        link = self.base / "native-link"
        link.symlink_to(self.repo / "native", target_is_directory=True)
        work = self.base / "work"
        work.mkdir()
        proc = self.run_runner(link, work)
        self.assert_refused(proc)

    def test_missing_work_refused(self):
        proc = self.run_runner(self.repo / "native", self.base / "does-not-exist")
        self.assert_refused(proc)

    def test_broken_baseline_stops_with_nonzero_and_no_mutant_rows(self):
        golden = self.repo / "native" / "cursor-motion" / "testdata" / "golden-vectors.txt"
        text = golden.read_text(encoding="utf-8")
        broken = text.replace("plan fixed_100_clamps_to_280 0.28 ", "plan fixed_100_clamps_to_280 0.29 ", 1)
        self.assertNotEqual(text, broken, "fault not planted")
        golden.write_text(broken, encoding="utf-8")
        work = self.base / "work"
        work.mkdir()
        proc = self.run_runner(self.repo / "native", work)
        self.assertEqual(proc.returncode, 2, proc.stdout + proc.stderr)
        self.assertIn("BASELINE FAILED", proc.stdout)
        self.assertNotIn("KILLED", proc.stdout)
        self.assertNotIn("total 36", proc.stdout)
        self.assertEqual(sorted(p.name for p in work.iterdir()), [], "run directory not cleaned")
        self.assert_intact()

    def test_good_run_kills_all_and_deletes_only_its_run_directory(self):
        work = self.base / "work"
        work.mkdir()
        other = work / "OTHER-PROJECT-SENTINEL.txt"
        other.write_text("keep\n", encoding="utf-8")
        stale = work / "cm-mutants-run-pretend"
        stale.mkdir()
        (stale / "KEEP.txt").write_text("not ours\n", encoding="utf-8")
        proc = self.run_runner(self.repo / "native", work)
        self.assertEqual(proc.returncode, 0, proc.stdout + proc.stderr)
        self.assertIn("baseline: unmutated tests pass", proc.stdout)
        self.assertIn("total 36 killed 36 survived 0 build-error 0", proc.stdout)
        self.assertTrue(other.is_file())
        self.assertTrue((stale / "KEEP.txt").is_file(), "pre-existing directory was touched")
        leftovers = [p.name for p in work.iterdir() if p.name.startswith("cm-mutants-run-") and p != stale]
        self.assertEqual(leftovers, [], "run directory not cleaned")
        self.assert_intact()


if __name__ == "__main__":
    unittest.main()
