//! Tests closing the deferred review items (SIMULATED provider). Names carry the DEF id.
use monio_native_client::{Client, ClientError, DataChannel};
use monio_native_core::capture::{Provider, Sink, SourceDesc, SyntheticProvider, parse_synthetic};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::json;
use std::any::Any;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};

fn dir(tag: &str) -> PathBuf {
    let d = std::env::temp_dir().join(format!("md-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}
fn cfg(d: &std::path::Path) -> HostConfig {
    HostConfig {
        runtime_dir: d.to_path_buf(),
        approve: Approve::All,
        granted_capabilities: vec!["screen.read".into(), "ui.act".into()],
        token: None,
        preauth_ms: 0,
        lease_ms: 0,
        session_policy: None,
        target_policy: None,
        require_challenge: false,
        peer_requirement: None,
    }
}
fn host(tag: &str, p: Arc<dyn Provider>) -> (RunningHost, PathBuf) {
    let d = dir(tag);
    (start(cfg(&d), p).unwrap(), d)
}
fn lab() -> Arc<SyntheticProvider> {
    SyntheticProvider::lab(Duration::from_millis(5))
}
fn code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Rpc(r) => r.code,
        o => panic!("not rpc: {o}"),
    }
}
fn first_target(c: &mut Client) -> monio_native_core::protocol::TargetRef {
    let t = c.targets().unwrap().remove(0).target;
    c.pick(&t).unwrap();
    t
}

/// Wraps a provider and makes `start` slow, like ScreenCaptureKit can be.
struct Slow(Arc<SyntheticProvider>);
impl Provider for Slow {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn list(&self) -> Vec<SourceDesc> {
        self.0.list()
    }
    fn start(&self, id: &str, inc: u64, sink: Sink) -> Result<Box<dyn Any + Send>, RpcError> {
        std::thread::sleep(Duration::from_millis(700));
        self.0.start(id, inc, sink)
    }
}

#[test]
fn def_stop_3_host_side_stop_preempts_a_blocked_read() {
    let (h, d) = host("stop-host", lab());
    let mut c = Client::connect(&d, "t").unwrap();
    let sid = c.open_session().unwrap();
    let t = first_target(&mut c);
    let sub = c.subscribe(&t, 1).unwrap();
    c.next_frame(&sub, 2000).unwrap();
    let hh = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        assert!(h.stop_session(&sid));
        h
    });
    let t0 = Instant::now();
    let e = c
        .call(
            "capture.next",
            json!({"subscription": sub, "timeoutMs": 9000}),
        )
        .unwrap_err();
    assert!(
        t0.elapsed() < Duration::from_millis(1500),
        "stop did not wait for the 9 s read"
    );
    assert_eq!(code(e), ErrorCode::Stopped);
    let h = hh.join().unwrap();
    assert_eq!(h.hub.physical_captures_running(), 0);
}

#[test]
fn def_stop_3_client_stop_is_not_queued_behind_a_blocked_read() {
    use monio_native_core::wire::{read_frame, write_frame};
    let (_h, d) = host("stop-wire", lab());
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = first_target(&mut c);
    let sub = c.subscribe(&t, 1).unwrap();
    c.next_frame(&sub, 2000).unwrap();
    // Pipeline a long read and then a stop on the same connection through the raw wire.
    let tok = std::fs::read_to_string(d.join("host.token")).unwrap();
    let mut raw = raw_conn(&d);
    let send = |raw: &mut monio_native_host::transport::Stream, v: serde_json::Value| {
        write_frame(raw, v.to_string().as_bytes()).unwrap()
    };
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"1","method":"host.hello","params":{"token":tok,"major":0,"minor":1,"clientName":"raw"}}),
    );
    read_frame(&mut raw).unwrap().unwrap();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"2","method":"session.open","params":{"request":["metadata.list","target.select","screen.read"]}}),
    );
    read_frame(&mut raw).unwrap().unwrap();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"3","method":"targets.list"}),
    );
    let l: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut raw).unwrap().unwrap()).unwrap();
    let tref = l["result"]["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"4","method":"targets.pick","params":{"target":tref}}),
    );
    read_frame(&mut raw).unwrap().unwrap();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"5","method":"capture.subscribe","params":{"target":tref,"maxFps":1}}),
    );
    let s: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut raw).unwrap().unwrap()).unwrap();
    let sid = s["result"]["subscription"].as_str().unwrap().to_string();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"6","method":"capture.next","params":{"subscription":sid,"timeoutMs":10000}}),
    );
    // drain the immediately available first frame so the next read really blocks
    std::thread::sleep(Duration::from_millis(50));
    let _ = read_frame(&mut raw).unwrap();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"7","method":"capture.next","params":{"subscription":sid,"timeoutMs":10000}}),
    );
    std::thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    send(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"8","method":"session.stop"}),
    );
    let r7: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut raw).unwrap().unwrap()).unwrap();
    let r8: serde_json::Value =
        serde_json::from_slice(&read_frame(&mut raw).unwrap().unwrap()).unwrap();
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "stop took effect out of band"
    );
    assert_eq!(r7["error"]["data"]["code"], "stopped");
    assert_eq!(r8["result"]["stopped"], true);
}

