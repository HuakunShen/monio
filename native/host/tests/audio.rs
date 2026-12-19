#![cfg(feature = "audio")]
//! System audio through the host (SIMULATED: the synthetic provider makes a 440 Hz tone).
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::wire::{read_frame, write_frame};
use monio_native_host::transport::{Stream, connect_raw};
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn host(tag: &str, grants: &[&str]) -> (RunningHost, PathBuf) {
    let d = std::env::temp_dir().join(format!("ma-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    let h = start(
        HostConfig {
            runtime_dir: d.clone(),
            approve: Approve::All,
            granted_capabilities: grants.iter().map(|s| s.to_string()).collect(),
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap();
    (h, d)
}
fn code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Rpc(r) => r.code,
        o => panic!("not rpc: {o}"),
    }
}
fn open_audio(d: &Path, name: &str) -> (Client, String) {
    let mut c = Client::connect(d, name).unwrap();
    let r = c
        .call("session.open", json!({"request": ["audio.system"]}))
        .unwrap();
    assert_eq!(r["granted"], json!(["audio.system"]));
    let sub = c.call("audio.subscribe", json!({})).unwrap();
    assert_eq!(sub["delivery"], "fifo");
    let sub = sub["subscription"].as_str().unwrap().to_string();
    (c, sub)
}
fn attach(c: &mut Client, d: &Path, method: &str, sub: &str) -> Stream {
    let t = c.call(method, json!({"subscription": sub})).unwrap();
    let ticket = t["ticket"].as_str().unwrap();
    let (kind, label) = if method == "audio.dataChannel" {
        ("audio", "audio")
    } else {
        ("capture", "capture")
    };
    let holder_proof = monio_native_core::protocol::proof(c.conn_key(), label, &[sub, ticket]);
    let mut raw = connect_raw(d).unwrap();
    raw.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    write_frame(
        &mut raw,
        json!({
            "jsonrpc": "2.0",
            "id": "a",
            "method": "data.attach",
            "params": {
                "kind": kind,
                "subscription": sub,
                "ticket": ticket,
                "proof": holder_proof,
            }
        })
        .to_string()
        .as_bytes(),
    )
    .unwrap();
    let r: Value = serde_json::from_slice(&read_frame(&mut raw).unwrap().unwrap()).unwrap();
    assert_eq!(r["result"]["ok"], true);
    raw
}
/// One data.readAudio: Ok((meta, payload)) or Err(error data).
fn read_audio(raw: &mut Stream, n: u32, timeout_ms: u64) -> Result<(Value, Vec<u8>), Value> {
    write_frame(
        raw,
        json!({"jsonrpc":"2.0","id":format!("r{n}"),"method":"data.readAudio","params":{"timeoutMs":timeout_ms}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let r: Value = serde_json::from_slice(&read_frame(raw).unwrap().unwrap()).unwrap();
    if let Some(e) = r.get("error") {
        return Err(e["data"].clone());
    }
    let len = r["result"]["len"].as_u64().unwrap() as usize;
    let mut pl = vec![0u8; len];
    std::io::Read::read_exact(raw, &mut pl).unwrap();
    Ok((r["result"]["meta"].clone(), pl))
}
fn peak(pl: &[u8]) -> f32 {
    pl.chunks(4)
        .map(|b| f32::from_le_bytes(b.try_into().unwrap()).abs())
        .fold(0.0, f32::max)
}

#[test]
fn audio_is_denied_without_the_grant_and_never_implied_by_screen_read() {
    // Host grants only screen.read: a session asking for audio.system is denied it.
    let (_h, d) = host("deny", &["screen.read"]);
    let mut c = Client::connect(&d, "t").unwrap();
    let r = c
        .call(
            "session.open",
            json!({"request": ["screen.read", "audio.system"]}),
        )
        .unwrap();
    assert_eq!(r["granted"], json!(["screen.read"]));
    assert_eq!(r["denied"], json!(["audio.system"]));
    assert_eq!(
        code(c.call("audio.subscribe", json!({})).unwrap_err()),
        ErrorCode::NotAuthorized
    );
    assert_eq!(
        code(
            c.call("audio.dataChannel", json!({"subscription": "ax"}))
                .unwrap_err()
        ),
        ErrorCode::NotAuthorized
    );
    // Host grants audio.system, but this session never asked for it: still denied.
    let (_h2, d2) = host("deny2", &["screen.read", "audio.system"]);
    let mut c2 = Client::connect(&d2, "t").unwrap();
    c2.open_session().unwrap();
    assert_eq!(
        code(c2.call("audio.subscribe", json!({})).unwrap_err()),
        ErrorCode::NotAuthorized
    );
}

#[test]
fn audio_chunks_arrive_in_order_and_one_capture_is_shared() {
    let (h, d) = host("order", &["audio.system"]);
    let (mut c1, s1) = open_audio(&d, "one");
    let (mut c2, s2) = open_audio(&d, "two");
    assert_eq!(
        h.hub
            .audio
            .captures_started
            .load(std::sync::atomic::Ordering::SeqCst),
        1
    );
    let mut r1 = attach(&mut c1, &d, "audio.dataChannel", &s1);
    let mut r2 = attach(&mut c2, &d, "audio.dataChannel", &s2);
    let (mut last_seq, mut last_pts, mut max_peak) = (0u64, 0u64, 0f32);
    for n in 0..20 {
        let (m, pl) = read_audio(&mut r1, n, 2000).unwrap();
        let (seq, pts) = (
            m["seq"].as_u64().unwrap(),
            m["ptsNs"].as_str().unwrap().parse::<u64>().unwrap(),
        );
        assert_eq!(
            (
                m["sampleRate"].as_u64(),
                m["channels"].as_u64(),
                m["frames"].as_u64()
            ),
            (Some(48000), Some(2), Some(960))
        );
        assert_eq!(m["format"], "audio/f32le-interleaved");
        assert_eq!(pl.len(), 960 * 2 * 4);
        if last_seq != 0 {
            assert_eq!(seq, last_seq + 1, "FIFO: no gaps while the reader keeps up");
            assert_eq!(pts - last_pts, 20_000_000);
            assert_eq!(m["droppedBefore"], 0);
        }
        (last_seq, last_pts) = (seq, pts);
        max_peak = max_peak.max(peak(&pl));
    }
    assert!(
        (0.45..=0.55).contains(&max_peak),
        "440 Hz tone peak {max_peak}"
    );
    // The second subscriber has its own queue and sees the same tone.
    assert!(read_audio(&mut r2, 0, 2000).is_ok());
    // A picture data.read on an audio ticket is refused; the capture stays shared until the LAST leaves.
    write_frame(
        &mut r2,
        json!({"jsonrpc":"2.0","id":"v","method":"data.read","params":{"timeoutMs":100}})
            .to_string()
            .as_bytes(),
    )
    .unwrap();
    let v: Value = serde_json::from_slice(&read_frame(&mut r2).unwrap().unwrap()).unwrap();
    assert_eq!(v["error"]["data"]["code"], "badRequest");
    c1.call("audio.unsubscribe", json!({"subscription": s1}))
        .unwrap();
    assert!(h.hub.audio.running(), "one subscriber left");
    c2.call("audio.unsubscribe", json!({"subscription": s2}))
        .unwrap();
    assert!(!h.hub.audio.running(), "last subscriber stops the capture");
}

#[test]
fn slow_reader_is_bounded_and_sees_dropped_before() {
    let (h, d) = host("slow", &["audio.system"]);
    let (mut c, s) = open_audio(&d, "slow");
    let mut raw = attach(&mut c, &d, "audio.dataChannel", &s);
    let (m0, _) = read_audio(&mut raw, 0, 2000).unwrap();
    assert_eq!(m0["seq"], 1);
    std::thread::sleep(Duration::from_millis(1300)); // ~65 chunks produced, cap is ~25
    let (m1, _) = read_audio(&mut raw, 1, 2000).unwrap();
    assert!(
        m1["droppedBefore"].as_u64().unwrap() > 0,
        "discontinuity reported: {m1}"
    );
    assert!(
        m1["seq"].as_u64().unwrap() > 2,
        "oldest chunks were the ones dropped"
    );
    // Drain without waiting: the backlog never exceeds the 500 ms cap (25 chunks, +1 in flight).
    let mut drained = 1;
    while read_audio(&mut raw, 100 + drained, 0).is_ok() {
        drained += 1;
        assert!(drained <= 27, "queue is bounded");
    }
    assert!(
        drained >= 10,
        "a backlog was kept (not latest-wins): {drained}"
    );
    drop(raw);
    drop(c);
    drop(h);
}

#[test]
fn session_stop_releases_the_audio_capture_and_closes_the_channel() {
    let (h, d) = host("stop", &["audio.system"]);
    let (mut c, s) = open_audio(&d, "stop");
    let mut raw = attach(&mut c, &d, "audio.dataChannel", &s);
    assert!(read_audio(&mut raw, 0, 2000).is_ok());
    c.stop().unwrap();
    assert!(!h.hub.audio.running());
    let _ = raw.set_read_timeout(Some(Duration::from_secs(3)));
    write_frame(
        &mut raw,
        json!({"jsonrpc":"2.0","id":"x","method":"data.readAudio","params":{}})
            .to_string()
            .as_bytes(),
    )
    .ok();
    assert!(
        matches!(read_frame(&mut raw), Ok(None) | Err(_)),
        "channel closed after stop"
    );
}
