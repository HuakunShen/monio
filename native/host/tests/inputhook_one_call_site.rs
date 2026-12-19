//! HARD RULE (G14): nothing installs a global hook or injects input unless an authorized session calls
//! `inputhook.start` / `inputinject.send`. `InputHookProvider::install_hook` has exactly ONE call site in host and core
//! sources (`InputHookHost::start_hook`), whose only caller is the `"inputhook.start"` dispatch arm;
//! `InputInjectProvider::inject` has ONE call site (`InputHookHost::send_inject`), whose only caller is the
//! `"inputinject.send"` arm. Unit-test modules (`#[cfg(test)]\nmod tests`) are cut first. Runs in every build.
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

fn squeeze(line: &str) -> String {
    let l = line.split("//").next().unwrap_or("");
    l.chars().filter(|c| !c.is_whitespace()).collect()
}

fn is_install_call(line: &str) -> bool {
    let s = squeeze(line);
    (s.contains(".install_hook(") || s.contains("::install_hook")) && !s.contains("fninstall_hook")
}

fn is_inject_call(line: &str) -> bool {
    let s = squeeze(line);
    (s.contains(".inject(") || s.contains("InputInjectProvider::inject"))
        && !s.contains("fninject(")
}

fn hits(pred: impl Fn(&str) -> bool) -> Vec<(String, String)> {
    let root = root();
    let mut files = vec![];
    for d in ["host/src", "core/src"] {
        rs_files(&root.join(d), &mut files);
    }
    let mut out = vec![];
    for f in files {
        let src = std::fs::read_to_string(&f).unwrap();
        let rel = f
            .strip_prefix(&root)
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

/// The single caller of `fn_name(` sits inside the `arm` dispatch arm of server.rs.
fn only_caller_is_arm(fn_name: &str, arm: &str) {
    let call = format!(".{fn_name}(");
    let calls = hits(|l| squeeze(l).contains(&call) || l.trim_start().starts_with(&call));
    assert_eq!(calls.len(), 1, "{fn_name}: {calls:#?}");
    assert_eq!(calls[0].0, "host/src/server.rs");
    let src = std::fs::read_to_string(root().join("host/src/server.rs")).unwrap();
    let a = src.find(&format!("\"{arm}\" =>")).expect("arm");
    let c = src.find(&call).unwrap();
    let body = a + arm.len() + 4;
    let next = src[body..].find("\" =>").map(|i| i + body).unwrap();
    assert!(
        a < c && c < next,
        "{fn_name} is called inside the {arm} arm"
    );
}

#[test]
fn install_hook_has_exactly_one_call_site() {
    let all = hits(is_install_call);
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(all[0].0, "host/src/input_hook.rs");
    assert!(
        all[0].1.contains("hook.install_hook(mode, sink)"),
        "{all:?}"
    );
    only_caller_is_arm("start_hook", "inputhook.start");
}

#[test]
fn inject_has_exactly_one_call_site() {
    let all = hits(is_inject_call);
    assert_eq!(all.len(), 1, "{all:#?}");
    assert_eq!(all[0].0, "host/src/input_hook.rs");
    assert!(all[0].1.contains("prov.inject(e)"), "{all:?}");
    only_caller_is_arm("send_inject", "inputinject.send");
}

#[test]
fn the_scan_detects_planted_calls() {
    // Negative controls for the scanner.
    assert!(is_install_call(
        "    let _ = other.install_hook(HookMode::Grab, s);"
    ));
    assert!(is_install_call("p.map(InputHookProvider::install_hook)"));
    assert!(!is_install_call(
        "    fn install_hook(&self, mode: HookMode, sink: HookSink) -> Result<(), RpcError> {"
    ));
    assert!(!is_install_call("// x.install_hook( in a comment"));
    assert!(is_inject_call("        backend.inject(&ev)?;"));
    assert!(!is_inject_call(
        "    fn inject(&self, e: &InjectEvent) -> Result<(), RpcError> {"
    ));
    // A planted second call in a copy of the real source is found.
    let src = std::fs::read_to_string(root().join("host/src/input_hook.rs")).unwrap();
    let count = |s: &str| {
        production_part(s)
            .lines()
            .filter(|l| is_install_call(l))
            .count()
    };
    let planted = format!(
        "{src}\nfn x(h: &dyn InputHookProvider) {{ h.install_hook(HookMode::Listen, s); }}\n"
    );
    assert_eq!(
        count(&planted),
        count(&src) + 1,
        "scanner sees the planted call"
    );
}
