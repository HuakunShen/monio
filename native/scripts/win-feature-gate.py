#!/usr/bin/env python3
"""Feature gate for `monio-native-windows` (P-06, Q-03, review 14 note 1, review 15 G-1..G-6).

Always set CARGO_TARGET_DIR outside the repository before running this script.

Verifies:
- `default` features are empty.
- Every declared feature has at least one registered `run` test; every set names valid features; no duplicate entries.
- No target sets `test = false` or `harness = false`; `examples/` and `benches/` targets/files are forbidden.
- Negated feature conditions (`not(feature = ...)`, `!cfg!(feature = ...)`) are absent across all `.rs` files in the crate.
- Every `tests/*.rs` file is a registered Cargo test target.
- Sets run in ascending feature-count order `(len(features), name)` so 2- and 3-feature combinations compose cleanly.
- Each set builds (`--all-targets`), passes `clippy -D warnings`, passes `cargo test --no-fail-fast`,
  and matches `required-tests.txt` across `lib`/`rlib`, `bin:*`, `test:*`, and `doc` targets.
- `--all-features` builds, passes `clippy -D warnings`, passes `cargo test --no-fail-fast`, and lists no unregistered tests.
"""

from __future__ import annotations

import argparse
import json
import os
import pathlib
import re
import subprocess
import sys

try:
    import tomllib  # type: ignore[import-not-found]
except ImportError:  # pragma: no cover
    tomllib = None


def run_cargo(args: list[str]) -> str:
    cmd = ["cargo", *args]
    res = subprocess.run(cmd, capture_output=True, text=True)
    if res.returncode != 0:
        if res.stdout:
            print(res.stdout[-1200:], file=sys.stderr)
        if res.stderr:
            print(res.stderr[-1200:], file=sys.stderr)
        sys.exit(f"FAIL: {' '.join(cmd)} (exit {res.returncode})")
    return res.stdout


def scan_balanced_feature_expr(src: str, pattern: str) -> bool:
    for m in re.finditer(pattern, src):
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


def has_negated_feature(src: str) -> bool:
    if scan_balanced_feature_expr(src, r"\bnot\s*\(") or scan_balanced_feature_expr(
        src, r"!\s*cfg!\s*\("
    ):
        return True
    for m in re.finditer(r"\bcfg_attr\s*\(", src):
        depth, i = 1, m.end()
        while depth and i < len(src):
            ch = src[i]
            if ch == "(":
                depth += 1
            elif ch == ")":
                depth -= 1
            i += 1
        inner = src[m.end() : i]
        if re.search(r"\bfeature\s*=", inner) and re.search(r"\bcfg\s*\(\s*any\s*\(\s*\)\s*\)", inner):
            return True
    return False


