#![cfg(all(unix, feature = "record"))]
//! Group `record` across a host restart (goal item C): a `recordingId` host #1 returned is refused by host #2 on
//! the same runtime and recordings dirs with `stopped` + `hostRestarted`; an id no host ever returned stays
//! `notFound`; host #2 never mints host #1's id again. REAL host binary, SIMULATED recorder (`--record-provider
//! synthetic`).
#[path = "restart_support/mod.rs"]
mod support;

use monio_native_client::Client;
use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use support::*;

fn rec_host(rt: &std::path::Path, rec: &std::path::Path) -> Host {
    spawn_host(
        rt,
        "screen.read,screen.record",
        &[
            "--record-provider",
            "synthetic",
            "--recordings-dir",
            rec.to_str().unwrap(),
            "--record-indicator",
            "stderr",
            "--record-min-free-bytes",
            "1",
        ],
    )
}

fn start(c: &mut Client) -> String {
    let o = c
        .call(
            "session.open",
            json!({"request": ["metadata.list", "target.select", "screen.record"]}),
        )
        .unwrap();
    assert!(
        o["granted"]
            .as_array()
            .unwrap()
            .contains(&json!("screen.record")),
        "{o}"
    );
    let t = c.targets().unwrap()[0].target.0.clone();
    c.call("targets.pick", json!({"target": t})).unwrap();
    let r = c.call("record.start", json!({"target": t})).unwrap();
    r["recordingId"].as_str().unwrap().to_string()
}

#[test]
fn old_recording_id_is_refused_host_restarted_and_never_reminted() {
    let base = scratch("rec");
    let (rt, rec) = (base.join("rt"), base.join("recs"));
    std::fs::create_dir_all(&rec).unwrap();
    std::fs::set_permissions(&rec, std::fs::Permissions::from_mode(0o700)).unwrap();
    let h1 = rec_host(&rt, &rec);
    let mut c1 = Client::connect(&rt, "h1").unwrap();
    let old = start(&mut c1);
    h1.kill9();
    let _h2 = rec_host(&rt, &rec);
    let mut c2 = Client::connect(&rt, "h2").unwrap();
    let new = start(&mut c2);
    assert_ne!(
        new, old,
        "a restarted host never mints an earlier host's recording id"
    );
    for m in [
        "record.state",
        "record.stop",
        "record.pause",
        "record.discard",
    ] {
        let e = match c2.call(m, json!({"recordingId": old})) {
            Err(monio_native_client::ClientError::Rpc(e)) => e,
            other => panic!("{m}: {other:?}"),
        };
        assert_restarted(&e);
    }
    // Never-minted ids keep `notFound`; the new recording is untouched.
    match c2.call("record.state", json!({"recordingId": "nope"})) {
        Err(monio_native_client::ClientError::Rpc(e)) => assert_eq!(e.code, ErrorCode::NotFound),
        other => panic!("{other:?}"),
    }
    assert_eq!(
        c2.call("record.state", json!({"recordingId": new}))
            .unwrap()["state"],
        "recording"
    );
    c2.call("record.stop", json!({"recordingId": new})).unwrap();
    let _ = std::fs::remove_dir_all(base);
}
