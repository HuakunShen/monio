//! HARD RULE (design 05 section 1): only an explicit `record.start` RPC starts a recording. `RecorderProvider::start`
//! has exactly ONE call site in the host and core sources (`RecordHost::start_recording` in host/src/record.rs), and
//! `start_recording` has exactly ONE caller, the `"record.start"` dispatch arm in host/src/server.rs.
//!
//! Grep pattern (per line, after cutting each file's `#[cfg(test)] mod tests` block, which only tests core's own
//! SIMULATED recorder): `\.start\s*\(` or `::start\s*\(` or `RecorderProvider::start` (also catches passing it as a
//! function value). The capture hub's `self.provider.start(&d.id, ...)` (core/src/capture.rs, the capture
//! `Provider` trait, not the recorder) is the one listed exception. Runs with and without the `record` feature.
use std::path::{Path, PathBuf};

fn rs_files(dir: &Path, out: &mut Vec<PathBuf>) {
    for e in std::fs::read_dir(dir).unwrap() {
        let p = e.unwrap().path();
        if p.is_dir() {
            rs_files(&p, out);
        } else if p.extension().is_some_and(|x| x == "rs") {
            out.push(p);
        }
    }
}

/// Source without its unit-test module (convention in this repo: `#[cfg(test)]` followed by `mod tests`).
fn production_part(src: &str) -> &str {
    match src
        .find("#[cfg(test)]\nmod tests")
        .or_else(|| src.find("#[cfg(test)]\r\nmod tests"))
    {
        Some(i) => &src[..i],
        None => src,
    }
}

fn is_start_call(line: &str) -> bool {
    let l = line.split("//").next().unwrap_or("");
    let squeeze: String = l.chars().filter(|c| !c.is_whitespace()).collect();
    squeeze.contains(".start(")
        || squeeze.contains("::start(")
        || squeeze.contains("RecorderProvider::start")
}

const CAPTURE_EXCEPTION: (&str, &str) = ("core/src/capture.rs", "self.provider.start(&d.id");

fn hits(root: &Path, pred: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let mut files = vec![];
    for d in ["host/src", "core/src"] {
        rs_files(&root.join(d), &mut files);
    }
    let mut out = vec![];
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap();
        let rel = f
            .strip_prefix(root)
            .unwrap()
            .to_string_lossy()
            .replace('\\', "/");
        for line in production_part(&src).lines() {
            if pred(line) {
                out.push((rel.clone(), line.trim().to_string()));
            }
        }
    }
    out
}

fn root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR"))
        .parent()
        .unwrap()
        .to_path_buf()
}

#[test]
fn recorder_provider_start_has_exactly_one_call_site() {
    let root = root();
    let all = hits(&root, is_start_call);
    let others: Vec<_> = all
        .iter()
        .filter(|(f, l)| !(f == CAPTURE_EXCEPTION.0 && l.contains(CAPTURE_EXCEPTION.1)))
        .collect();
    assert_eq!(
        others.len(),
        1,
        "exactly one recorder start call site, found: {others:#?}"
    );
    let (f, l) = others[0];
    assert_eq!(f, "host/src/record.rs", "{l}");
    assert!(l.contains("lock(&prov).start(spec)"), "{l}");
    // The exception really is the capture provider (positive control that the scan sees calls at all).
    assert!(
        all.iter().any(|(f, _)| f == CAPTURE_EXCEPTION.0),
        "{all:#?}"
    );
}

#[test]
fn start_recording_is_called_only_from_the_record_start_arm() {
    let root = root();
    let calls = hits(&root, |l| {
        let l = l.split("//").next().unwrap_or("");
        l.contains("start_recording(") && !l.contains("fn start_recording")
    });
    let calls: Vec<_> = calls
        .into_iter()
        .chain(
            // rustfmt may break `.start_recording(` onto its own line after `sh.record`
            hits(&root, |l| l.trim_start().starts_with(".start_recording(")),
        )
        .collect();
    let mut uniq = calls.clone();
    uniq.dedup();
    assert_eq!(uniq.len(), 1, "{uniq:#?}");
    assert_eq!(uniq[0].0, "host/src/server.rs");
    let src = std::fs::read_to_string(root.join("host/src/server.rs")).unwrap();
    let arm = src.find("\"record.start\" =>").expect("record.start arm");
    let call = src.find(".start_recording(").unwrap();
    let body = arm + "\"record.start\" =>".len();
    let next_arm = src[body..].find("\" =>").map(|i| i + body).unwrap();
    assert!(
        arm < call && call < next_arm,
        "the call sits inside the record.start arm"
    );
}

#[test]
fn the_scan_detects_a_planted_extra_call() {
    // Negative control for the scanner itself.
    assert!(is_start_call(
        "    let h = provider.lock().unwrap().start(spec2);"
    ));
    assert!(is_start_call("RecorderProvider::start(&mut *p, s)"));
    assert!(is_start_call("x.map(RecorderProvider::start)"));
    assert!(!is_start_call("// .start( in a comment"));
    assert!(!is_start_call("let started_ms = 0;"));
}
