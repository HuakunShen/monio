//! Synthetic lab (SIMULATED): scenario vectors T01-T04 style plus auth and lifecycle.
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::{SyntheticProvider, parse_synthetic};
use monio_native_core::error::ErrorCode;
use monio_native_core::protocol::TargetRef;
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::json;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("mn-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn host(tag: &str, approve: Approve) -> (RunningHost, Arc<SyntheticProvider>, PathBuf) {
    let p = SyntheticProvider::lab(Duration::from_millis(5));
    let d = dir(tag);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve,
            granted_capabilities: vec!["screen.read".into(), "ui.act".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        p.clone(),
    )
    .unwrap();
    (h, p, d)
}
fn code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Rpc(r) => r.code,
        o => panic!("not rpc: {o}"),
    }
}
/// Targets are listed with unguessable refs; pick by app, then by approved title.
fn target(c: &mut Client, title: &str) -> TargetRef {
    for t in c.targets().unwrap() {
        if c.pick(&t.target).ok().and_then(|i| i.title).as_deref() == Some(title) {
            return t.target;
        }
    }
    panic!("no target {title}");
}
fn frame(c: &mut Client, sub: &str) -> (String, u64) {
    let (_, p) = c.next_frame(sub, 2000).unwrap();
    parse_synthetic(&p).unwrap()
}
fn raw_conn(d: &std::path::Path) -> monio_native_host::transport::Stream {
    monio_native_host::transport::connect_raw(d).unwrap()
}