#[test]
fn def_lock_4_slow_provider_start_does_not_block_other_sessions() {
    let (_h, d) = host("slowstart", Arc::new(Slow(lab())));
    let mut a = Client::connect(&d, "a").unwrap();
    let mut b = Client::connect(&d, "b").unwrap();
    a.open_session().unwrap();
    b.open_session().unwrap();
    let ta = first_target(&mut a);
    let th = std::thread::spawn(move || {
        let t0 = Instant::now();
        a.subscribe(&ta, 30).unwrap();
        t0.elapsed()
    });
    std::thread::sleep(Duration::from_millis(100));
    let t0 = Instant::now();
    for _ in 0..20 {
        b.targets().unwrap();
    }
    assert!(
        t0.elapsed() < Duration::from_millis(400),
        "other session served during a 700 ms start"
    );
    assert!(th.join().unwrap() >= Duration::from_millis(600));
}

#[test]
fn def_barrier_5_resubscribe_never_sees_old_capture_frames() {
    let (_h, d) = host("barrier", lab());
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = first_target(&mut c);
    let s1 = c.subscribe(&t, 120).unwrap();
    let mut last = 0;
    for _ in 0..30 {
        last = parse_synthetic(&c.next_frame(&s1, 2000).unwrap().1)
            .unwrap()
            .1;
    }
    c.call("capture.unsubscribe", json!({"subscription": s1}))
        .unwrap();
    let s2 = c.subscribe(&t, 120).unwrap();
    let mut prev = 0;
    for i in 0..15 {
        let seq = parse_synthetic(&c.next_frame(&s2, 2000).unwrap().1)
            .unwrap()
            .1;
        assert!(seq > prev, "monotonic within the new capture");
        if i == 0 {
            assert!(seq < last, "new capture restarted its own sequence");
        }
        prev = seq;
    }
}

#[test]
fn def_fresh_6_frames_carry_age_status_and_honor_max_age() {
    let (_h, d) = host("fresh", lab());
    let mut c = Client::connect(&d, "t").unwrap();
    c.open_session().unwrap();
    let t = first_target(&mut c);
    let r = c
        .call("capture.subscribe", json!({"target": t.0, "maxFps": 1}))
        .unwrap();
    assert_eq!(
        r["streamEpoch"], 1,
        "subscribe reports the real stream epoch"
    );
    let sub = r["subscription"].as_str().unwrap().to_string();
    let (m, _) = c.next_frame(&sub, 2000).unwrap();
    assert_eq!(m.status, "live");
    std::thread::sleep(Duration::from_millis(300));
    let l = c
        .call(
            "capture.latest",
            json!({"subscription": sub, "maxAgeMs": 10}),
        )
        .unwrap_err();
    assert_eq!(
        code(l),
        ErrorCode::StaleFrame,
        "a 300 ms old cache fails maxAgeMs=10"
    );
    let ok = c
        .call(
            "capture.latest",
            json!({"subscription": sub, "maxAgeMs": 5000}),
        )
        .unwrap();
    assert!(ok["meta"]["ageMs"].as_u64().unwrap() >= 250);
}

#[test]
fn def_conn_8_preauth_deadline_health_and_limits() {
    let d = dir("conn");
    let mut cf = cfg(&d);
    cf.preauth_ms = 300;
    let h = start(cf, lab()).unwrap();
    // A client that sends one byte and stalls is cut off by the total deadline.
    use std::io::{Read, Write};
    let mut raw = raw_conn(&d);
    raw.write_all(&[0]).unwrap();
    let _ = raw.set_read_timeout(Some(Duration::from_secs(3))); // may be EINVAL once the peer closed
    let t0 = Instant::now();
    let mut buf = [0u8; 1];
    assert_eq!(raw.read(&mut buf).unwrap_or(0), 0, "connection closed");
    assert!(t0.elapsed() < Duration::from_secs(2));
    // host.health reveals nothing about other clients.
    let mut c = Client::connect(&d, "t").unwrap();
    let hl = c.call("host.health", json!({})).unwrap();
    assert!(hl.get("connections").is_none() && hl.get("physicalCaptures").is_none());
    drop(h);
}

