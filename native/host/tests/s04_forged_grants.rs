//! S04 forged grants. A `--grant` the build cannot honour never enables a capability; a client cannot ask for more than
//! the host granted; and a second session cannot use another session's targets, snapshots, element tokens or
//! subscriptions. SIMULATED providers. Every refusal is a typed error and carries no data.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use serde_json::json;
use support::*;

/// Capabilities whose group no build of this crate compiles in (registry `notCompiledIn` everywhere).
const NEVER_COMPILED: &[&str] = &[
    "camera.read",
    "audio.mic",
    "audio.playback",
    "input.observe",
    "input.grab",
    #[cfg(not(feature = "record"))]
    "screen.record",
    #[cfg(not(feature = "trajectory"))]
    "artifact.export",
];

#[test]
fn a_grant_for_a_group_this_build_lacks_never_enables_it() {
    let mut forged: Vec<&str> = NEVER_COMPILED.to_vec();
    forged.push("screen.read"); // the one the build really has: positive control in the same host
    forged.push("root.everything"); // not a capability at all
    let grant = csv(&forged);
    let h = start_host(
        "forged",
        &["--synthetic", "--approve", "all", "--grant", grant.as_str()],
    );
    for cap in NEVER_COMPILED {
        let r = client(&h, "s04-forged")
            .call("session.open", json!({ "request": [cap] }))
            .unwrap();
        assert_eq!(
            r["granted"],
            json!([]),
            "forged grant for {cap} must not enable it: {r}"
        );
        assert_eq!(r["deniedReasons"][*cap], "notCompiledIn", "{cap}: {r}");
    }
    // Positive control: the same host grants the capability it really has.
    let r = client(&h, "s04-real")
        .call("session.open", json!({ "request": ["screen.read"] }))
        .unwrap();
    assert_eq!(
        r["granted"],
        json!(["screen.read"]),
        "real grant works: {r}"
    );
    // A name outside the closed capability set is a bad request, not a grant.
    let e = refused(
        client(&h, "s04-bogus").call("session.open", json!({ "request": ["root.everything"] })),
    );
    assert_eq!(e.code, ErrorCode::BadRequest, "{e:?}");
}

#[test]
fn a_client_cannot_ask_for_more_than_the_host_granted() {
    let h = start_host(
        "narrow",
        &["--synthetic", "--approve", "all", "--grant", "screen.read"],
    );
    let asked = [
        "screen.read",
        "ui.read",
        "input.control",
        "window.list",
        "ui.act",
    ];
    let r = client(&h, "s04-greedy")
        .call("session.open", json!({ "request": asked }))
        .unwrap();
    assert_eq!(
        r["granted"],
        json!(["screen.read"]),
        "only the host grant: {r}"
    );
    for cap in &asked[1..] {
        assert!(
            r["deniedReasons"][*cap] == "notGranted" || r["deniedReasons"][*cap] == "notCompiledIn",
            "{cap} must be refused with a reason: {r}"
        );
    }
    // Positive control: the granted capability is what the session can use; the denied one is refused at the RPC.
    let mut c = client(&h, "s04-narrow");
    c.open_session_with(&asked).unwrap();
    let e = refused(c.call("window.list", json!({})));
    assert!(
        matches!(e.code, ErrorCode::NotAuthorized | ErrorCode::Unsupported),
        "window.list without its grant: {e:?}"
    );
}

#[test]
fn a_second_session_cannot_use_another_sessions_targets_subscriptions_or_element_tokens() {
    let ui = cfg!(feature = "ui-tree");
    let grant = if ui {
        "screen.read,ui.read,input.control,ui.act"
    } else {
        "screen.read"
    };
    let h = start_host(
        "iso",
        &["--synthetic", "--approve", "all", "--grant", grant],
    );
    let want = [
        "metadata.list",
        "target.select",
        "screen.read",
        "ui.read",
        "input.control",
        "ui.act",
    ];

    // Session A: picks a target and owns a subscription (and, when built, a snapshot with element tokens).
    let mut a = client(&h, "s04-a");
    a.open_session_with(&want).unwrap();
    let t0 = a.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    a.call("targets.pick", json!({ "target": t0 })).unwrap();
    let sub_a = a
        .call("capture.subscribe", json!({ "target": t0 }))
        .unwrap()["subscription"]
        .as_str()
        .unwrap()
        .to_string();
    let tok_a = if ui {
        let snap = a.call("ui.snapshot", json!({ "target": t0 })).unwrap();
        let tok = snap["elements"][0]["elementToken"]
            .as_str()
            .unwrap()
            .to_string();
        assert!(
            tok.contains(':'),
            "element token carries the snapshot id: {tok}"
        );
        Some(tok)
    } else {
        None
    };

    // Session B: same grants, lists the same targets, but approved none of them.
    let mut b = client(&h, "s04-b");
    b.open_session_with(&want).unwrap();
    b.call("targets.list", json!({})).unwrap();

    let e = refused(b.call("capture.latest", json!({ "subscription": sub_a })));
    assert_eq!(
        e.code,
        ErrorCode::NotAuthorized,
        "latest on A's subscription: {e:?}"
    );
    let e = refused(b.call("capture.next", json!({ "subscription": sub_a })));
    assert_eq!(
        e.code,
        ErrorCode::NotAuthorized,
        "next on A's subscription: {e:?}"
    );
    let e = refused(b.call("capture.unsubscribe", json!({ "subscription": sub_a })));
    assert_eq!(
        e.code,
        ErrorCode::NotFound,
        "unsubscribe A's subscription: {e:?}"
    );
    let e = refused(b.call("capture.subscribe", json!({ "target": t0 })));
    assert_eq!(
        e.code,
        ErrorCode::NotAuthorized,
        "subscribe to an unapproved target: {e:?}"
    );
    if let Some(tok) = &tok_a {
        let e = refused(b.call("ui.snapshot", json!({ "target": t0 })));
        assert_eq!(
            e.code,
            ErrorCode::NotAuthorized,
            "snapshot of an unapproved target: {e:?}"
        );
        let e = refused(b.call("ui.element", json!({ "elementToken": tok })));
        assert!(
            matches!(
                e.code,
                ErrorCode::NotFound | ErrorCode::StaleTarget | ErrorCode::NotAuthorized
            ),
            "element token of A in B: {e:?}"
        );
        if cfg!(feature = "input-control") {
            let e = refused(b.call(
                "input.act",
                json!({ "op": "click", "elementToken": tok, "x": 1, "y": 1 }),
            ));
            assert!(
                matches!(
                    e.code,
                    ErrorCode::NotFound | ErrorCode::StaleTarget | ErrorCode::NotAuthorized
                ),
                "input through A's element token: {e:?}"
            );
        }
    }

    // Positive control: A still owns and can use its own subscription and element token after B's attempts.
    let r = a
        .call("capture.unsubscribe", json!({ "subscription": sub_a }))
        .unwrap();
    assert_eq!(
        r["released"],
        json!(true),
        "A releases its own subscription: {r}"
    );
    if let Some(tok) = &tok_a {
        let r = a
            .call("ui.element", json!({ "elementToken": tok }))
            .unwrap();
        assert_eq!(
            r["elementToken"],
            json!(tok),
            "A resolves its own element token: {r}"
        );
    }
}