#[test]
fn three_windows_are_isolated_and_each_has_its_own_marker() {
    let (h, _p, d) = host("iso", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let mut markers = vec![];
    for t in c.targets().unwrap() {
        c.pick(&t.target).unwrap();
        let s = c.subscribe(&t.target, 30).unwrap();
        markers.push(frame(&mut c, &s).0);
    }
    markers.sort();
    assert_eq!(markers, ["SRC-A", "SRC-B", "SRC-C"]);
    assert_eq!(h.hub.physical_captures_running(), 3);
}

#[test]
fn unapproved_target_yields_no_pixels() {
    let (_h, _p, d) = host("deny", Approve::None);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = c.targets().unwrap();
    assert!(
        t.iter().all(|x| x.title.is_none()),
        "titles hidden before approval"
    );
    assert_eq!(
        code(c.pick(&t[0].target).unwrap_err()),
        ErrorCode::ConsentNeeded
    );
    assert_eq!(
        code(c.subscribe(&t[0].target, 10).unwrap_err()),
        ErrorCode::NotAuthorized
    );
}

#[test]
fn app_scoped_approval_only_admits_that_app() {
    let (_h, _p, d) = host("app", Approve::Apps(vec!["FixtureTwo".into()]));
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let ok: Vec<_> = c
        .targets()
        .unwrap()
        .into_iter()
        .filter(|t| c.pick(&t.target).is_ok())
        .collect();
    assert_eq!(ok.len(), 1);
    assert_eq!(ok[0].app, "FixtureTwo");
}

#[test]
fn two_subscriptions_share_one_capture_and_last_release_stops_it() {
    let (h, _p, d) = host("share", Approve::All);
    let (mut c1, mut c2) = (
        Client::connect(&d, "one").unwrap(),
        Client::connect(&d, "two").unwrap(),
    );
    c1.open_session().unwrap();
    c2.open_session().unwrap();
    let (t1, t2) = (target(&mut c1, "Window A"), target(&mut c2, "Window A"));
    assert_ne!(t1, t2, "refs are per session");
    let (s1, s2) = (
        c1.subscribe(&t1, 60).unwrap(),
        c2.subscribe(&t2, 4).unwrap(),
    );
    assert_eq!(h.hub.physical_captures_running(), 1);
    assert_eq!(
        h.hub
            .physical_captures_started
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    frame(&mut c1, &s1);
    frame(&mut c2, &s2);
    // Another session cannot read my subscription.
    assert_eq!(
        code(c2.latest_frame(&s1).unwrap_err()),
        ErrorCode::NotAuthorized
    );
    drop(c1); // EOF releases session one's subscription; two keeps streaming
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(h.hub.physical_captures_running(), 1);
    frame(&mut c2, &s2);
    drop(c2);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(
        h.hub.physical_captures_running(),
        0,
        "system capture stops with the last reference"
    );
}

#[test]
fn slow_reader_gets_newest_frame_and_does_not_block_a_fast_reader() {
    let (_h, _p, d) = host("slow", Approve::All);
    let (mut fast, mut slow) = (
        Client::connect(&d, "fast").unwrap(),
        Client::connect(&d, "slow").unwrap(),
    );
    fast.open_session().unwrap();
    slow.open_session().unwrap();
    let t = target(&mut fast, "Window A");
    let ts = target(&mut slow, "Window A");
    let (sf, ss) = (
        fast.subscribe(&t, 120).unwrap(),
        slow.subscribe(&ts, 120).unwrap(),
    );
    let (_, first) = frame(&mut slow, &ss);
    std::thread::sleep(Duration::from_millis(400)); // slow consumer stalls
    let start = std::time::Instant::now();
    let (_, f1) = frame(&mut fast, &sf);
    let (_, f2) = frame(&mut fast, &sf);
    assert!(
        start.elapsed() < Duration::from_millis(500) && f2 > f1,
        "fast reader unaffected"
    );
    let (meta, p) = slow.next_frame(&ss, 2000).unwrap();
    let (_, newest) = parse_synthetic(&p).unwrap();
    assert!(
        newest > first + 10,
        "slow reader jumped to a recent frame, not the backlog"
    );
    assert!(meta.dropped_before > 10, "drops are reported, not silent");
}

#[test]
fn closed_and_reused_window_is_stale_with_no_pixels() {
    let (_h, p, d) = host("stale", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.read", "ui.act"])
        .unwrap();
    let t = target(&mut c, "Window A");
    let s = c.subscribe(&t, 30).unwrap();
    frame(&mut c, &s);
    p.reopen_same_title("A"); // same id and title, new incarnation
    assert_eq!(
        code(c.next_frame(&s, 200).unwrap_err()),
        ErrorCode::StaleTarget
    );
    assert_eq!(
        code(c.subscribe(&t, 30).unwrap_err()),
        ErrorCode::StaleTarget
    );
    let act = json!({"opId":"o1","target":t.0,"generation":1,"color":"blue"});
    assert_eq!(
        code(c.call("action.commit", act).unwrap_err()),
        ErrorCode::StaleTarget
    );
    let t2 = target(&mut c, "Window C"); // other windows keep working
    let s2 = c.subscribe(&t2, 30).unwrap();
    assert_eq!(frame(&mut c, &s2).0, "SRC-C");
}

#[test]
fn auth_version_framing_and_permission_probe() {
    let (_h, _p, d) = host("auth", Approve::All);
    let sock = d.join("host.sock");
    assert_eq!(
        code(Client::connect_with(&sock, "wrong", "x", 0).err().unwrap()),
        ErrorCode::NotAuthorized
    );
    let tok = std::fs::read_to_string(d.join("host.token")).unwrap();
    assert_eq!(
        code(Client::connect_with(&sock, &tok, "x", 99).err().unwrap()),
        ErrorCode::VersionMismatch
    );
    let mut raw = raw_conn(&d);
    monio_native_core::wire::write_frame(
        &mut raw,
        br#"{"jsonrpc":"2.0","id":"1","method":"targets.list"}"#,
    )
    .unwrap();
    let r = monio_native_core::wire::read_frame(&mut raw)
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&r).contains("notAuthorized"));
    use std::io::Write;
    let mut raw2 = raw_conn(&d);
    raw2.write_all(&u32::MAX.to_be_bytes()).unwrap(); // oversize prefix: dropped, nothing allocated
    assert!(
        monio_native_core::wire::read_frame(&mut raw2)
            .unwrap()
            .is_none()
    );
    let mut c = Client::connect(&d, "t").unwrap();
    let st = c
        .call("permissions.check", json!({"capability":"screen.read"}))
        .unwrap();
    assert_eq!(
        (st["state"].as_str(), st["evidence"].as_str()),
        (Some("granted"), Some("simulated"))
    );
    assert_eq!(
        c.call("permissions.check", json!({"capability":"input.control"}))
            .unwrap()["state"],
        "unknown"
    );
    assert_eq!(
        c.call("permissions.check", json!({"capability":"bogus"}))
            .unwrap()["state"],
        "unsupported"
    );
}

#[cfg(unix)]
#[test]
fn second_host_refused_and_dead_socket_reclaimed() {
    let (h, p, d) = host("dup", Approve::All);
    let e = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec![],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        p.clone(),
    )
    .err()
    .unwrap();
    assert_eq!(e.kind(), std::io::ErrorKind::AddrInUse);
    h.shutdown();
    // A leftover socket file with no listener is reclaimed, not trusted.
    drop(std::os::unix::net::UnixListener::bind(d.join("host.sock")).unwrap());
    assert!(d.join("host.sock").exists());
    let h2 = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: vec![],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        p,
    )
    .unwrap();
    Client::connect(&d, "t").unwrap();
    use std::os::unix::fs::PermissionsExt;
    assert_eq!(
        std::fs::metadata(&h2.socket).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(
        std::fs::metadata(&d).unwrap().permissions().mode() & 0o777,
        0o700
    );
}

