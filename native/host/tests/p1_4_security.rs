//! P1-4 security regression tests (Option A′, connKey proofs, uniform `invalidProof`,
//! cross-process `peerMismatch`, macOS post-`exec` `pidversion` `peerMismatch` with `FD_CLOEXEC`
//! cleared on the control socket per N1, version/feature signalling per A6, and per-session quota).
#![cfg(unix)]

use monio_native_client::{Client, ClientError, DataChannel};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::protocol::{DATA_CONN_KEY_FEATURE, proof, random_hex};
use monio_native_core::wire;
use monio_native_host::{Approve, DesktopBackends, HostConfig, RunningHost, start_with};
use serde_json::{Value, json};
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

fn scratch(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()));
    let d = base.join(format!("monio-p14-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn start_host(rt: &Path, require_challenge: bool) -> RunningHost {
    #[allow(unused_mut)]
    let mut caps = vec!["screen.read".into()];
    #[cfg(feature = "audio")]
    caps.push("audio.system".into());
    #[cfg(feature = "display")]
    caps.push("screen.display.read".into());
    #[allow(clippy::needless_update)]
    let desktop = DesktopBackends {
        #[cfg(feature = "display")]
        display: Some(std::sync::Arc::new(
            monio_native_core::display::SyntheticDisplays::lab(),
        )),
        ..Default::default()
    };
    start_with(
        HostConfig {
            runtime_dir: rt.to_path_buf(),
            approve: Approve::All,
            granted_capabilities: caps,
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    )
    .unwrap()
}

fn raw_rpc(stream: &mut UnixStream, id: u32, method: &str, params: Value) -> Value {
    let body = json!({"jsonrpc":"2.0","id":id.to_string(),"method":method,"params":params});
    wire::write_frame(stream, &serde_json::to_vec(&body).unwrap()).unwrap();
    let raw = wire::read_frame(stream).unwrap().expect("host reply");
    serde_json::from_slice(&raw).unwrap()
}

fn assert_rpc_reason(err: ClientError, code: ErrorCode, reason: &str) {
    match err {
        ClientError::Rpc(r) => {
            assert_eq!(r.code, code, "unexpected code: {r:?}");
            assert_eq!(
                r.reason.as_deref(),
                Some(reason),
                "unexpected reason: {r:?}"
            );
        }
        other => panic!("expected Rpc({code:?}, {reason}), got {other:?}"),
    }
}

fn assert_raw_reason(reply: &Value, code: &str, reason: &str) {
    assert_eq!(reply["error"]["data"]["code"], code, "reply={reply}");
    assert_eq!(reply["error"]["data"]["reason"], reason, "reply={reply}");
}

#[test]
fn uniform_invalid_proof_does_not_burn_ticket_and_rejects_raw_token() {
    let base = scratch("invproof");
    let rt = base.join("rt");
    let h = start_host(&rt, true);
    let raw_token = std::fs::read_to_string(rt.join("host.token")).unwrap();
    let sock = rt.join("host.sock");

    let mut c = Client::connect(&rt, "owner").unwrap();
    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select", "screen.read"];
    #[cfg(feature = "audio")]
    caps.push("audio.system");
    #[cfg(feature = "display")]
    caps.push("screen.display.read");
    c.open_session_with(&caps).unwrap();
    let target = c.targets().unwrap().remove(0).target;
    c.pick(&target).unwrap();
    let sub = c.subscribe(&target, 30).unwrap();
    let ticket = c
        .call("capture.dataChannel", json!({"subscription": sub}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();

    let good = proof(c.conn_key(), "capture", &[&sub, &ticket]);
    let raw_tok_proof = proof(&raw_token, "capture", &[&sub, &ticket]);
    let cross_label = proof(c.conn_key(), "snapshot", &[&sub, &ticket]);
    let wrong_id = proof(c.conn_key(), "capture", &["other-sub", &ticket]);

    let attempts = [
        json!({"ticket": ticket}), // missing proof & kind
        json!({"kind": "capture", "subscription": sub, "ticket": ticket, "proof": ""}), // empty
        json!({"kind": "capture", "subscription": sub, "ticket": ticket, "proof": raw_tok_proof}), // F6 raw token
        json!({"kind": "capture", "subscription": sub, "ticket": ticket, "proof": cross_label}), // cross-label
        json!({"kind": "capture", "subscription": "other-sub", "ticket": ticket, "proof": wrong_id}), // swapped id
        json!({"kind": "snapshot", "snapshotId": sub, "ticket": ticket, "proof": good}), // cross-kind
    ];
    for params in attempts {
        let mut s = UnixStream::connect(&sock).unwrap();
        let r = raw_rpc(&mut s, 1, "data.attach", params);
        assert_raw_reason(&r, "notAuthorized", "invalidProof");
    }

    // Legitimate attach still succeeds because none of the bad proofs burned the ticket.
    let mut ok = DataChannel::attach_with_proof(&sock, "capture", &sub, &ticket, &good, 1 << 24)
        .expect("ticket must remain unburned after invalidProof attempts");
    let (meta, _) = ok.next(2000, None, false).unwrap();
    assert!(meta.seq >= 1);

    h.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn bearer_session_is_refused_challenge_required_and_repeated_hello_is_rejected() {
    let base = scratch("bearer");
    let rt = base.join("rt");
    let h = start_host(&rt, false);
    let token = std::fs::read_to_string(rt.join("host.token")).unwrap();
    let sock = rt.join("host.sock");

    let mut s = UnixStream::connect(&sock).unwrap();
    let hello = raw_rpc(
        &mut s,
        1,
        "host.hello",
        json!({"token": token, "major": 0, "minor": 3, "clientName": "legacy"}),
    );
    assert!(hello.get("result").is_some(), "{hello}");

    // A6.5: repeated host.hello on authenticated connection is rejected.
    let dup = raw_rpc(
        &mut s,
        2,
        "host.hello",
        json!({"token": token, "major": 0, "minor": 3, "clientName": "legacy2"}),
    );
    assert_eq!(dup["error"]["data"]["code"], "badRequest", "{dup}");

    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select", "screen.read"];
    #[cfg(feature = "audio")]
    caps.push("audio.system");
    #[cfg(feature = "display")]
    caps.push("screen.display.read");
    assert!(
        raw_rpc(&mut s, 3, "session.open", json!({"request": caps}))
            .get("result")
            .is_some()
    );
    let target = raw_rpc(&mut s, 4, "targets.list", json!({}))["result"]["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        raw_rpc(&mut s, 5, "targets.pick", json!({"target": target}))
            .get("result")
            .is_some()
    );
    let sub = raw_rpc(&mut s, 6, "capture.subscribe", json!({"target": target}))["result"]
        ["subscription"]
        .as_str()
        .unwrap()
        .to_string();
    assert_raw_reason(
        &raw_rpc(
            &mut s,
            7,
            "capture.dataChannel",
            json!({"subscription": sub}),
        ),
        "notAuthorized",
        "challengeRequired",
    );
    #[cfg(feature = "audio")]
    {
        let asub = raw_rpc(&mut s, 8, "audio.subscribe", json!({}))["result"]["subscription"]
            .as_str()
            .unwrap()
            .to_string();
        assert_raw_reason(
            &raw_rpc(
                &mut s,
                9,
                "audio.dataChannel",
                json!({"subscription": asub}),
            ),
            "notAuthorized",
            "challengeRequired",
        );
    }
    #[cfg(feature = "display")]
    {
        assert!(
            raw_rpc(&mut s, 10, "display.pick", json!({"displayId": "1"}))
                .get("result")
                .is_some()
        );
        assert_raw_reason(
            &raw_rpc(
                &mut s,
                11,
                "display.snapshot",
                json!({"displayId": "1", "encoding": "bgra8-premul"}),
            ),
            "notAuthorized",
            "challengeRequired",
        );
    }

    h.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn a6_old_session_refused_at_issuance_and_03_client_refuses_02_host() {
    let base = scratch("ver");
    let rt = base.join("rt");
    let h = start_host(&rt, true);
    let token = std::fs::read_to_string(rt.join("host.token")).unwrap();
    let sock = rt.join("host.sock");

    // 0.2 client keeps control plane (Option A') but is refused data channels at issuance.
    let mut s = UnixStream::connect(&sock).unwrap();
    let sn = raw_rpc(&mut s, 1, "host.challenge", json!({}))["result"]["serverNonce"]
        .as_str()
        .unwrap()
        .to_string();
    let cn = random_hex(32);
    let pr = proof(&token, "client", &[&sn, &cn, "old-02"]);
    let hello = raw_rpc(
        &mut s,
        2,
        "host.hello",
        json!({"major": 0, "minor": 2, "clientName": "old-02", "clientNonce": cn, "proof": pr}),
    );
    assert!(hello.get("result").is_some(), "{hello}");
    let feats = hello["result"]["features"].as_array().unwrap();
    assert!(feats.iter().any(|f| f == DATA_CONN_KEY_FEATURE));
    assert!(!feats.iter().any(|f| f == "display.snapshot.v1"));

    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select", "screen.read"];
    #[cfg(feature = "audio")]
    caps.push("audio.system");
    #[cfg(feature = "display")]
    caps.push("screen.display.read");
    assert!(
        raw_rpc(&mut s, 3, "session.open", json!({"request": caps}))
            .get("result")
            .is_some()
    );
    let target = raw_rpc(&mut s, 4, "targets.list", json!({}))["result"]["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(
        raw_rpc(&mut s, 5, "targets.pick", json!({"target": target}))
            .get("result")
            .is_some()
    );
    let sub = raw_rpc(&mut s, 6, "capture.subscribe", json!({"target": target}))["result"]
        ["subscription"]
        .as_str()
        .unwrap()
        .to_string();
    assert_raw_reason(
        &raw_rpc(
            &mut s,
            7,
            "capture.dataChannel",
            json!({"subscription": sub}),
        ),
        "unsupported",
        "versionMismatch",
    );
    #[cfg(feature = "audio")]
    {
        let asub = raw_rpc(&mut s, 8, "audio.subscribe", json!({}))["result"]["subscription"]
            .as_str()
            .unwrap()
            .to_string();
        assert_raw_reason(
            &raw_rpc(
                &mut s,
                9,
                "audio.dataChannel",
                json!({"subscription": asub}),
            ),
            "unsupported",
            "versionMismatch",
        );
    }
    #[cfg(feature = "display")]
    {
        assert!(
            raw_rpc(&mut s, 10, "display.pick", json!({"displayId": "1"}))
                .get("result")
                .is_some()
        );
        assert_raw_reason(
            &raw_rpc(
                &mut s,
                11,
                "display.snapshot",
                json!({"displayId": "1", "encoding": "bgra8-premul"}),
            ),
            "unsupported",
            "versionMismatch",
        );
    }
    h.shutdown();

    // Simulated 0.2 host (lacking data.attach.connKey.v1): 0.3 client refuses data channels locally (A6.2).
    use std::os::unix::fs::PermissionsExt;
    let fake_rt = base.join("fake-02");
    std::fs::create_dir_all(&fake_rt).unwrap();
    std::fs::set_permissions(&fake_rt, std::fs::Permissions::from_mode(0o700)).unwrap();
    let ftok = "a".repeat(64);
    std::fs::write(fake_rt.join("host.token"), &ftok).unwrap();
    let fsock = fake_rt.join("host.sock");
    let l = std::os::unix::net::UnixListener::bind(&fsock).unwrap();
    std::fs::set_permissions(&fsock, std::fs::Permissions::from_mode(0o600)).unwrap();
    let ft2 = ftok.clone();
    let srv = std::thread::spawn(move || {
        let (mut st, _) = l.accept().unwrap();
        let mut saw_dc = false;
        while let Ok(Some(f)) = wire::read_frame(&mut st) {
            let v: Value = serde_json::from_slice(&f).unwrap();
            let res = match v["method"].as_str().unwrap() {
                "host.challenge" => json!({"serverNonce": "sn"}),
                "host.hello" => {
                    let cn = v["params"]["clientNonce"].as_str().unwrap();
                    json!({
                        "major": 0, "minor": 2, "hostEpoch": "0123456789abcdef",
                        "hostProof": proof(&ft2, "host", &[cn, "sn", "0123456789abcdef"]),
                        "features": ["display.snapshot.v1"],
                        "limits": {"maxFrameBytes": 1024, "maxSubscriptionsPerSession": 8, "maxInFlightReads": 1},
                        "hostId": "0123456789abcdef",
                        "protocolVersion": "0.2",
                        "minClientVersion": "0.1"
                    })
                }
                "capture.dataChannel" => {
                    saw_dc = true;
                    json!({})
                }
                _ => json!({}),
            };
            wire::write_frame(
                &mut st,
                &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":v["id"],"result":res})).unwrap(),
            )
            .unwrap();
        }
        saw_dc
    });
    let mut c = Client::connect(&fake_rt, "c03").unwrap();
    assert!(!c.supports_conn_key_data_channels());
    assert_rpc_reason(
        c.data_channel("s1").err().unwrap(),
        ErrorCode::Unsupported,
        "versionMismatch",
    );
    assert_rpc_reason(
        c.audio_channel("s1").err().unwrap(),
        ErrorCode::Unsupported,
        "versionMismatch",
    );
    assert_rpc_reason(
        c.snapshot(json!({"displayId": "1"})).err().unwrap(),
        ErrorCode::Unsupported,
        "versionMismatch",
    );
    drop(c);
    assert!(
        !srv.join().unwrap(),
        "0.3 client must refuse locally before calling 0.2 host"
    );
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn p14_child_helper() {
    let Ok(role) = std::env::var("MONIO_P14_ROLE") else {
        return;
    };
    let rt = PathBuf::from(std::env::var("MONIO_P14_RT").unwrap());
    let sock = rt.join("host.sock");
    let sub = std::env::var("MONIO_P14_SUB").unwrap();
    let ticket = std::env::var("MONIO_P14_TICKET").unwrap();
    let holder_proof = std::env::var("MONIO_P14_PROOF").unwrap();
    match role.as_str() {
        "steal_cross_proc" => {
            let err = match DataChannel::attach_with_proof(
                &sock,
                "capture",
                &sub,
                &ticket,
                &holder_proof,
                1 << 24,
            ) {
                Err(e) => e,
                Ok(_) => panic!("different PID must fail peerMismatch"),
            };
            assert_rpc_reason(err, ErrorCode::NotAuthorized, "peerMismatch");
        }
        #[cfg(feature = "audio")]
        "steal_audio_cross_proc" => {
            let err = match DataChannel::attach_with_proof(
                &sock,
                "audio",
                &sub,
                &ticket,
                &holder_proof,
                1 << 24,
            ) {
                Err(e) => e,
                Ok(_) => panic!("different PID must fail peerMismatch for audio ticket"),
            };
            assert_rpc_reason(err, ErrorCode::NotAuthorized, "peerMismatch");
        }
        #[cfg(feature = "display")]
        "steal_snapshot_cross_proc" => {
            let err = monio_native_client::SnapshotChannel::attach_with_proof(
                &sock,
                &sub,
                &ticket,
                &holder_proof,
            )
            .err()
            .expect("different PID must fail peerMismatch for snapshot ticket");
            assert_rpc_reason(err, ErrorCode::NotAuthorized, "peerMismatch");
        }
        "post_exec_attach" => {
            // Confirm we are running with the EXACT same PID as before exec(2), and our control
            // socket stayed open (FD_CLOEXEC cleared per N1).
            let orig_pid: u32 = std::env::var("MONIO_P14_ORIG_PID")
                .unwrap()
                .parse()
                .unwrap();
            assert_eq!(std::process::id(), orig_pid, "exec must preserve PID");
            let e1 = DataChannel::attach_with_proof(
                &sock,
                "capture",
                &sub,
                &ticket,
                &holder_proof,
                1 << 24,
            )
            .err()
            .expect("post-exec image must fail peerMismatch due to new pidversion");
            assert_rpc_reason(e1, ErrorCode::NotAuthorized, "peerMismatch");
            // Second attempt also returns peerMismatch (proves the ticket was NOT burned).
            let e2 = DataChannel::attach_with_proof(
                &sock,
                "capture",
                &sub,
                &ticket,
                &holder_proof,
                1 << 24,
            )
            .err()
            .expect("ticket must remain unburned");
            assert_rpc_reason(e2, ErrorCode::NotAuthorized, "peerMismatch");
        }
        "exec_launcher" => {
            use std::os::unix::process::CommandExt;
            let token = std::fs::read_to_string(rt.join("host.token")).unwrap();
            let mut ctrl = UnixStream::connect(&sock).unwrap();
            // N1: clear FD_CLOEXEC on control socket so the session stays alive across exec(2)!
            let fd = ctrl.as_raw_fd();
            let flags = unsafe { libc::fcntl(fd, libc::F_GETFD) };
            assert!(flags >= 0);
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFD, flags & !libc::FD_CLOEXEC) },
                0
            );

            let sn = raw_rpc(&mut ctrl, 1, "host.challenge", json!({}))["result"]["serverNonce"]
                .as_str()
                .unwrap()
                .to_string();
            let cn = random_hex(32);
            let pr = proof(&token, "client", &[&sn, &cn, "pre-exec"]);
            let hello = raw_rpc(
                &mut ctrl,
                2,
                "host.hello",
                json!({"major": 0, "minor": 3, "clientName": "pre-exec", "clientNonce": cn, "proof": pr}),
            );
            assert!(hello.get("result").is_some(), "{hello}");
            let conn_key = proof(&token, "conn", &[&sn, &cn]);
            assert!(
                raw_rpc(
                    &mut ctrl,
                    3,
                    "session.open",
                    json!({"request": ["metadata.list", "target.select", "screen.read"]})
                )
                .get("result")
                .is_some()
            );
            let target =
                raw_rpc(&mut ctrl, 4, "targets.list", json!({}))["result"]["targets"][0]["target"]
                    .as_str()
                    .unwrap()
                    .to_string();
            assert!(
                raw_rpc(&mut ctrl, 5, "targets.pick", json!({"target": target}))
                    .get("result")
                    .is_some()
            );
            let sub = raw_rpc(&mut ctrl, 6, "capture.subscribe", json!({"target": target}))["result"]
                ["subscription"]
                .as_str()
                .unwrap()
                .to_string();
            let ticket = raw_rpc(
                &mut ctrl,
                7,
                "capture.dataChannel",
                json!({"subscription": sub}),
            )["result"]["ticket"]
                .as_str()
                .unwrap()
                .to_string();
            let holder_proof = proof(&conn_key, "capture", &[&sub, &ticket]);
            let exe = std::env::current_exe().unwrap();
            let err = Command::new(exe)
                .args(["p14_child_helper", "--exact", "--nocapture"])
                .env("MONIO_P14_ROLE", "post_exec_attach")
                .env("MONIO_P14_ORIG_PID", std::process::id().to_string())
                .env("MONIO_P14_RT", &rt)
                .env("MONIO_P14_SUB", &sub)
                .env("MONIO_P14_TICKET", &ticket)
                .env("MONIO_P14_PROOF", &holder_proof)
                .exec();
            panic!("exec failed: {err}");
        }
        other => panic!("unknown MONIO_P14_ROLE: {other}"),
    }
}

#[test]
fn unix_cross_process_peer_mismatch_leaves_ticket_unburned() {
    let base = scratch("xproc");
    let rt = base.join("rt");
    let h = start_host(&rt, true);
    let sock = rt.join("host.sock");

    let mut c = Client::connect(&rt, "parent").unwrap();
    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select", "screen.read"];
    #[cfg(feature = "audio")]
    caps.push("audio.system");
    #[cfg(feature = "display")]
    caps.push("screen.display.read");
    c.open_session_with(&caps).unwrap();
    let target = c.targets().unwrap().remove(0).target;
    c.pick(&target).unwrap();
    let sub = c.subscribe(&target, 30).unwrap();
    let ticket = c
        .call("capture.dataChannel", json!({"subscription": sub}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let holder_proof = proof(c.conn_key(), "capture", &[&sub, &ticket]);

    let out = Command::new(std::env::current_exe().unwrap())
        .args(["p14_child_helper", "--exact", "--nocapture"])
        .env("MONIO_P14_ROLE", "steal_cross_proc")
        .env("MONIO_P14_RT", &rt)
        .env("MONIO_P14_SUB", &sub)
        .env("MONIO_P14_TICKET", &ticket)
        .env("MONIO_P14_PROOF", &holder_proof)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "capture child failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );

    // Owner still attaches cleanly.
    let mut ch =
        DataChannel::attach_with_proof(&sock, "capture", &sub, &ticket, &holder_proof, 1 << 24)
            .expect("parent capture ticket must remain unburned");
    assert!(ch.next(2000, None, false).is_ok());

    #[cfg(feature = "audio")]
    {
        let asub = c.call("audio.subscribe", json!({})).unwrap()["subscription"]
            .as_str()
            .unwrap()
            .to_string();
        let aticket = c
            .call("audio.dataChannel", json!({"subscription": asub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        let aproof = proof(c.conn_key(), "audio", &[&asub, &aticket]);
        let aout = Command::new(std::env::current_exe().unwrap())
            .args(["p14_child_helper", "--exact", "--nocapture"])
            .env("MONIO_P14_ROLE", "steal_audio_cross_proc")
            .env("MONIO_P14_RT", &rt)
            .env("MONIO_P14_SUB", &asub)
            .env("MONIO_P14_TICKET", &aticket)
            .env("MONIO_P14_PROOF", &aproof)
            .output()
            .unwrap();
        assert!(
            aout.status.success(),
            "audio child failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&aout.stdout),
            String::from_utf8_lossy(&aout.stderr)
        );
        let _ach =
            DataChannel::attach_with_proof(&sock, "audio", &asub, &aticket, &aproof, 1 << 24)
                .expect("parent audio ticket must remain unburned");
    }

    #[cfg(feature = "display")]
    {
        c.call("display.pick", json!({"displayId": "1"})).unwrap();
        let meta = c
            .call(
                "display.snapshot",
                json!({
                    "displayId": "1",
                    "region": { "x": 0, "y": 0, "w": 32, "h": 32 },
                    "encoding": "bgra8-premul"
                }),
            )
            .unwrap();
        let sid = meta["snapshotId"].as_str().unwrap().to_string();
        let sticket = meta["ticket"].as_str().unwrap().to_string();
        let sproof = proof(c.conn_key(), "snapshot", &[&sid, &sticket]);
        let sout = Command::new(std::env::current_exe().unwrap())
            .args(["p14_child_helper", "--exact", "--nocapture"])
            .env("MONIO_P14_ROLE", "steal_snapshot_cross_proc")
            .env("MONIO_P14_RT", &rt)
            .env("MONIO_P14_SUB", &sid)
            .env("MONIO_P14_TICKET", &sticket)
            .env("MONIO_P14_PROOF", &sproof)
            .output()
            .unwrap();
        assert!(
            sout.status.success(),
            "snapshot child failed:\nstdout={}\nstderr={}",
            String::from_utf8_lossy(&sout.stdout),
            String::from_utf8_lossy(&sout.stderr)
        );
        let payload = c
            .attach_snapshot(&sid, &sticket)
            .expect("parent snapshot ticket must remain unburned")
            .read(5000)
            .unwrap();
        assert_eq!(payload.bytes.len(), 32 * 32 * 4);
    }

    h.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[cfg(target_os = "macos")]
#[test]
fn macos_same_pid_post_exec_returns_peer_mismatch_without_burning_ticket() {
    let base = scratch("exec");
    let rt = base.join("rt");
    let h = start_host(&rt, true);
    let out = Command::new(std::env::current_exe().unwrap())
        .args(["p14_child_helper", "--exact", "--nocapture"])
        .env("MONIO_P14_ROLE", "exec_launcher")
        .env("MONIO_P14_RT", &rt)
        .env("MONIO_P14_SUB", "")
        .env("MONIO_P14_TICKET", "")
        .env("MONIO_P14_PROOF", "")
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "post-exec test failed:\nstdout={}\nstderr={}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    h.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}

#[test]
fn per_session_ticket_cap_is_enforced() {
    let base = scratch("quota");
    let rt = base.join("rt");
    let h = start_host(&rt, true);

    let mut c1 = Client::connect(&rt, "s1").unwrap();
    c1.open_session().unwrap();
    let t1 = c1.targets().unwrap().remove(0).target;
    c1.pick(&t1).unwrap();
    let sub1 = c1.subscribe(&t1, 30).unwrap();

    let mut c2 = Client::connect(&rt, "s2").unwrap();
    c2.open_session().unwrap();
    let t2 = c2.targets().unwrap().remove(0).target;
    c2.pick(&t2).unwrap();
    let sub2 = c2.subscribe(&t2, 30).unwrap();

    for _ in 0..8 {
        assert!(
            c1.call("capture.dataChannel", json!({"subscription": sub1}))
                .is_ok()
        );
    }
    let err = c1
        .call("capture.dataChannel", json!({"subscription": sub1}))
        .expect_err("9th ticket in same session must fail");
    assert!(matches!(err, ClientError::Rpc(r) if r.code == ErrorCode::ResourceLimit));

    // Another session is unaffected (F18).
    assert!(
        c2.call("capture.dataChannel", json!({"subscription": sub2}))
            .is_ok()
    );

    h.shutdown();
    let _ = std::fs::remove_dir_all(&base);
}
