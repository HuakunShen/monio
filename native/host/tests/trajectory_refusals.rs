#![cfg(all(
    unix,
    feature = "trajectory",
    feature = "input-control",
    feature = "window"
))]
//! Group `trajectory` refusal matrix (SIMULATED providers). Every refusal is a typed code + reason; none changes the
//! trajectory directory.
#[path = "trajectory_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::trajectory::Limits;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use support::*;

fn code_reason(e: &monio_native_core::RpcError) -> (ErrorCode, Option<&str>) {
    (e.code, e.reason.as_deref())
}

#[test]
fn no_grant_is_not_granted_and_nothing_is_written() {
    let h = host(
        "nogrant",
        Opts {
            grant: vec!["metadata.list", "target.select", "screen.read"],
            ..Default::default()
        },
    );
    let mut c = h.client("nogrant");
    let r = open(&mut c, &["trajectory.record", "artifact.export"]);
    assert_eq!(r["deniedReasons"]["trajectory.record"], "notGranted", "{r}");
    let e = rpc_err(c.call("trajectory.start", json!({})));
    assert_eq!(
        code_reason(&e),
        (ErrorCode::NotAuthorized, Some("notGranted"))
    );
    for m in [
        "trajectory.stop",
        "trajectory.state",
        "trajectory.export",
        "trajectory.discard",
    ] {
        let e = rpc_err(c.call(m, json!({"trajId": "00"})));
        assert_eq!(e.code, ErrorCode::NotAuthorized, "{m}");
    }
    assert_eq!(h.names(), ["owner.lock"]);
}

#[test]
fn unconfigured_group_is_backend_unavailable() {
    let h = host(
        "nocfg",
        Opts {
            configured: false,
            ..Default::default()
        },
    );
    let mut c = h.client("nocfg");
    let d = c.describe().unwrap();
    assert_eq!(group(&d, "trajectory")["state"], "backendUnavailable");
    let r = open(&mut c, &["trajectory.record"]);
    assert_eq!(
        r["deniedReasons"]["trajectory.record"], "backendUnavailable",
        "{r}"
    );
    let e = rpc_err(c.call("trajectory.start", json!({})));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
}

#[test]
fn no_directory_is_storage_unavailable() {
    let h = host(
        "nodir",
        Opts {
            dir: false,
            ..Default::default()
        },
    );
    let mut c = h.client("nodir");
    let r = open(&mut c, &["trajectory.record"]);
    assert_eq!(
        r["deniedReasons"]["trajectory.record"], "storageUnavailable",
        "{r}"
    );
    let d = c.describe().unwrap();
    assert_eq!(group(&d, "trajectory")["reason"], "storageUnavailable");
}

