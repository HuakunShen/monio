//! `start_with` with default options must behave exactly like `start` (SIMULATED provider).
use monio_native_core::capture::{Provider, SyntheticProvider};
use monio_native_host::{Approve, HostConfig, HostOptions, RunningHost, start, start_with};
use std::io::{ErrorKind, Result};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type Start = fn(HostConfig, Arc<dyn Provider>) -> Result<RunningHost>;
type StartWith = fn(HostConfig, Arc<dyn Provider>, HostOptions) -> Result<RunningHost>;
const START: Start = start;
const START_WITH: StartWith = start_with;

fn with_defaults(c: HostConfig, p: Arc<dyn Provider>) -> Result<RunningHost> {
    START_WITH(c, p, HostOptions::default())
}

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mo-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

fn cfg(d: &Path, token: Option<&str>) -> HostConfig {
    HostConfig {
        runtime_dir: d.into(),
        approve: Approve::None,
        granted_capabilities: vec![],
        token: token.map(String::from),
        preauth_ms: 0,
        lease_ms: 0,
        session_policy: None,
        require_challenge: false,
        peer_requirement: None,
    }
}

fn lab() -> Arc<dyn Provider> {
    SyntheticProvider::lab(Duration::from_millis(5))
}

#[test]
fn host_options_can_cross_threads() {
    fn check<T: Send + Sync + 'static>() {}
    check::<HostOptions>();
}

#[cfg(unix)]
#[test]
fn defaults_create_the_same_files_and_errors_as_start() {
    use std::os::unix::fs::PermissionsExt;
    let observe = |tag: &str, f: Start| {
        let d = dir(tag);
        let h = f(cfg(&d, None), lab()).unwrap();
        let mut files: Vec<_> = std::fs::read_dir(&d)
            .unwrap()
            .map(|e| {
                let e = e.unwrap();
                let mode = e.metadata().unwrap().permissions().mode();
                (e.file_name().into_string().unwrap(), mode)
            })
            .collect();
        files.sort();
        let busy = f(cfg(&d, None), lab()).err().unwrap().kind();
        h.shutdown();
        let short = f(cfg(&d, Some("short")), lab()).err().unwrap().kind();
        let left = d.join("host.sock").exists() || d.join("host.token").exists();
        let _ = std::fs::remove_dir_all(&d);
        (files, busy, short, left)
    };
    let a = observe("a", START);
    assert_eq!(a.0.len(), 3, "{a:?}");
    // The socket is private (0600) and the directory is 0700.
    let mode_of = |name: &str| a.0.iter().find(|(n, _)| n == name).map(|(_, m)| m & 0o777);
    assert_eq!(mode_of("host.sock"), Some(0o600), "{a:?}");
    assert_eq!(
        (a.1, a.2, a.3),
        (ErrorKind::AddrInUse, ErrorKind::InvalidInput, false)
    );
    assert_eq!(a, observe("b", with_defaults));
}

#[cfg(unix)]
#[test]
fn concurrent_starts_share_no_state_and_one_wins_per_directory() {
    let (same, gate) = (dir("same"), Arc::new(std::sync::Barrier::new(8)));
    let results: Vec<_> = (0..8)
        .map(|i| {
            let (same, gate) = (same.clone(), gate.clone());
            std::thread::spawn(move || {
                let own = dir(&format!("own{i}"));
                gate.wait();
                let f: Start = if i % 2 == 0 { START } else { with_defaults };
                (f(cfg(&same, None), lab()), f(cfg(&own, None), lab()), own)
            })
        })
        .collect::<Vec<_>>()
        .into_iter()
        .map(|t| t.join().unwrap())
        .collect();
    assert_eq!(results.iter().filter(|r| r.0.is_ok()).count(), 1);
    for (shared, own, d) in results {
        if let Err(e) = shared {
            assert_eq!(e.kind(), ErrorKind::AddrInUse);
        }
        own.unwrap().shutdown();
        let _ = std::fs::remove_dir_all(d);
    }
    let _ = std::fs::remove_dir_all(&same);
}

#[cfg(not(unix))]
#[test]
fn both_entry_points_are_unsupported_and_create_nothing() {
    for (tag, f) in [("a", START), ("b", with_defaults as Start)] {
        let d = dir(tag);
        let e = f(cfg(&d, None), lab()).err().unwrap();
        assert_eq!(e.kind(), ErrorKind::Unsupported);
        assert!(!d.exists());
    }
}
