//! S04 hostile input. Unknown or forged method names, wrong types, missing fields, oversize frames, deeply nested JSON
//! and binary garbage: the host stays alive, a bad call gets a typed error, and a valid call still works afterwards.
//! A frame that is not a JSON-RPC request has no id to answer, so the host closes that connection with no reply (this
//! test asserts the close, not a typed error). SIMULATED providers.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::wire::MAX_FRAME;
use serde_json::{Value, json};
use std::io::{Read, Write};
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::time::Duration;
use support::*;

/// Length prefix (4 bytes, big-endian) + body, the wire framing of `monio_native_core::wire`.
fn frame(body: &[u8]) -> Vec<u8> {
    let mut v = (body.len() as u32).to_be_bytes().to_vec();
    v.extend_from_slice(body);
    v
}

/// Sends raw bytes on a fresh, unauthenticated connection and reads until the host closes it. Returns whatever the
/// host sent back. Panics if the host keeps the connection open (a hang).
fn raw_exchange(sock: &Path, bytes: &[u8]) -> Vec<u8> {
    let mut s = UnixStream::connect(sock).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let _ = s.write_all(bytes); // the host may close while we are still writing an oversize body
    let mut out = Vec::new();
    match s.read_to_end(&mut out) {
        Ok(_) => out,
        Err(e) => panic!("host kept a malformed connection open: {e}"),
    }
}

fn host() -> Host {
    start_host(
        "frames",
        &["--synthetic", "--approve", "all", "--grant", "screen.read"],
    )
}

/// The host answers a fresh, valid connection: it is alive after whatever came before.
fn alive(h: &Host) {
    let d = client(h, "s04-alive")
        .describe()
        .expect("host still serves a valid client");
    assert_eq!(
        d["protocol"]["major"],
        json!(monio_native_core::protocol::PROTOCOL_MAJOR),
        "host.describe answers after the bad input"
    );
    assert!(d["groups"].is_array());
}

#[test]
fn malformed_frames_close_their_connection_and_the_host_survives() {
    let h = host();
    let sock = h.rt.join("host.sock");
    let overlong_id = format!(
        r#"{{"jsonrpc":"2.0","id":"{}","method":"host.health"}}"#,
        "x".repeat(200)
    );
    let deep = format!("{}{}", "[".repeat(300), "]".repeat(300));
    let cases: Vec<(&str, Vec<u8>)> = vec![
        ("not json", frame(b"this is not json")),
        ("binary garbage", frame(&[0xff; 64])),
        ("json array", frame(b"[1,2,3]")),
        (
            "missing id",
            frame(br#"{"jsonrpc":"2.0","method":"host.health"}"#),
        ),
        (
            "wrong jsonrpc",
            frame(br#"{"jsonrpc":"1.0","id":1,"method":"host.health"}"#),
        ),
        (
            "object id",
            frame(br#"{"jsonrpc":"2.0","id":{"a":1},"method":"host.health"}"#),
        ),
        ("overlong id", frame(overlong_id.as_bytes())),
        ("deeply nested json", frame(deep.as_bytes())),
        (
            "oversize length prefix",
            ((MAX_FRAME as u32) + 1).to_be_bytes().to_vec(),
        ),
        ("zero length prefix", vec![0, 0, 0, 0]),
    ];
    for (name, bytes) in &cases {
        let sent = raw_exchange(&sock, bytes);
        assert!(
            sent.is_empty(),
            "{name}: no reply for a non-request frame, got {} bytes",
            sent.len()
        );
        alive(&h);
    }
}

#[test]
fn typed_errors_for_unknown_methods_and_wrong_types_and_the_session_keeps_working() {
    let h = host();
    let no_session = |name: &str| client(&h, name);
    let with_session = |name: &str| {
        let mut c = client(&h, name);
        c.open_session_with(&["metadata.list", "target.select", "screen.read"])
            .unwrap();
        c
    };
    let cases: Vec<(&str, Value, Vec<ErrorCode>, bool)> = vec![
        (
            "no.such.method",
            json!({}),
            vec![ErrorCode::Unsupported],
            false,
        ),
        (
            "session.open",
            json!({ "request": "screen.read" }),
            vec![ErrorCode::BadRequest],
            false,
        ),
        (
            "session.open",
            json!({ "request": vec!["screen.read"; 33] }),
            vec![ErrorCode::BadRequest],
            false,
        ),
        (
            "session.open",
            json!({ "request": ["root.everything"] }),
            vec![ErrorCode::BadRequest],
            false,
        ),
        (
            "targets.pick",
            json!({ "target": 42 }),
            vec![ErrorCode::BadRequest],
            true,
        ),
        (
            "targets.pick",
            json!({ "target": "\u{0}\u{1}bogus" }),
            vec![ErrorCode::NotFound, ErrorCode::StaleTarget],
            true,
        ),
        (
            "capture.latest",
            json!({ "subscription": null }),
            vec![ErrorCode::BadRequest],
            true,
        ),
        (
            "capture.subscribe",
            json!({ "target": ["a"] }),
            vec![ErrorCode::BadRequest],
            true,
        ),
    ];
    for (method, params, codes, needs_session) in cases {
        let mut c = if needs_session {
            with_session("s04-typed")
        } else {
            no_session("s04-typed")
        };
        let e = refused(c.call(method, params.clone()));
        assert!(
            codes.contains(&e.code),
            "{method} {params}: expected {codes:?}, got {e:?}"
        );
        // The same connection still answers a valid call after the refusal.
        if needs_session {
            c.call("targets.list", json!({}))
                .expect("valid call after a refusal");
        } else {
            c.describe().expect("valid call after a refusal");
        }
    }
    alive(&h);
}