#[test]
fn def_authz_2_capabilities_are_enforced_per_session() {
    let (_h, d) = host("caps", lab());
    let mut c = Client::connect(&d, "t").unwrap();
    // Default session: may list and pick, but has no screen.read.
    let r = c.call("session.open", json!({})).unwrap();
    assert_eq!(r["granted"], json!(["metadata.list", "target.select"]));
    let t = first_target(&mut c);
    assert_eq!(
        code(c.subscribe(&t, 10).unwrap_err()),
        ErrorCode::NotAuthorized
    );
    let mut c2 = Client::connect(&d, "t2").unwrap();
    let r = c2
        .call(
            "session.open",
            json!({"request": ["metadata.list", "screen.read", "input.control"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], json!(["metadata.list", "screen.read"]));
    assert_eq!(
        r["denied"],
        json!(["input.control"]),
        "host ceiling does not grant input.control"
    );
    assert_eq!(
        code(c2.pick(&t).unwrap_err()),
        ErrorCode::NotAuthorized,
        "no target.select requested"
    );
    let mut c3 = Client::connect(&d, "t3").unwrap();
    assert_eq!(
        code(
            c3.call("session.open", json!({"request": ["bogus"]}))
                .unwrap_err()
        ),
        ErrorCode::BadRequest
    );
    // Actions need ui.act.
    let t3 = {
        c3.call(
            "session.open",
            json!({"request": ["metadata.list", "target.select"]}),
        )
        .unwrap();
        first_target(&mut c3)
    };
    let a = json!({"opId":"o","target":t3.0,"generation":1,"color":"blue"});
    assert_eq!(
        code(c3.call("action.commit", a).unwrap_err()),
        ErrorCode::NotAuthorized
    );
}

#[test]
fn def_auth_1_token_over_fd_means_no_token_file_and_client_checks_the_endpoint() {
    let d = dir("auth1");
    let mut cf = cfg(&d);
    cf.token = Some("t".repeat(64));
    let h = start(cf, lab()).unwrap();
    assert!(
        !d.join("host.token").exists(),
        "embedder-supplied token is never written to disk"
    );
    let sock = d.join("host.sock");
    Client::connect_with(&sock, &"t".repeat(64), "x", 0).unwrap();
    assert_eq!(
        code(Client::connect_with(&sock, "nope", "x", 0).err().unwrap()),
        ErrorCode::NotAuthorized
    );
    // The client refuses a loosely-permissioned runtime dir (an impostor could own the path).
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o755)).unwrap();
        let e = Client::connect_with(&sock, &"t".repeat(64), "x", 0)
            .err()
            .unwrap();
        assert!(matches!(e, ClientError::Protocol(m) if m.contains("untrusted")));
        std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    }
    drop(h);
}

// ---- final-gate review (round 1): subscribe/start races -------------------------------

use std::collections::VecDeque;
use std::sync::Mutex;
use std::sync::mpsc::{Receiver, channel};

type SubJob = (
    std::thread::JoinHandle<(Client, Result<String, ClientError>)>,
    String,
);

enum Plan {
    Immediate,
    BlockOk(Receiver<()>),
    BlockErr(Receiver<()>),
}
/// Provider whose Nth `start` follows a script, so races are deterministic.
struct Gated {
    inner: Arc<SyntheticProvider>,
    plans: Mutex<VecDeque<Plan>>,
}
impl Provider for Gated {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn list(&self) -> Vec<SourceDesc> {
        self.inner.list()
    }
    fn start(&self, id: &str, inc: u64, sink: Sink) -> Result<Box<dyn Any + Send>, RpcError> {
        let plan = self
            .plans
            .lock()
            .unwrap()
            .pop_front()
            .unwrap_or(Plan::Immediate);
        match plan {
            Plan::Immediate => self.inner.start(id, inc, sink),
            Plan::BlockOk(rx) => {
                let _ = rx.recv();
                self.inner.start(id, inc, sink)
            }
            Plan::BlockErr(rx) => {
                let _ = rx.recv();
                Err(RpcError::new(
                    ErrorCode::Busy,
                    "capture.start",
                    "scripted start failure",
                ))
            }
        }
    }
}
fn gated(tag: &str, plans: Vec<Plan>) -> (RunningHost, PathBuf) {
    host(
        tag,
        Arc::new(Gated {
            inner: lab(),
            plans: Mutex::new(plans.into()),
        }),
    )
}
fn spawn_sub(d: &std::path::Path, name: &str) -> SubJob {
    let mut c = Client::connect(d, name).unwrap();
    let sid = c.open_session().unwrap();
    let t = first_target(&mut c);
    (
        std::thread::spawn(move || {
            let r = c.subscribe(&t, 60);
            (c, r)
        }),
        sid,
    )
}

