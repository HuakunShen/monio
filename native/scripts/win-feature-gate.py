#!/usr/bin/env python3
"""Feature gate for `monio-native-windows` (P-06, Q-03, review 14 note 1).

Verifies:
- `default` features are empty.
- Every declared feature has at least one registered `run` test; every set names valid features.
- `not(feature = ...)` (including inside `not(any(...))`) is absent from `src`, `tests`, `build.rs`.
- Every `tests/*.rs` file is a registered Cargo test target.
- Each single feature and registered multi-feature set builds (`--all-targets`), passes `clippy -D warnings`,
  passes `cargo test --no-fail-fast`, and matches `required-tests.txt` across `lib`, `bin:*`, `test:*`, and `doc` targets.
- `--all-features` builds, passes `clippy -D warnings`, passes `cargo test --no-fail-fast`, and lists no unregistered tests (including doc tests).
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys


def run_cargo(args: list[str], manifest: pathlib.Path) -> str:
    cmd = ["cargo", *args]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        if res.stdout:
            print(res.stdout[-1200:], file=sys.stderr)
        if res.stderr:
            print(res.stderr[-1200:], file=sys.stderr)
        sys.exit(f"FAIL: {' '.join(cmd)} (exit {res.returncode})")
    return res.stdout


def has_negated_feature(src: str) -> bool:
    for m in re.finditer(r"\bnot\s*\(", src):
        depth, i = 1, m.end()
        while depth and i < len(src):
            ch = src[i]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            i += 1
        if re.search(r"\bfeature\s*=", src[m.end() : i]):
            return True
    return False


def main() -> int:
    ap = argparse.ArgumentParser()
    ap.add_argument(
        "--manifest-path",
        default=str(pathlib.Path(__file__).resolve().parents[1] / "Cargo.toml"),
    )
    ap.add_argument("--package", default="monio-native-windows")
    args = ap.parse_args()

    manifest = pathlib.Path(args.manifest_path).resolve()
    meta_raw = run_cargo(
        [
            "metadata",
            "--manifest-path",
            str(manifest),
            "--no-deps",
            "--format-version",
            "1",
            "--offline",
        ],
        manifest,
    )
    pkg = next(
        (p for p in json.loads(meta_raw)["packages"] if p["name"] == args.package),
        None,
    )
    if pkg is None:
        sys.exit(f"FAIL: package {args.package} not found in {manifest}")

    root = pathlib.Path(pkg["manifest_path"]).parent
    feats = {f for f in pkg["features"] if f != "default"}
    req_path = root / "required-tests.txt"
    if not req_path.is_file():
        sys.exit(f"FAIL: missing {req_path}")

    want: dict[str, dict[str, set[tuple[str, str]]]] = {}
    bad: list[str] = []

    for lineno, raw in enumerate(req_path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split()
        if len(parts) != 5:
            bad.append(f"{req_path.name}:{lineno}: expected 5 fields, got {len(parts)}")
            continue
        feat_set, plat, kind, target, name = parts
        if plat not in ("all", "windows"):
            bad.append(f"{req_path.name}:{lineno}: unknown platform {plat!r}")
            continue
        if kind not in ("run", "ignored"):
            bad.append(f"{req_path.name}:{lineno}: unknown kind {kind!r}")
            continue
        bucket = want.setdefault(feat_set, {"run": set(), "ignored": set()})
        if plat == "all" or sys.platform == "win32":
            bucket[kind].add((target, name))

    if pkg["features"].get("default"):
        bad.append("default features are not empty")
    for f in sorted(feats):
        if not want.get(f, {}).get("run"):
            bad.append(f"feature {f} has no registered run tests")
    for s in sorted(want):
        unknown = set(s.split("+")) - feats
        if unknown:
            bad.append(f"set {s} names unknown feature(s): {sorted(unknown)}")

    source_files = sorted(
        [
            *root.glob("src/**/*.rs"),
            *root.glob("tests/**/*.rs"),
            *(p for p in [root / "build.rs"] if p.is_file()),
        ]
    )
    for f in source_files:
        if has_negated_feature(f.read_text(encoding="utf-8")):
            bad.append(f"{f.relative_to(root)}: not(feature = ...) is forbidden")

    targets: dict[str, tuple[list[str], set[str]]] = {}
    for t in pkg["targets"]:
        k = t["kind"][0]
        if k in ("lib", "bin", "test"):
            key = "lib" if k == "lib" else f"{k}:{t['name']}"
            flag = ["--lib"] if k == "lib" else [f"--{k}", t["name"]]
            targets[key] = (flag, set(t.get("required-features", [])))

    known_tests = {os.path.realpath(t["src_path"]) for t in pkg["targets"]}
    for tf in sorted(root.glob("tests/*.rs")):
        if os.path.realpath(tf) not in known_tests:
            bad.append(f"{tf.relative_to(root)} is not a Cargo test target")

    def list_tests(fs: set[str]) -> dict[str, set[tuple[str, str]]]:
        feat_arg = ",".join(sorted(fs))
        out = {"run": set(), "ignored": set()}
        def query(target_flag: list[str], extra: list[str]) -> set[tuple[str, str]]:
            cmd = [
                "test",
                "--manifest-path",
                str(manifest),
                "-p",
                args.package,
                "--locked",
                "--features",
                feat_arg,
                *target_flag,
                "--",
                "--list",
                *extra,
            ]
            txt = run_cargo(cmd, manifest)
            tlabel = "doc" if target_flag == ["--doc"] else target_key
            return {
                (tlabel, line[:-6])
                for line in txt.splitlines()
                if line.endswith(": test")
            }

        for target_key, (flag, need) in sorted(targets.items()):
            if need - fs:
                continue
            ign = query(flag, ["--ignored"])
            all_t = query(flag, [])
            out["ignored"] |= ign
            out["run"] |= all_t - ign

        if "lib" in targets:
            target_key = "doc"
            ign_doc = query(["--doc"], ["--ignored"])
            all_doc = query(["--doc"], [])
            out["ignored"] |= ign_doc
            out["run"] |= all_doc - ign_doc
        return out

    seen = {"run": set(), "ignored": set()}
    sets = sorted(feats) + sorted(s for s in want if "+" in s)
    for s in sets:
        feat_list = s.replace("+", ",")
        run_cargo(
            [
                "build",
                "--manifest-path",
                str(manifest),
                "-p",
                args.package,
                "--locked",
                "--features",
                feat_list,
                "--all-targets",
            ],
            manifest,
        )
        run_cargo(
            [
                "clippy",
                "--manifest-path",
                str(manifest),
                "-p",
                args.package,
                "--locked",
                "--features",
                feat_list,
                "--all-targets",
                "--",
                "-D",
                "warnings",
            ],
            manifest,
        )
        run_cargo(
            [
                "test",
                "--manifest-path",
                str(manifest),
                "-p",
                args.package,
                "--locked",
                "--features",
                feat_list,
                "--no-fail-fast",
            ],
            manifest,
        )
        got = list_tests(set(s.split("+")))
        for k in ("run", "ignored"):
            new = got[k] - (seen[k] if "+" in s else set())
            expected = want.get(s, {}).get(k, set())
            seen[k] |= got[k]
            for item in sorted(expected - new):
                bad.append(f"{s}: missing {k} test {item[0]} {item[1]}")
            for item in sorted(new - expected):
                bad.append(f"{s}: unregistered {k} test {item[0]} {item[1]}")

    # Also verify --all-features build, clippy, test, and no unregistered tests (incl. doc tests)
    run_cargo(
        [
            "clippy",
            "--manifest-path",
            str(manifest),
            "-p",
            args.package,
            "--locked",
            "--all-features",
            "--all-targets",
            "--",
            "-D",
            "warnings",
        ],
        manifest,
    )
    run_cargo(
        [
            "test",
            "--manifest-path",
            str(manifest),
            "-p",
            args.package,
            "--locked",
            "--all-features",
            "--no-fail-fast",
        ],
        manifest,
    )
    every = list_tests(feats)
    for k in ("run", "ignored"):
        for item in sorted(every[k] - seen[k]):
            bad.append(f"all-features: {k} test {item[0]} {item[1]} belongs to no registered set")

    if bad:
        print("FAIL")
        for b in bad:
            print(f"  {b}")
        return 1
    print("no violation")
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