def normalize_doc_name(raw_name: str) -> str:
    no_line = re.sub(r" \(line \d+\)$", "", raw_name)
    return no_line.replace("\\", "/")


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
        ]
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
    seen_entries: set[tuple[str, str, str, str, str]] = set()
    bad: list[str] = []

    for lineno, raw in enumerate(req_path.read_text(encoding="utf-8").splitlines(), 1):
        line = raw.strip()
        if not line or line.startswith("#"):
            continue
        parts = line.split(None, 4)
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
        if target == "doc":
            name = normalize_doc_name(name)
        entry_key = (feat_set, plat, kind, target, name)
        if entry_key in seen_entries:
            bad.append(f"{req_path.name}:{lineno}: duplicate entry {feat_set} {target} {name}")
            continue
        seen_entries.add(entry_key)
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

    # G-3: scan all .rs files under the crate (not only src/ and tests/)
    source_files = sorted(
        p for p in root.rglob("*.rs") if "target" not in p.relative_to(root).parts
    )
    for f in source_files:
        if has_negated_feature(f.read_text(encoding="utf-8")):
            bad.append(f"{f.relative_to(root)}: negated feature condition is forbidden")

    # G-1, G-2, G-6: validate Cargo targets (forbid test=false, doctest=false, harness=false, examples, benches; support rlib)
    manifest_toml_path = pathlib.Path(pkg["manifest_path"])
    manifest_text = manifest_toml_path.read_text(encoding="utf-8")
    if tomllib is not None:
        parsed_toml = tomllib.loads(manifest_text)
        if parsed_toml.get("lib", {}).get("harness") is False:
            bad.append("Cargo.toml [lib] sets harness = false")
        for section in ("bin", "test"):
            for idx, entry in enumerate(parsed_toml.get(section, [])):
                if isinstance(entry, dict) and entry.get("harness") is False:
                    name = entry.get("name", f"#{idx}")
                    bad.append(f"Cargo.toml [[{section}]] {name} sets harness = false")
    elif re.search(r"^\s*harness\s*=\s*false\b", manifest_text, re.MULTILINE):
        bad.append("Cargo.toml sets harness = false")

    targets: dict[str, tuple[list[str], set[str]]] = {}
    lib_doctest = False
    for t in pkg["targets"]:
        kinds = set(t["kind"])
        if kinds & {"example", "bench"}:
            bad.append(f"target {t['name']} ({sorted(kinds)}) is forbidden in this crate")
            continue
        if not (kinds & {"lib", "rlib", "bin", "test"}):
            continue
        if not t.get("test", True):
            bad.append(f"target {t['name']} ({sorted(kinds)}) has test = false")
        if not t.get("harness", True):
            bad.append(f"target {t['name']} ({sorted(kinds)}) has harness = false")
        if kinds & {"lib", "rlib"}:
            if not t.get("doctest", True):
                bad.append(f"target {t['name']} ({sorted(kinds)}) has doctest = false")
            else:
                lib_doctest = True
            targets["lib"] = (["--lib"], set(t.get("required-features", [])))
        elif "bin" in kinds:
            targets[f"bin:{t['name']}"] = (
                ["--bin", t["name"]],
                set(t.get("required-features", [])),
            )
        elif "test" in kinds:
            targets[f"test:{t['name']}"] = (
                ["--test", t["name"]],
                set(t.get("required-features", [])),
            )

    # G-2: also forbid unconfigured files in examples/ or benches/
    for forbidden_dir in ("examples", "benches"):
        for ff in sorted((root / forbidden_dir).rglob("*.rs")) if (root / forbidden_dir).exists() else []:
            bad.append(f"{ff.relative_to(root)}: {forbidden_dir}/ files are forbidden")

    known_tests = {os.path.realpath(t["src_path"]) for t in pkg["targets"]}
    for tf in sorted(root.glob("tests/*.rs")):
        if os.path.realpath(tf) not in known_tests:
            bad.append(f"{tf.relative_to(root)} is not a Cargo test target")

    def list_tests(fs: set[str]) -> dict[str, set[tuple[str, str]]]:
        feat_arg = ",".join(sorted(fs))
        out = {"run": set(), "ignored": set()}

        def query(target_key: str, target_flag: list[str], extra: list[str]) -> set[tuple[str, str]]:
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
            txt = run_cargo(cmd)
            res: set[tuple[str, str]] = set()
            for line in txt.splitlines():
                if line.endswith(": test"):
                    name = line[:-6]
                    if target_key == "doc":
                        name = normalize_doc_name(name)
                    res.add((target_key, name))
            return res

        for target_key, (flag, need) in sorted(targets.items()):
            if need - fs:
                continue
            ign = query(target_key, flag, ["--ignored"])
            all_t = query(target_key, flag, [])
            out["ignored"] |= ign
            out["run"] |= all_t - ign

        if lib_doctest:
            ign_doc = query("doc", ["--doc"], ["--ignored"])
            all_doc = query("doc", ["--doc"], [])
            out["ignored"] |= ign_doc
            out["run"] |= all_doc - ign_doc
        return out

    # G-5: sort sets by (number of features, set name) so subsets always run before supersets
    combo_sets = sorted(
        (s for s in want if "+" in s),
        key=lambda s: (len(s.split("+")), s),
    )
    sets = sorted(feats) + combo_sets
    per_set_got: dict[str, dict[str, set[tuple[str, str]]]] = {}
    all_seen = {"run": set(), "ignored": set()}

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
            ]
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
            ]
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
            ]
        )
        got = list_tests(set(s.split("+")))
        per_set_got[s] = got
        s_feats = set(s.split("+"))
        for k in ("run", "ignored"):
            inherited: set[tuple[str, str]] = set()
            for prev_s, prev_got in per_set_got.items():
                if prev_s != s and set(prev_s.split("+")).issubset(s_feats):
                    inherited |= prev_got[k]
            new = got[k] - inherited
            expected = want.get(s, {}).get(k, set())
            all_seen[k] |= got[k]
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
        ]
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
        ]
    )
    every = list_tests(feats)
    for k in ("run", "ignored"):
        for item in sorted(every[k] - all_seen[k]):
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