#[test]
fn start_late_failure_does_not_destroy_a_successor_entry() {
    let (gate, rx) = channel::<()>();
    let (h, d) = gated("late-fail", vec![Plan::BlockErr(rx), Plan::Immediate]);
    let (x, xs) = spawn_sub(&d, "x");
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.stop_session(&xs)); // X leaves while its start is still in flight
    let mut y = Client::connect(&d, "y").unwrap();
    y.open_session().unwrap();
    let ty = first_target(&mut y);
    let sy = y.subscribe(&ty, 60).unwrap(); // successor entry, immediate start
    gate.send(()).unwrap(); // X's start now fails late
    let (_c, rx_) = x.join().unwrap();
    assert!(rx_.is_err());
    assert!(
        parse_synthetic(&y.next_frame(&sy, 2000).unwrap().1).is_some(),
        "Y still streams"
    );
    assert_eq!(h.hub.physical_captures_running(), 1);
}

#[test]
fn start_late_success_does_not_replace_a_successor_capture() {
    let (gate, rx) = channel::<()>();
    let (h, d) = gated("late-ok", vec![Plan::BlockOk(rx), Plan::Immediate]);
    let (x, xs) = spawn_sub(&d, "x");
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.stop_session(&xs));
    let mut y = Client::connect(&d, "y").unwrap();
    y.open_session().unwrap();
    let ty = first_target(&mut y);
    let sy = y.subscribe(&ty, 60).unwrap();
    gate.send(()).unwrap();
    let (_c, rx_) = x.join().unwrap();
    assert_eq!(code(rx_.unwrap_err()), ErrorCode::Stopped);
    assert!(
        parse_synthetic(&y.next_frame(&sy, 2000).unwrap().1).is_some(),
        "Y still streams"
    );
    assert_eq!(
        h.hub.physical_captures_running(),
        1,
        "X's orphan capture was dropped"
    );
}

#[test]
fn joiner_during_failing_start_never_gets_a_dead_subscription() {
    let (gate, rx) = channel::<()>();
    let (h, d) = gated("joiner", vec![Plan::BlockErr(rx), Plan::Immediate]);
    let (x, _xs) = spawn_sub(&d, "x");
    std::thread::sleep(Duration::from_millis(150));
    let (z, _zs) = spawn_sub(&d, "z"); // joins while X's start is in flight
    std::thread::sleep(Duration::from_millis(150));
    gate.send(()).unwrap();
    let (_cx, rx_x) = x.join().unwrap();
    let (mut cz, rz) = z.join().unwrap();
    assert!(rx_x.is_err(), "the starter sees its own failure");
    let sub = rz.expect("joiner retried and got a live subscription, not a dead one");
    assert!(parse_synthetic(&cz.next_frame(&sub, 2000).unwrap().1).is_some());
    assert_eq!(h.hub.physical_captures_running(), 1);
}

#[test]
fn stop_racing_subscribe_leaves_no_capture_behind() {
    let (gate, rx) = channel::<()>();
    let (h, d) = gated("stop-race", vec![Plan::BlockOk(rx)]);
    let (x, xs) = spawn_sub(&d, "x");
    std::thread::sleep(Duration::from_millis(150));
    assert!(h.stop_session(&xs)); // host-side stop while subscribe is mid-start
    gate.send(()).unwrap();
    let (_c, r) = x.join().unwrap();
    assert_eq!(code(r.unwrap_err()), ErrorCode::Stopped);
    assert_eq!(h.hub.physical_captures_running(), 0);
}

#[test]
fn token_shorter_than_32_bytes_is_refused() {
    let d = dir("shorttok");
    let mut cf = cfg(&d);
    cf.token = Some(String::new());
    assert!(start(cf, lab()).is_err());
}

