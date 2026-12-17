#![cfg(feature = "display")]
#![allow(clippy::result_large_err)]
//! Group `display` refusal matrix over a real `monio-host --synthetic` child (SIMULATED provider): no grant, not
//! approved, unknown id, region outside / empty / oversized / malformed, maxBytes, format, other session, stopped.
mod display_support;
use display_support::*;
use monio_native_client::Client;
use monio_native_core::error::ErrorCode::*;
use serde_json::json;

#[test]
fn no_grant_no_display_access() {
    // The operator did not grant screen.display.read: session.open denies it and every display method is refused.
    let h = host_with("nogrant", "all", "screen.read", &[]);
    let mut c = Client::connect(&h.rt, "t").unwrap();
    let r = c
        .call(
            "session.open",
            json!({"request": ["metadata.list", "target.select", CAP]}),
        )
        .unwrap();
    assert_eq!(r["deniedReasons"][CAP], "notGranted", "{r}");
    for m in ["display.list", "display.pick", "display.capture"] {
        let e = err(c.call(m, json!({"displayId": "3"})));
        assert_eq!(e.code, NotAuthorized, "{m}: {e:?}");
    }
}

#[test]
fn screen_read_does_not_imply_display_read() {
    let h = host_with("scr", "all", "screen.read,screen.display.read", &[]);
    let mut c = Client::connect(&h.rt, "t").unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.read"])
        .unwrap();
    assert_eq!(err(c.call("display.list", json!({}))).code, NotAuthorized);
}

#[test]
fn unapproved_display_is_refused_with_next_action() {
    let h = host();
    let mut c = session(&h);
    let e = err(c.call("display.capture", json!({"displayId": "3"})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (NotAuthorized, Some("displayNotApproved"))
    );
    assert_eq!(e.next_action.as_deref(), Some("display.pick"));
}

#[test]
fn approval_policy_none_or_app_names_never_approves_a_display() {
    for approve in ["none", "FixtureOne"] {
        let h = host_with("pol", approve, CAP, &[]);
        let mut c = session(&h);
        let e = err(c.call("display.pick", json!({"displayId": "3"})));
        assert_eq!(
            (e.code, e.next_action.as_deref()),
            (ConsentNeeded, Some("showHostConsent")),
            "{approve}"
        );
        refusal(
            c.call("display.capture", json!({"displayId": "3"})),
            NotAuthorized,
            "displayNotApproved",
        );
    }
}

#[test]
fn unknown_display_id_is_refused_before_anything_else() {
    let h = host();
    let mut c = session(&h);
    refusal(
        c.call("display.pick", json!({"displayId": "999"})),
        NotFound,
        "unknownDisplay",
    );
    refusal(
        c.call("display.capture", json!({"displayId": "999"})),
        NotFound,
        "unknownDisplay",
    );
    assert_eq!(err(c.call("display.capture", json!({}))).code, BadRequest);
}

/// NEGATIVE CONTROL target: removing the bounds check in `resolve_region` makes this test fail (the synthetic
/// provider itself would happily generate pixels outside the display).
#[test]
fn region_outside_the_display_is_refused_never_clamped() {
    let h = host();
    let mut c = session(&h);
    c.call("display.pick", json!({"displayId": "3"})).unwrap();
    for r in [
        region(100, 0, 100, 10), // right edge crosses 160
        region(0, 50, 10, 60),   // bottom crosses 100
        region(160, 0, 1, 1),    // first pixel past the edge
        region(-1, 0, 5, 5),     // negative origin
        region(0, -3, 5, 5),
        region(5000, 5000, 5, 5), // far away
    ] {
        refusal(
            c.call(
                "display.capture",
                json!({"displayId": "3", "region": r.clone()}),
            ),
            BadRequest,
            "regionOutsideDisplay",
        );
    }
}

#[test]
fn empty_oversized_and_malformed_regions_are_typed() {
    let h = host();
    let mut c = session(&h);
    c.call("display.pick", json!({"displayId": "1"})).unwrap();
    let cap = |c: &mut Client, r: serde_json::Value| {
        c.call("display.capture", json!({"displayId": "1", "region": r}))
    };
    refusal(cap(&mut c, region(0, 0, 0, 10)), BadRequest, "emptyRegion");
    refusal(cap(&mut c, region(0, 0, 10, -2)), BadRequest, "emptyRegion");
    refusal(
        cap(&mut c, region(0, 0, 40_000, 10)),
        ResourceLimit,
        "regionTooLarge",
    );
    refusal(
        cap(&mut c, region(0, 0, 20_000, 20_000)),
        ResourceLimit,
        "regionTooLarge",
    );
    refusal(
        cap(&mut c, json!({"x": 0.5, "y": 0, "w": 4, "h": 4})),
        BadRequest,
        "badRegion",
    );
    refusal(cap(&mut c, json!("all")), BadRequest, "badRegion");
    refusal(cap(&mut c, json!({"x": 0})), BadRequest, "badRegion");
}

#[test]
fn max_bytes_exceeded_returns_no_image() {
    let h = host();
    let mut c = session(&h);
    c.call("display.pick", json!({"displayId": "2"})).unwrap();
    // 100x100 RGB is 30 000 raw bytes: over a 1 000 byte ceiling.
    let e = err(c.call(
        "display.capture",
        json!({"displayId": "2", "region": region(0, 0, 100, 100), "maxBytes": 1000}),
    ));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ResourceLimit, Some("maxBytesExceeded"))
    );
    assert!(!e.message.contains("iVBOR"), "no image bytes in a refusal");
    // The whole 2880x1800 display is ~15 MB: refused under the inline ceiling even when the caller asks for more.
    c.call("display.pick", json!({"displayId": "1"})).unwrap();
    refusal(
        c.call(
            "display.capture",
            json!({"displayId": "1", "maxBytes": 100_000_000}),
        ),
        ResourceLimit,
        "maxBytesExceeded",
    );
    refusal(
        c.call("display.capture", json!({"displayId": "2", "maxBytes": 0})),
        BadRequest,
        "badMaxBytes",
    );
}

