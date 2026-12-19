//! HARD RULE (design 05 section 1): only an explicit `trajectory.start` RPC starts a trajectory.
//! `TrajectoryWriter::open` has exactly ONE call site in the host and core sources (`TrajHost::start_trajectory` in
//! host/src/trajectory.rs), and `start_trajectory` has exactly ONE caller, the `"trajectory.start"` dispatch arm in
//! host/src/server.rs. Each file's `#[cfg(test)] mod tests` block is cut (core's unit tests open writers directly).
//! Runs with and without the `trajectory` feature (it reads sources, not the build).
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

fn production_part(src: &str) -> &str {
    match src
        .find("#[cfg(test)]\nmod tests")
        .or_else(|| src.find("#[cfg(test)]\r\nmod tests"))
    {
        Some(i) => &src[..i],
        None => src,
    }
}

/// A call of (or a function value for) `TrajectoryWriter::open`, or a method-style `.open(` on a writer type path.
fn is_open_call(line: &str) -> bool {
    let l = line.split("//").next().unwrap_or("");
    let squeeze: String = l.chars().filter(|c| !c.is_whitespace()).collect();
    squeeze.contains("TrajectoryWriter::open") && !squeeze.contains("fnopen")
}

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
fn trajectory_writer_open_has_exactly_one_call_site() {
    let all = hits(&root(), is_open_call);
    assert_eq!(
        all.len(),
        1,
        "exactly one TrajectoryWriter::open call: {all:#?}"
    );
    assert_eq!(all[0].0, "host/src/trajectory.rs", "{all:#?}");
    assert!(
        all[0].1.contains("TrajectoryWriter::open(&self.dir, m)"),
        "{all:#?}"
    );
    // The one call sits inside start_trajectory.
    let src = std::fs::read_to_string(root().join("host/src/trajectory.rs")).unwrap();
    let f = src.find("fn start_trajectory(").expect("start_trajectory");
    let call = src.find("TrajectoryWriter::open(&self.dir").unwrap();
    let next_fn = src[f + 10..]
        .find("\n    pub(crate) fn ")
        .map(|i| i + f + 10)
        .unwrap();
    assert!(
        f < call && call < next_fn,
        "the call sits inside start_trajectory"
    );
}

#[test]
fn start_trajectory_is_called_only_from_the_trajectory_start_arm() {
    let root = root();
    let calls: Vec<_> = hits(&root, |l| {
        let l = l.split("//").next().unwrap_or("");
        l.contains("start_trajectory(") && !l.contains("fn start_trajectory")
    });
    assert_eq!(calls.len(), 1, "{calls:#?}");
    assert_eq!(calls[0].0, "host/src/server.rs");
    let src = std::fs::read_to_string(root.join("host/src/server.rs")).unwrap();
    let arm = src
        .find("\"trajectory.start\" =>")
        .expect("trajectory.start arm");
    let call = src.find(".start_trajectory(").unwrap();
    let body = arm + "\"trajectory.start\" =>".len();
    let next_arm = src[body..].find("\" =>").map(|i| i + body).unwrap();
    assert!(
        arm < call && call < next_arm,
        "the call sits inside the trajectory.start arm"
    );
    // No config or flag path: main.rs never names the start method.
    let main = std::fs::read_to_string(root.join("host/src/main.rs")).unwrap();
    assert!(!main.contains("start_trajectory") && !main.contains("TrajectoryWriter"));
}

#[test]
fn the_scan_detects_a_planted_extra_call() {
    // Negative control for the scanner itself.
    assert!(is_open_call("let w = TrajectoryWriter::open(&dir, m2)?;"));
    assert!(is_open_call(
        "    monio_native_core::trajectory::TrajectoryWriter :: open(p, m)"
    ));
    assert!(is_open_call("x.map(|m| TrajectoryWriter::open(&d, m))"));
    assert!(!is_open_call("// TrajectoryWriter::open( in a comment"));
    assert!(!is_open_call(
        "pub fn open(parent: &Path, manifest: Manifest)"
    ));
    // A planted call in a copy of the real source is found (second site => the main test would fail).
    let src = std::fs::read_to_string(root().join("host/src/trajectory.rs")).unwrap();
    let planted = format!("{src}\nfn evil() {{ let _ = TrajectoryWriter::open(&p, m); }}\n");
    let n = production_part(&planted)
        .lines()
        .filter(|l| is_open_call(l))
        .count();
    assert_eq!(n, 2);
}
