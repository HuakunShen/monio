//! G12 owner rule: the library and host never raise an OS permission prompt. No request-style API symbol may appear
//! in native/ Rust (any line, comments included), nor in the code of any Swift helper the host spawns or the
//! libraries those helpers link. Swift GUI/embedder libraries that keep an explicit user-gesture request path are
//! PINNED below: a new file with a request symbol fails this test until it is reviewed and added on purpose.
//! The negative control plants a request call in a temp copy and asserts the scan reports it.
use std::path::{Path, PathBuf};

/// Built from pieces so this file never matches itself.
fn forbidden() -> Vec<String> {
    [
        ("CGRequest", "ScreenCaptureAccess"),
        ("CGRequest", "ListenEventAccess"),
        ("CGRequest", "PostEventAccess"),
        ("AXIsProcessTrusted", "WithOptions"),
        ("AXTrustedCheck", "OptionPrompt"),
        ("IOHIDRequest", "Access"),
        ("request", "Access"),
        ("request", "Authorization"),
        ("request", "Permission("),
        ("tcc", "util"),
        ("TCC", ".db"),
    ]
    .iter()
    .map(|(a, b)| format!("{a}{b}"))
    .collect()
}

/// Swift targets in the process chain of monio-host: every helper the host spawns and the libraries they link
/// (swift/Package.swift). MonioConsent is linked by monio-capture-helper and is checked separately (see below).
const HELPER_CLOSURE: &[&str] = &[
    "MonioCaptureHelper",
    "MonioCapture",
    "MonioDisplayHelper",
    "MonioEncodeHelper",
    "MonioInputHelper",
    "MonioAXRead",
    "MonioMenuHelper",
    "MonioRecordHelper",
    "MonioRecorder",
    "MonioRecordManifest",
    "MonioUITree",
    "MonioWindowHelper",
    "MonioWindowManageHelper",
];

/// Swift files that keep a user-gesture request path (GUI apps and embedder libraries, never spawned by the host).
const PINNED_SWIFT: &[&str] = &[
    "MonioCamera/CameraSource.swift",
    "MonioConsent/MonioConsent.swift",
    "MonioInput/EventTap.swift",
    "MonioInput/Injector.swift",
    "MonioMic/MicSource.swift",
    "MonioPermissionKit/PermissionsModel.swift",
    "MonioPermissionKit/SystemPermissionProbe.swift",
    "MonioSampleApp/App.swift",
    "MonioStudio/OtherPages.swift",
    "MonioStudio/OverviewAndPermissionsPages.swift",
];

fn files(dir: &Path, ext: &str, out: &mut Vec<PathBuf>) {
    let Ok(rd) = std::fs::read_dir(dir) else {
        return;
    };
    for e in rd.flatten() {
        let p = e.path();
        let name = e.file_name().to_string_lossy().to_string();
        if p.is_dir() {
            if !matches!(name.as_str(), "target" | ".build" | "node_modules")
                && !name.starts_with(".build")
            {
                files(&p, ext, out);
            }
        } else if p.extension().is_some_and(|x| x == ext) {
            out.push(p);
        }
    }
}

fn code_only(line: &str) -> &str {
    line.split("//").next().unwrap_or("")
}

fn hits(path: &Path, strip_comments: bool) -> Vec<String> {
    let text = std::fs::read_to_string(path).unwrap_or_default();
    let bad = forbidden();
    let mut v = vec![];
    for (i, l) in text.lines().enumerate() {
        let l = if strip_comments { code_only(l) } else { l };
        for b in &bad {
            if l.contains(b.as_str()) {
                v.push(format!("{}:{}: {b}", path.display(), i + 1));
            }
        }
    }
    v
}