#[test]
fn existing_insecure_directory_is_refused_and_never_changed() {
    let base = scratch("insec");
    let d = base.join("open");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
    let h = host(
        "insec2",
        Opts {
            traj_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c = h.client("insec");
    let r = open(&mut c, &["trajectory.record"]);
    assert_eq!(
        r["deniedReasons"]["trajectory.record"], "storageUnavailable",
        "{r}"
    );
    let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o755, "an existing directory is never re-moded");
    assert!(names(&d).is_empty(), "nothing written, not even owner.lock");
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn symlinked_directory_is_refused() {
    let base = scratch("sym");
    let real = base.join("real");
    private_dir(&real);
    let link = base.join("link");
    std::os::unix::fs::symlink(&real, &link).unwrap();
    let h = host(
        "sym2",
        Opts {
            traj_dir: Some(link),
            ..Default::default()
        },
    );
    let mut c = h.client("sym");
    let r = open(&mut c, &["trajectory.record"]);
    assert_eq!(
        r["deniedReasons"]["trajectory.record"], "storageUnavailable",
        "{r}"
    );
    assert!(names(&real).is_empty());
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn missing_directory_is_created_private() {
    let base = scratch("mk");
    let d = base.join("new/traj");
    let h = host(
        "mk2",
        Opts {
            traj_dir: Some(d.clone()),
            ..Default::default()
        },
    );
    let mut c = h.client("mk");
    let r = open(&mut c, &["trajectory.record"]);
    assert_eq!(r["granted"], json!(["trajectory.record"]), "{r}");
    let mode = std::fs::metadata(&d).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    drop(c);
    drop(h);
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn second_concurrent_start_is_busy_in_the_same_or_another_session() {
    let h = host("busy", Opts::default());
    let mut a = h.client("busy-a");
    let mut b = h.client("busy-b");
    ready(&mut a);
    ready(&mut b);
    let id = start(&mut a, json!({}));
    assert_eq!(
        code_reason(&rpc_err(a.call("trajectory.start", json!({})))),
        (ErrorCode::Busy, Some("alreadyActive"))
    );
    assert_eq!(
        code_reason(&rpc_err(b.call("trajectory.start", json!({})))),
        (ErrorCode::Busy, Some("alreadyActive"))
    );
    // After a stop, a new one may start.
    a.call("trajectory.stop", json!({"trajId": id})).unwrap();
    start(&mut b, json!({}));
}

#[test]
fn another_sessions_trajectory_is_not_found() {
    let h = host("other", Opts::default());
    let mut a = h.client("other-a");
    let mut b = h.client("other-b");
    ready(&mut a);
    ready(&mut b);
    let id = start(&mut a, json!({}));
    for m in [
        "trajectory.state",
        "trajectory.stop",
        "trajectory.export",
        "trajectory.discard",
    ] {
        let e = rpc_err(b.call(m, json!({"trajId": id})));
        assert_eq!(
            code_reason(&e),
            (ErrorCode::NotFound, Some("unknownTrajectory")),
            "{m}"
        );
    }
    // b's state without an id shows no trajectory of a.
    let s = b.call("trajectory.state", json!({})).unwrap();
    assert!(s["trajectory"].is_null(), "{s}");
    assert_eq!(state(&mut a, &id)["state"], "active");
}

#[test]
fn export_without_artifact_export_is_not_granted() {
    let h = host("noexp", Opts::default());
    let mut c = h.client("noexp");
    let caps: Vec<&str> = ALL
        .iter()
        .copied()
        .filter(|c| *c != "artifact.export")
        .collect();
    ready_with(&mut c, &caps);
    let id = start(&mut c, json!({}));
    let e = rpc_err(c.call("trajectory.export", json!({"trajId": id})));
    assert_eq!(
        code_reason(&e),
        (ErrorCode::NotAuthorized, Some("notGranted"))
    );
    assert!(e.message.contains("artifact.export"));
    assert_eq!(h.policy_calls.load(std::sync::atomic::Ordering::SeqCst), 0);
    assert!(h.dir.join(format!("{id}.partial")).is_dir());
}

#[test]
fn export_is_denied_by_policy_missing_policy_and_panicking_policy() {
    let deny = host(
        "pdeny",
        Opts {
            policy: Some(false),
            ..Default::default()
        },
    );
    let none = host(
        "pnone",
        Opts {
            policy: None,
            ..Default::default()
        },
    );
    let panics = host(
        "ppanic",
        Opts {
            policy_fn: Some(Arc::new(|_: &monio_native_host::ExportRequest| -> bool {
                panic!("test policy failure")
            })),
            ..Default::default()
        },
    );
    for h in [&deny, &none, &panics] {
        let mut c = h.client("pol");
        ready(&mut c);
        let id = start(&mut c, json!({}));
        c.call("window.list", json!({})).unwrap();
        let e = rpc_err(c.call("trajectory.export", json!({"trajId": id})));
        assert_eq!(
            code_reason(&e),
            (ErrorCode::NotAuthorized, Some("exportDenied"))
        );
        // Nothing changed: still active, still partial, no .traj.
        assert_eq!(state(&mut c, &id)["state"], "active");
        assert!(h.dir.join(format!("{id}.partial")).is_dir());
        assert!(!h.dir.join(format!("{id}.traj")).exists());
    }
    assert_eq!(
        deny.policy_calls.load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    assert_eq!(
        group(&none.client("d").describe().unwrap(), "trajectory")["exportPolicy"],
        false
    );
}

#[test]
fn a_stopped_session_cannot_start_export_or_discard() {
    let h = host("stopped", Opts::default());
    let mut c = h.client("stopped");
    ready(&mut c);
    let id = start(&mut c, json!({}));
    c.call("session.stop", json!({})).unwrap();
    for m in ["trajectory.export", "trajectory.discard", "trajectory.stop"] {
        let e = rpc_err(c.call(m, json!({"trajId": id})));
        assert_eq!(
            code_reason(&e),
            (ErrorCode::Stopped, Some("sessionStopped")),
            "{m}"
        );
    }
    let e = rpc_err(c.call("trajectory.start", json!({})));
    assert_eq!(
        code_reason(&e),
        (ErrorCode::Stopped, Some("sessionStopped"))
    );
    assert_eq!(
        h.names(),
        ["owner.lock"],
        "deleted at session stop, never exported"
    );
}

#[test]
fn bad_options_and_limits_are_refused() {
    let h = host(
        "opts",
        Opts {
            limits: Limits {
                max_turns: 10,
                max_bytes: 100_000,
            },
            ..Default::default()
        },
    );
    let mut c = h.client("opts");
    ready(&mut c);
    for (p, want) in [
        (
            json!({"options": {"typedText": "plain"}}),
            (ErrorCode::NotAuthorized, "typedTextNotAllowed"),
        ),
        (
            json!({"options": {"typedText": "sha256"}}),
            (ErrorCode::NotAuthorized, "typedTextNotAllowed"),
        ),
        (
            json!({"options": {"screenshots": "beforeAfter"}}),
            (ErrorCode::Unsupported, "notSupported"),
        ),
        (
            json!({"options": {"screenshots": "display"}}),
            (ErrorCode::BadRequest, "badParams"),
        ),
        (
            json!({"maxTurns": 11}),
            (ErrorCode::BadRequest, "limitAboveCeiling"),
        ),
        (
            json!({"maxBytes": 100_001}),
            (ErrorCode::BadRequest, "limitAboveCeiling"),
        ),
        (json!({"maxTurns": 0}), (ErrorCode::BadRequest, "badParams")),
        (
            json!({"maxTurns": "5"}),
            (ErrorCode::BadRequest, "badParams"),
        ),
    ] {
        let e = rpc_err(c.call("trajectory.start", p.clone()));
        assert_eq!(code_reason(&e), (want.0, Some(want.1)), "{p}");
    }
    assert_eq!(h.names(), ["owner.lock"]);
    let r = c.call("trajectory.start", json!({"maxTurns": 5})).unwrap();
    assert_eq!(r["limits"]["maxTurns"], 5);
}

#[test]
fn two_hosts_cannot_share_one_trajectory_directory() {
    let a = host("lock-a", Opts::default());
    let b = host(
        "lock-b",
        Opts {
            traj_dir: Some(a.dir.clone()),
            ..Default::default()
        },
    );
    let mut c = b.client("lock");
    let d = c.describe().unwrap();
    let g = group(&d, "trajectory");
    assert_eq!(g["state"], "backendUnavailable");
    assert_eq!(g["reason"], "storageUnavailable", "{g}");
    let mut ca = a.client("lock-a");
    ready(&mut ca);
    start(&mut ca, json!({}));
}

#[test]
fn adopting_a_partial_is_not_supported() {
    let h = host("adopt", Opts::default());
    let mut c = h.client("adopt");
    ready(&mut c);
    let e = rpc_err(c.call(
        "trajectory.export",
        json!({"trajId": "0011223344556677", "adoptPartial": true}),
    ));
    assert_eq!(
        code_reason(&e),
        (ErrorCode::Unsupported, Some("notSupported"))
    );
}
