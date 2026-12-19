//! The unchanged `monio` CLI against an in-process host. SIMULATED provider.
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::Duration;

struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}
fn host(tag: &str, approve: Approve) -> (Work, PathBuf, RunningHost) {
    let w = std::env::temp_dir().join(format!("mcli-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&w);
    std::fs::create_dir_all(&w).unwrap();
    let rt = w.join("rt");
    let h = start(
        HostConfig {
            runtime_dir: rt.clone(),
            approve,
            granted_capabilities: vec!["screen.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: true,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(10)),
    )
    .unwrap();
    (Work(w), rt, h)
}
fn monio(rt: &Path, args: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_monio"))
        .arg("--runtime-dir")
        .arg(rt)
        .args(args)
        .output()
        .unwrap()
}
#[test]
fn monio_cli_reads_an_in_process_host() {
    let (w, rt, _h) = host("ok", Approve::All);
    let o = monio(&rt, &["status"]);
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    assert!(String::from_utf8_lossy(&o.stdout).contains("\"ok\":true"));
    assert!(monio(&rt, &["permissions"]).status.success());
    let o = monio(&rt, &["targets"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).lines().count(), 3);
    let f = w.0.join("f.bin");
    let o = monio(
        &rt,
        &["read", "1", "--out", f.to_str().unwrap(), "--count", "2"],
    );
    assert!(o.status.success(), "{}", String::from_utf8_lossy(&o.stderr));
    let text = String::from_utf8_lossy(&o.stdout);
    assert!(
        text.contains("frame 0:") && text.contains("frame 1:") && text.contains("status=live"),
        "{text}"
    );
    for n in 0..2 {
        let b = std::fs::read(w.0.join(format!("f.bin.{n}"))).unwrap();
        assert!(b.windows(5).any(|x| x == b"SRC-B"));
    }
    assert_eq!(monio(&rt, &["read", "99"]).status.code(), Some(1));
    assert_eq!(monio(&rt, &["bogus"]).status.code(), Some(2));
}
#[test]
fn monio_cli_gets_no_pixels_without_approval_and_fails_when_the_host_is_gone() {
    let (w, rt, h) = host("deny", Approve::None);
    let f = w.0.join("f.bin");
    let o = monio(&rt, &["read", "1", "--out", f.to_str().unwrap()]);
    assert_eq!(o.status.code(), Some(1));
    assert!(!f.exists());
    h.shutdown();
    assert_eq!(monio(&rt, &["status"]).status.code(), Some(1));
}