/// Returns (violations, swift files with a request symbol in code, relative to swift/Sources).
fn scan(root: &Path) -> (Vec<String>, Vec<String>) {
    let mut violations = vec![];
    let mut rs = vec![];
    files(&root.join("native"), "rs", &mut rs);
    for f in rs {
        if f.file_name().is_some_and(|n| n == "no_request_api.rs") {
            continue;
        }
        violations.extend(hits(&f, false));
    }
    let src = root.join("swift/Sources");
    for t in HELPER_CLOSURE {
        let mut sw = vec![];
        files(&src.join(t), "swift", &mut sw);
        for f in &sw {
            violations.extend(hits(f, true));
            // The capture helper links MonioConsent: its interactive wrappers must never be called from the chain.
            let text = std::fs::read_to_string(f).unwrap_or_default();
            for (i, l) in text.lines().enumerate() {
                let l = code_only(l);
                if l.contains("MonioConsent.request") || l.contains("MonioConsent.openSettings") {
                    violations.push(format!(
                        "{}:{}: MonioConsent interactive call",
                        f.display(),
                        i + 1
                    ));
                }
            }
        }
    }
    let mut all = vec![];
    files(&src, "swift", &mut all);
    let mut with_request: Vec<String> = all
        .iter()
        .filter(|f| !hits(f, true).is_empty())
        .map(|f| {
            f.strip_prefix(&src)
                .unwrap()
                .to_string_lossy()
                .replace('\\', "/")
        })
        .collect();
    with_request.sort();
    (violations, with_request)
}

fn repo() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../..")
        .canonicalize()
        .unwrap()
}

#[test]
fn no_request_api_in_native_or_host_helper_chain() {
    let (violations, with_request) = scan(&repo());
    assert!(
        violations.is_empty(),
        "request-style API reachable:\n{}",
        violations.join("\n")
    );
    assert_eq!(
        with_request, PINNED_SWIFT,
        "Swift files with a request path changed; review (never in a helper the host spawns) before pinning"
    );
}

fn copy_tree(from: &Path, to: &Path, ext: &str) {
    let mut fs = vec![];
    files(from, ext, &mut fs);
    for f in fs {
        let dst = to.join(f.strip_prefix(from).unwrap());
        std::fs::create_dir_all(dst.parent().unwrap()).unwrap();
        std::fs::copy(&f, &dst).unwrap();
    }
}

#[test]
fn negative_control_planted_request_is_caught() {
    let root = repo();
    let tmp = std::env::temp_dir().join(format!("mn-g12-norequest-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    copy_tree(
        &root.join("native/host/src"),
        &tmp.join("native/host/src"),
        "rs",
    );
    copy_tree(
        &root.join("swift/Sources"),
        &tmp.join("swift/Sources"),
        "swift",
    );
    let (v0, w0) = scan(&tmp);
    assert!(v0.is_empty(), "clean copy must pass: {v0:?}");
    assert_eq!(w0, PINNED_SWIFT);

    let call = format!("CGRequest{}()", "ScreenCaptureAccess");
    let server = tmp.join("native/host/src/server.rs");
    let mut s = std::fs::read_to_string(&server).unwrap();
    s.push_str(&format!("\nfn planted() {{ unsafe {{ {call} }}; }}\n"));
    std::fs::write(&server, s).unwrap();
    let helper = tmp.join("swift/Sources/MonioWindowHelper/planted.swift");
    std::fs::write(&helper, format!("func planted() {{ _ = {call} }}\n")).unwrap();
    let consent = tmp.join("swift/Sources/MonioCaptureHelper/planted2.swift");
    std::fs::write(
        &consent,
        "func p() { _ = MonioConsent.request(\"screen.read\") }\n",
    )
    .unwrap();

    let (v, w) = scan(&tmp);
    let _ = std::fs::remove_dir_all(&tmp);
    assert!(v.iter().any(|x| x.contains("server.rs")), "{v:?}");
    assert!(v.iter().any(|x| x.contains("planted.swift")), "{v:?}");
    assert!(
        v.iter()
            .any(|x| x.contains("planted2.swift") && x.contains("MonioConsent")),
        "{v:?}"
    );
    assert_ne!(
        w, PINNED_SWIFT,
        "a new swift file with a request path must break the pin"
    );
}

/// No MCP tool can request, grant or open a permission (the registry's tool table is the MCP surface).
#[test]
fn no_permission_tool_over_mcp() {
    for g in monio_native_core::registry::GROUPS {
        for t in g.mcp_tools {
            assert!(!t.contains("permission"), "{t}");
        }
    }
    let mcp = std::fs::read_to_string(repo().join("native/client/src/mcp.rs")).unwrap();
    for m in [
        "permissions.open",
        "permissions.request",
        "permissions.grant",
        "permissions guide",
    ] {
        assert!(!mcp.contains(m), "mcp.rs must not reach `{m}`");
    }
}