#[test]
fn format_is_validated_and_synthetic_has_no_jpeg() {
    let h = host();
    let mut c = session(&h);
    c.call("display.pick", json!({"displayId": "3"})).unwrap();
    refusal(
        c.call(
            "display.capture",
            json!({"displayId": "3", "format": "gif"}),
        ),
        BadRequest,
        "badFormat",
    );
    refusal(
        c.call(
            "display.capture",
            json!({"displayId": "3", "format": "jpeg"}),
        ),
        Unsupported,
        "formatUnsupported",
    );
}

#[test]
fn another_sessions_approval_and_data_are_not_visible() {
    let h = host();
    let mut a = session(&h);
    let mut b = session(&h);
    a.call("display.pick", json!({"displayId": "3"})).unwrap();
    a.call("display.capture", json!({"displayId": "3"}))
        .unwrap();
    // B has the capability but never approved the display: A's approval does not carry over.
    refusal(
        b.call("display.capture", json!({"displayId": "3"})),
        NotAuthorized,
        "displayNotApproved",
    );
    let l = b.call("display.list", json!({})).unwrap();
    assert!(
        l["displays"]
            .as_array()
            .unwrap()
            .iter()
            .all(|d| d["approved"] == false)
    );
    let l = a.call("display.list", json!({})).unwrap();
    assert!(
        l["displays"]
            .as_array()
            .unwrap()
            .iter()
            .any(|d| d["displayId"] == "3" && d["approved"] == true)
    );
}

#[test]
fn stopped_session_gets_no_image() {
    let h = host();
    let mut c = session(&h);
    c.call("display.pick", json!({"displayId": "3"})).unwrap();
    c.stop().unwrap();
    for m in ["display.list", "display.capture"] {
        let e = err(c.call(m, json!({"displayId": "3"})));
        assert_eq!(e.code, Stopped, "{m}");
    }
}

#[test]
fn display_methods_need_a_session() {
    let h = host();
    let mut c = Client::connect(&h.rt, "t").unwrap();
    assert_eq!(err(c.call("display.list", json!({}))).code, NotAuthorized);
}