#[test]
fn stopped_session_cannot_be_closed_and_reopened() {
    let d = dir("stopsticky");
    let h = host("stopsticky", lab());
    let _ = d;
    let mut c = Client::connect(&h.1, "c").unwrap();
    let sid = c.open_session().unwrap();
    assert!(h.0.stop_session(&sid));
    let e = c.call("session.close", serde_json::json!({})).unwrap_err();
    assert_eq!(code(e), ErrorCode::Stopped);
    let e = c.open_session().unwrap_err();
    assert_eq!(
        code(e),
        ErrorCode::Busy,
        "still the same (stopped) session; no fresh gate"
    );
}

#[test]
fn idle_lease_expiry_releases_captures_and_busy_calls_renew() {
    let d = dir("lease");
    let mut cf = cfg(&d);
    cf.lease_ms = 400;
    let h = start(cf, lab()).unwrap();
    let mut busy = Client::connect(&d, "busy").unwrap();
    busy.open_session().unwrap();
    let tb = first_target(&mut busy);
    let sb = busy.subscribe(&tb, 30).unwrap();
    let mut idle = Client::connect(&d, "idle").unwrap();
    idle.open_session().unwrap();
    let ti = first_target(&mut idle);
    let si = idle.subscribe(&ti, 30).unwrap();
    // `busy` keeps calling past two lease periods; `idle` says nothing.
    for _ in 0..10 {
        std::thread::sleep(Duration::from_millis(100));
        busy.next_frame(&sb, 1000)
            .expect("renewed lease keeps streaming");
    }
    assert_eq!(
        h.hub.physical_captures_running(),
        1,
        "idle session's capture was reaped"
    );
    let e = idle.next_frame(&si, 500).unwrap_err();
    // Subscriptions are released on expiry: stopped or unknown, no pixels either way.
    assert!(matches!(
        code(e),
        ErrorCode::Stopped | ErrorCode::NotAuthorized
    ));
    drop(h);
}

