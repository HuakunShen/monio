#![cfg(feature = "display")]
#![allow(clippy::result_large_err)]
//! Persistence and process hygiene of group `display` (SIMULATED host child): the screenshot is returned, never
//! written by the host, and a kill -9 leaves nothing of it behind.
mod display_support;
use display_support::*;
use serde_json::json;
use std::collections::BTreeSet;
use std::path::Path;

fn files(dir: &Path) -> BTreeSet<String> {
    fn walk(d: &Path, prefix: &str, out: &mut BTreeSet<String>) {
        for e in std::fs::read_dir(d).into_iter().flatten().flatten() {
            let n = format!("{prefix}/{}", e.file_name().to_string_lossy());
            if e.path().is_dir() {
                walk(&e.path(), &n, out);
            } else {
                out.insert(n);
            }
        }
    }
    let mut s = BTreeSet::new();
    walk(dir, "", &mut s);
    s
}

#[test]
fn capture_writes_nothing_and_kill9_leaves_nothing() {
    let mut h = host();
    let before = files(&h.base);
    assert!(
        !before.is_empty(),
        "runtime dir has its socket/lock/token: {before:?}"
    );
    {
        let mut c = session(&h);
        for id in ["1", "2", "3"] {
            let _ = shot(&mut c, id, Some(region(0, 0, 32, 32)));
        }
        // Nothing but the host's own files exists while the images are in the caller's hands.
        assert_eq!(files(&h.base), before, "capture created a file");
    }
    let pid = h.child.id() as i32;
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let _ = h.child.wait();
    let after = files(&h.base);
    assert_eq!(
        after, before,
        "a kill -9 host left or created files (an image persisted?)"
    );
    assert!(
        after
            .iter()
            .all(|f| !f.ends_with(".png") && !f.ends_with(".jpg") && !f.ends_with(".jpeg")),
        "{after:?}"
    );
}

#[test]
fn host_child_is_gone_after_the_test_hygiene_guard() {
    // HostChild reaps on drop; this asserts the pid really is gone (no leaked monio-host of ours).
    let h = host();
    let pid = h.child.id() as i32;
    let mut c = session(&h);
    c.call("display.list", json!({})).unwrap();
    drop(c);
    drop(h);
    assert!(
        unsafe { libc::kill(pid, 0) } != 0,
        "monio-host {pid} still alive"
    );
}