#[test]
fn stop_closes_write_gate_and_dedupes_ops() {
    let (_h, _p, d) = host("stop", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.read", "ui.act"])
        .unwrap();
    let t = target(&mut c, "Window A");
    let a = json!({"opId":"op1","target":t.0,"generation":1,"color":"blue"});
    let r1 = c.call("action.commit", a.clone()).unwrap();
    assert_eq!(r1["counter"], 1);
    assert_eq!(
        c.call("action.commit", a.clone()).unwrap(),
        r1,
        "replay returns the result, no second effect"
    );
    let mut diff = a.clone();
    diff["color"] = "green".into();
    assert_eq!(
        code(c.call("action.commit", diff).unwrap_err()),
        ErrorCode::BadRequest
    );
    let stale = json!({"opId":"op2","target":t.0,"generation":7,"color":"blue"});
    assert_eq!(
        code(c.call("action.commit", stale).unwrap_err()),
        ErrorCode::NotAuthorized
    );
    c.subscribe(&t, 30).unwrap();
    assert_eq!(c.stop().unwrap()["releasedSubscriptions"], 1);
    let after = json!({"opId":"op3","target":t.0,"generation":2,"color":"blue"});
    assert_eq!(
        code(c.call("action.commit", after).unwrap_err()),
        ErrorCode::Stopped
    );
    assert_eq!(code(c.subscribe(&t, 30).unwrap_err()), ErrorCode::Stopped);
}

#[test]
fn reopened_window_never_serves_old_capture_to_new_subscriber() {
    let (h, p, d) = host("reopen", Approve::All);
    let (mut x, mut y) = (
        Client::connect(&d, "x").unwrap(),
        Client::connect(&d, "y").unwrap(),
    );
    x.open_session().unwrap();
    y.open_session().unwrap();
    let tx = target(&mut x, "Window A");
    let sx = x.subscribe(&tx, 30).unwrap();
    frame(&mut x, &sx);
    p.reopen_same_title("A");
    let ty = target(&mut y, "Window A");
    let sy = y.subscribe(&ty, 30).unwrap();
    let (meta, _) = y.next_frame(&sy, 2000).unwrap();
    assert_eq!(meta.target, ty, "meta carries the caller's own ref");
    assert_eq!(
        meta.stream_epoch, 4,
        "frames come from the new incarnation's capture"
    );
    // The old subscription was reaped when the incarnation died: no pixels, either way.
    let c = code(x.next_frame(&sx, 100).unwrap_err());
    assert!(
        matches!(c, ErrorCode::StaleTarget | ErrorCode::NotAuthorized),
        "{c:?}"
    );
    assert_eq!(
        h.hub.physical_captures_running(),
        1,
        "old capture torn down"
    );
}

#[test]
fn blocked_read_does_not_return_frame_after_window_closes() {
    let (_h, p, d) = host("race", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = target(&mut c, "Window A");
    let s = c.subscribe(&t, 1).unwrap(); // 1 fps: next frame is ~1s away
    frame(&mut c, &s);
    let p2 = p.clone();
    let th = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(300));
        p2.close("A");
    });
    let e = c.next_frame(&s, 3000).unwrap_err();
    th.join().unwrap();
    assert_eq!(code(e), ErrorCode::StaleTarget);
}

#[test]
fn refs_do_not_grow_on_repeated_listing_and_are_purged_with_the_session() {
    let (h, _p, d) = host("refs", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    for _ in 0..50 {
        c.targets().unwrap();
    }
    assert_eq!(h.hub.ref_count(), 3);
    drop(c);
    std::thread::sleep(Duration::from_millis(150));
    assert_eq!(h.hub.ref_count(), 0);
}

#[test]
fn shutdown_ends_live_sessions_and_captures() {
    let (h, _p, d) = host("down", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = target(&mut c, "Window A");
    c.subscribe(&t, 30).unwrap();
    let hub = h.hub.clone();
    h.shutdown();
    assert!(c.targets().is_err(), "connection is closed");
    assert_eq!(hub.physical_captures_running(), 0);
    assert!(!d.join("host.sock").exists() && !d.join("host.token").exists());
}

#[test]
fn oversize_request_id_and_op_cache_are_bounded() {
    let (_h, _p, d) = host("bound", Approve::All);
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "ui.act"])
        .unwrap();
    let t = target(&mut c, "Window A");
    for i in 0..256 {
        c.call(
            "action.commit",
            json!({"opId":format!("o{i}"),"target":t.0,"generation":1,"color":"blue"}),
        )
        .unwrap();
    }
    let e = c
        .call(
            "action.commit",
            json!({"opId":"x","target":t.0,"generation":1,"color":"blue"}),
        )
        .unwrap_err();
    assert_eq!(code(e), ErrorCode::ResourceLimit);
    let e = c
        .call(
            "action.commit",
            json!({"opId":"y".repeat(65),"target":t.0,"generation":1,"color":"blue"}),
        )
        .unwrap_err();
    assert_eq!(code(e), ErrorCode::BadRequest);
}