#[test]
fn session_policy_can_only_narrow_and_panics_fail_closed() {
    let d = dir("policy");
    let mut cf = cfg(&d);
    cf.granted_capabilities = vec!["screen.read".into(), "ui.act".into()];
    cf.session_policy = Some(Arc::new(|_peer, label, asked| {
        if label == "boom" {
            panic!("policy bug");
        }
        asked
            .iter()
            .filter(|c| c.as_str() != "ui.act")
            .cloned()
            .collect()
    }));
    let h = start(cf, lab()).unwrap();
    let mut c = Client::connect(&d, "x").unwrap();
    let r = c
        .call(
            "session.open",
            serde_json::json!({"request": ["screen.read", "ui.act"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], serde_json::json!(["screen.read"]));
    assert_eq!(r["denied"], serde_json::json!(["ui.act"]));
    let mut c2 = Client::connect(&d, "y").unwrap();
    let r = c2
        .call(
            "session.open",
            serde_json::json!({"request": ["screen.read"], "client": "boom"}),
        )
        .unwrap();
    assert_eq!(
        r["granted"],
        serde_json::json!([]),
        "panicking policy denies everything"
    );
    drop(h);
}

// ---- DEF-auth-1b: HMAC challenge handshake ------------------------------------------------

use monio_native_core::protocol::proof;

fn raw_conn(d: &std::path::Path) -> monio_native_host::transport::Stream {
    monio_native_host::transport::connect_raw(d).unwrap()
}
fn rpc(
    s: &mut monio_native_host::transport::Stream,
    id: u32,
    m: &str,
    p: serde_json::Value,
) -> serde_json::Value {
    use monio_native_core::wire;
    let b = serde_json::to_vec(
        &serde_json::json!({"jsonrpc":"2.0","id":id.to_string(),"method":m,"params":p}),
    )
    .unwrap();
    wire::write_frame(s, &b).unwrap();
    match wire::read_frame(s).unwrap() {
        Some(r) => serde_json::from_slice(&r).unwrap(),
        None => serde_json::json!({"closed": true}),
    }
}

#[test]
fn challenge_handshake_authenticates_both_ways_and_is_single_use() {
    let d = dir("chal");
    let mut cf = cfg(&d);
    cf.require_challenge = true;
    let _h = start(cf, lab()).unwrap();
    let token = std::fs::read_to_string(d.join("host.token")).unwrap();
    // The normal client (challenge path) works and verified the host proof.
    let mut c = Client::connect(&d, "ok").unwrap();
    assert!(c.open_session().is_ok());
    // A bearer-token hello is refused when the host requires the challenge.
    let mut s = raw_conn(&d);
    let r = rpc(
        &mut s,
        1,
        "host.hello",
        serde_json::json!({"token": token, "major": 0, "minor": 1, "clientName": "bearer"}),
    );
    assert_eq!(r["error"]["data"]["code"], "notAuthorized");
    // A wrong proof is refused.
    let mut s = raw_conn(&d);
    let sn = rpc(&mut s, 1, "host.challenge", serde_json::json!({}))["result"]["serverNonce"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rpc(
        &mut s,
        2,
        "host.hello",
        serde_json::json!({"major":0,"minor":1,"clientName":"x","clientNonce":"aa","proof":proof("wrong-token","client",&[&sn,"aa","x"])}),
    );
    assert_eq!(r["error"]["data"]["code"], "notAuthorized");
    // A proof for another client name (replayed under a different identity) is refused.
    let mut s = raw_conn(&d);
    let sn = rpc(&mut s, 1, "host.challenge", serde_json::json!({}))["result"]["serverNonce"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rpc(
        &mut s,
        2,
        "host.hello",
        serde_json::json!({"major":0,"minor":1,"clientName":"evil","clientNonce":"aa","proof":proof(&token,"client",&[&sn,"aa","good"])}),
    );
    assert_eq!(r["error"]["data"]["code"], "notAuthorized");
    // A hello with no outstanding challenge (nonce already consumed / never issued) is refused.
    let mut s = raw_conn(&d);
    let r = rpc(
        &mut s,
        1,
        "host.hello",
        serde_json::json!({"major":0,"minor":1,"clientName":"x","clientNonce":"aa","proof":proof(&token,"client",&["none","aa","x"])}),
    );
    assert_eq!(r["error"]["data"]["code"], "notAuthorized");
    // Good proof returns a host proof that matches; the client label cannot stand in for it.
    let mut s = raw_conn(&d);
    let sn = rpc(&mut s, 1, "host.challenge", serde_json::json!({}))["result"]["serverNonce"]
        .as_str()
        .unwrap()
        .to_string();
    let r = rpc(
        &mut s,
        2,
        "host.hello",
        serde_json::json!({"major":0,"minor":1,"clientName":"x","clientNonce":"bb","proof":proof(&token,"client",&[&sn,"bb","x"])}),
    );
    let hp = r["result"]["hostProof"].as_str().unwrap();
    let epoch = r["result"]["hostEpoch"].as_str().unwrap();
    assert_eq!(hp, proof(&token, "host", &["bb", &sn, epoch]));
    assert_ne!(hp, proof(&token, "client", &["bb", &sn, epoch]));
}

#[cfg(unix)]
#[test]
fn many_short_connections_do_not_pin_file_descriptors() {
    // DEF-conn-9: the pre-auth watcher forgets finished connections (no per-connection sleeper holding a dup'd fd).
    let d = dir("fdpin");
    let _h = start(cfg(&d), lab()).unwrap(); // default pre-auth is 10 s: old per-connection sleepers would still hold fds
    let open_fds = || std::fs::read_dir("/dev/fd").map(|r| r.count()).unwrap_or(0);
    let base = open_fds();
    for _ in 0..200 {
        drop(std::os::unix::net::UnixStream::connect(d.join("host.sock")).unwrap());
        std::thread::sleep(Duration::from_millis(3)); // stay under the listen backlog
    }
    std::thread::sleep(Duration::from_millis(600));
    let after = open_fds();
    assert!(
        after <= base + 8,
        "fds grew from {base} to {after}: connections are pinned after close"
    );
    assert!(Client::connect(&d, "still-works").is_ok());
}

/// Wraps a provider and inflates every frame to `size` bytes of a recognisable pattern (SIMULATED).
struct Big(Arc<SyntheticProvider>, usize);
impl Provider for Big {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn list(&self) -> Vec<SourceDesc> {
        self.0.list()
    }
    fn start(&self, id: &str, inc: u64, sink: Sink) -> Result<Box<dyn Any + Send>, RpcError> {
        let n = self.1;
        let inflate: Sink = Arc::new(move |mut f| {
            let seed = f.payload.first().copied().unwrap_or(0);
            f.payload = (0..n).map(|i| seed ^ (i % 251) as u8).collect();
            sink(f)
        });
        self.0.start(id, inc, inflate)
    }
}

fn big_setup(tag: &str, size: usize) -> (RunningHost, PathBuf, Client, String) {
    let (h, d) = host(tag, Arc::new(Big(lab(), size)));
    let mut c = Client::connect(&d, tag).unwrap();
    c.open_session().unwrap();
    let t = first_target(&mut c);
    let sub = c.subscribe(&t, 30).unwrap();
    (h, d, c, sub)
}

#[test]
fn data_channel_delivers_frames_far_beyond_the_control_limit() {
    let size = 3 * 1024 * 1024;
    let (_h, _d, mut c, sub) = big_setup("dc-big", size);
    // The control path cannot carry it: it fails with a typed limit error, not a dropped connection.
    assert_eq!(
        code(c.next_frame(&sub, 2000).unwrap_err()),
        ErrorCode::ResourceLimit
    );
    let mut d = c.data_channel(&sub).unwrap();
    let (m1, b1) = d.next(2000, None, false).unwrap();
    assert_eq!(b1.len(), size);
    let seed = b1[0];
    assert!(
        b1.iter()
            .enumerate()
            .all(|(i, v)| *v == seed ^ (i % 251) as u8),
        "payload arrived intact"
    );
    let (m2, _) = d.next(2000, None, false).unwrap();
    assert!(m2.seq > m1.seq, "next frame is a newer one");
    assert_eq!(m2.status, "live");
    // The control channel stays usable alongside it.
    assert!(c.targets().is_ok());
}

#[test]
fn data_channel_ticket_is_single_use_and_session_bound() {
    let (h, d, mut c, sub) = big_setup("dc-ticket", 1024);
    let t = c
        .call("capture.dataChannel", json!({"subscription": sub}))
        .unwrap();
    let ticket = t["ticket"].as_str().unwrap().to_string();
    let holder_proof = proof(c.conn_key(), "capture", &[&sub, &ticket]);
    assert!(DataChannel::attach(&d.join("host.sock"), "0123456789abcdef", 1 << 20).is_err());
    assert!(
        DataChannel::attach_with_proof(
            &d.join("host.sock"),
            "capture",
            &sub,
            &ticket,
            &holder_proof,
            1 << 20
        )
        .is_ok()
    );
    assert!(
        DataChannel::attach_with_proof(
            &d.join("host.sock"),
            "capture",
            &sub,
            &ticket,
            &holder_proof,
            1 << 20
        )
        .is_err(),
        "a ticket cannot be replayed"
    );
    // Another session cannot mint a ticket for this subscription.
    let mut other = Client::connect(&d, "other").unwrap();
    other.open_session().unwrap();
    assert_eq!(
        code(
            other
                .call("capture.dataChannel", json!({"subscription": sub}))
                .unwrap_err()
        ),
        ErrorCode::NotAuthorized
    );
    drop(h);
}

#[test]
fn data_channel_closes_with_the_session_and_stalled_reader_does_not_block_stop() {
    let (h, d, mut c, sub) = big_setup("dc-stop", 2 * 1024 * 1024);
    let mut chan = c.data_channel(&sub).unwrap();
    assert!(chan.next(2000, None, false).is_ok());
    // A second client sits on a data channel without ever reading a frame.
    let mut c2 = Client::connect(&d, "stalled").unwrap();
    c2.open_session().unwrap();
    let t2 = first_target(&mut c2);
    let sub2 = c2.subscribe(&t2, 30).unwrap();
    // Raw data connection that requests big frames and never reads them: the host blocks writing to it.
    let tk = c2
        .call("capture.dataChannel", json!({"subscription": sub2}))
        .unwrap();
    let mut raw = raw_conn(&d);
    let send = |s: &mut monio_native_host::transport::Stream, v: serde_json::Value| {
        monio_native_core::wire::write_frame(s, &serde_json::to_vec(&v).unwrap()).unwrap()
    };
    let ticket = tk["ticket"].as_str().unwrap();
    let holder_proof = proof(c2.conn_key(), "capture", &[&sub2, ticket]);
    send(
        &mut raw,
        json!({
            "jsonrpc": "2.0",
            "id": "1",
            "method": "data.attach",
            "params": {
                "kind": "capture",
                "subscription": sub2,
                "ticket": ticket,
                "proof": holder_proof,
            }
        }),
    );
    let attach_reply: serde_json::Value = serde_json::from_slice(
        &monio_native_core::wire::read_frame(&mut raw)
            .unwrap()
            .unwrap(),
    )
    .unwrap();
    assert_eq!(
        attach_reply["result"]["ok"],
        json!(true),
        "stalled reader must actually attach before blocking: {attach_reply}"
    );
    for i in 0..4 {
        send(
            &mut raw,
            json!({"jsonrpc":"2.0","id":format!("r{i}"),"method":"data.read","params":{"timeoutMs":500}}),
        );
    }
    std::thread::sleep(Duration::from_millis(300)); // let the host fill the socket buffer and block
    let t0 = Instant::now();
    c.stop().unwrap();
    assert!(
        t0.elapsed() < Duration::from_millis(500),
        "stop is not queued behind data traffic"
    );
    assert!(
        chan.next(500, None, false).is_err(),
        "data channel is closed after stop"
    );
    assert!(h.stop_all() >= 1);
    assert!(c2.next_frame(&sub2, 200).is_err());
    // c2's blocked data connection is closed by the host too (its session is stopped): reading ends in EOF/error.
    let _ = raw.set_read_timeout(Some(Duration::from_secs(3))); // may be EINVAL once the peer closed
    let mut sink = vec![0u8; 1 << 20];
    let end = Instant::now() + Duration::from_secs(5);
    loop {
        match std::io::Read::read(&mut raw, &mut sink) {
            Ok(0) | Err(_) => break,
            Ok(_) => assert!(Instant::now() < end, "data connection never closed"),
        }
    }
}

#[test]
fn data_channel_respects_max_age_and_unsubscribe() {
    let (_h, _d, mut c, sub) = big_setup("dc-age", 4096);
    let mut chan = c.data_channel(&sub).unwrap();
    assert!(chan.next(2000, Some(5000), false).is_ok());
    assert!(
        c.call("capture.unsubscribe", json!({"subscription": sub}))
            .is_ok()
    );
    assert!(
        chan.next(300, None, false).is_err(),
        "no frames after the subscription is gone"
    );
}

#[test]
fn data_channel_fds_are_released_per_connection_and_capped() {
    let (_h, _d, mut c, sub) = big_setup("dc-leak", 1024);
    #[cfg(unix)]
    let base = std::fs::read_dir("/dev/fd").map(|r| r.count()).unwrap_or(0);
    for _ in 0..30 {
        let mut ch = c.data_channel(&sub).unwrap();
        assert!(ch.next(2000, None, false).is_ok());
    } // each dropped here: the host must forget its clone, not keep it until session stop
    #[cfg(unix)]
    {
        std::thread::sleep(Duration::from_millis(400));
        let after = std::fs::read_dir("/dev/fd").map(|r| r.count()).unwrap_or(0);
        assert!(after <= base + 6, "fds grew from {base} to {after}");
    }
    // At most 4 open at once per session.
    let open: Vec<_> = (0..4).map(|_| c.data_channel(&sub).unwrap()).collect();
    assert!(
        c.data_channel(&sub).is_err(),
        "fifth concurrent data channel refused"
    );
    drop(open);
}

/// The client never connects to a socket that is not private, however briefly (design 31, test 3).
/// The listener is real and must see zero client connections. It closes whatever it accepts, so a
/// client that does connect fails here instead of hanging. The positive control at 0600 must reach
/// it exactly once.
#[cfg(unix)]
#[test]
fn client_never_connects_to_a_socket_that_is_not_private() {
    use std::os::unix::fs::PermissionsExt;
    let d = dir("insecure");
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    let sock = d.join("host.sock");
    let l = std::os::unix::net::UnixListener::bind(&sock).unwrap();
    let accepted = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = accepted.clone();
    std::thread::spawn(move || {
        for c in l.incoming() {
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            drop(c);
        }
    });
    let refused = |e: ClientError| matches!(&e, ClientError::Protocol(m) if m.contains("socket must be owned"));
    for mode in [
        0o755, 0o775, 0o777, 0o666, 0o660, 0o620, 0o602, 0o640, 0o604, 0o610, 0o601,
    ] {
        std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(mode)).unwrap();
        let e = Client::connect_with(&sock, &"t".repeat(64), "x", 0);
        assert!(e.err().is_some_and(refused), "control, mode {mode:o}");
        let e = DataChannel::attach(&sock, "ticket", 1);
        assert!(e.err().is_some_and(refused), "data, mode {mode:o}");
    }
    std::fs::set_permissions(&sock, std::fs::Permissions::from_mode(0o600)).unwrap();
    assert!(Client::connect_with(&sock, &"t".repeat(64), "x", 0).is_err());
    assert_eq!(accepted.load(std::sync::atomic::Ordering::SeqCst), 1);
    let _ = std::fs::remove_dir_all(&d);
}
