#![cfg(all(feature = "input-hook", feature = "input-inject"))]
//! G14 refusal matrix (SIMULATED providers, in-process host). Run:
//! `cargo test -p monio-native-host --features input-hook,input-inject`.
#[path = "inputhook_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::inputhook::{
    EventClass, HookPolicy, KeysPolicy, UnimplementedPlatform, parse_policy,
};
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::Ordering;
use support::*;

fn group<'a>(d: &'a serde_json::Value, id: &str) -> &'a serde_json::Value {
    d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap()
}

#[test]
fn no_policy_means_policy_missing_for_both_groups() {
    let h = host(
        "nopol",
        Opts {
            policy: None,
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let d = c.describe().unwrap();
    for g in ["input-hook", "input-inject"] {
        assert_eq!(group(&d, g)["state"], "backendUnavailable", "{g}");
        assert_eq!(group(&d, g)["deniedReason"], "policyMissing", "{g}");
        assert_eq!(group(&d, g)["mcp"], "never");
    }
    let r = open(&mut c, ALL_CAPS);
    for cap in &ALL_CAPS[2..] {
        assert_eq!(r["deniedReasons"][*cap], "policyMissing", "{cap}: {r}");
    }
    let e = rpc_err(c.call("inputhook.start", json!({})));
    assert_eq!(e.code, ErrorCode::NotAuthorized, "not granted first: {e:?}");
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 0);
}

#[test]
fn policy_without_inject_section_keeps_inject_policy_missing() {
    let p = POLICY.replace(r#","inject":{"ratePerSecond":20,"maxPerSession":30}"#, "");
    let h = host(
        "noinj",
        Opts {
            policy: Some(p),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let r = open(&mut c, ALL_CAPS);
    assert_eq!(r["deniedReasons"]["input.inject"], "policyMissing", "{r}");
    assert!(
        r["granted"]
            .as_array()
            .unwrap()
            .contains(&json!("input.hook.listen")),
        "positive control {r}"
    );
}

#[test]
fn indicator_missing_refuses_the_hook_group() {
    let h = host(
        "noind",
        Opts {
            indicator: false,
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let r = open(&mut c, ALL_CAPS);
    assert_eq!(
        r["deniedReasons"]["input.hook.listen"], "indicatorMissing",
        "{r}"
    );
    assert_eq!(
        group(&c.describe().unwrap(), "input-hook")["deniedReason"],
        "indicatorMissing"
    );
}

#[test]
fn consent_is_read_never_requested() {
    let h = host("consent", Opts::default());
    *h.hook.listen_ok.lock().unwrap() = Some(false);
    *h.inject.post_ok.lock().unwrap() = None; // unknown counts as not granted
    let mut c = h.client("t");
    let r = open(&mut c, ALL_CAPS);
    assert_eq!(
        r["deniedReasons"]["input.hook.listen"], "consentNeeded",
        "{r}"
    );
    assert_eq!(r["deniedReasons"]["input.inject"], "consentNeeded", "{r}");
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 0);
}

#[test]
fn consent_revoked_after_open_refuses_start() {
    let h = host("consent2", Opts::default());
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    *h.hook.listen_ok.lock().unwrap() = Some(false);
    let e = rpc_err(c.call("inputhook.start", json!({})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::ConsentNeeded, Some("consentNeeded"))
    );
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 0);
}

#[test]
fn not_granted_without_host_grant_and_never_implied() {
    // The host grants input.control and screen.read only: neither implies any hook or inject capability.
    let h = host(
        "implied",
        Opts {
            grant: vec!["input.control", "screen.read"],
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let r = open(
        &mut c,
        &[
            "input.hook.listen",
            "input.hook.grab",
            "input.inject",
            "input.inject.keys",
            "input.hook.listen.keys",
        ],
    );
    assert_eq!(r["granted"], json!([]), "{r}");
    for cap in ["input.hook.listen", "input.inject"] {
        assert_eq!(r["deniedReasons"][cap], "notGranted", "{r}");
    }
    let e = rpc_err(c.call("inputhook.start", json!({})));
    assert_eq!(e.reason.as_deref(), Some("notGranted"));
    let e = rpc_err(c.call("inputinject.send", json!({"target": "x", "events": []})));
    assert_eq!(e.reason.as_deref(), Some("notGranted"));
}

#[test]
fn keys_and_grab_need_the_policy_too() {
    let p = POLICY.replace(r#""allowGrab":true"#, r#""allowGrab":false"#);
    let h = host(
        "kg",
        Opts {
            policy: Some(p),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let r = open(&mut c, ALL_CAPS);
    assert_eq!(
        r["deniedReasons"]["input.hook.listen.keys"], "policy",
        "keys:none policy {r}"
    );
    assert_eq!(r["deniedReasons"]["input.hook.grab"], "policy", "{r}");
    let e = rpc_err(c.call("inputhook.start", json!({"grab": true, "block": ["key"]})));
    assert_eq!(
        e.code,
        ErrorCode::NotAuthorized,
        "grab capability absent: {e:?}"
    );
}

#[test]
fn grab_without_escape_chord_is_refused() {
    // An embedder-built policy can skip the parser's check; the host still refuses.
    let mut p: HookPolicy = parse_policy(POLICY).unwrap();
    p.escape_chord = None;
    let h = host(
        "nochord",
        Opts {
            policy_obj: Some(p),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    let e = rpc_err(c.call("inputhook.start", json!({"grab": true, "block": ["key"]})));
    assert_eq!(e.reason.as_deref(), Some("escapeChordMissing"), "{e:?}");
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 0);
}

#[test]
fn limits_above_the_policy_ceiling_are_refused() {
    let mut p: HookPolicy = parse_policy(POLICY).unwrap();
    p.classes = vec![EventClass::PointerMove, EventClass::Key];
    p.keys = KeysPolicy::None;
    let h = host(
        "ceil",
        Opts {
            policy_obj: Some(p),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    open(&mut c, ALL_CAPS);
    for params in [
        json!({"rate": 1001}),
        json!({"maxDurationSeconds": 61}),
        json!({"classes": ["wheel"]}),
    ] {
        let e = rpc_err(c.call("inputhook.start", params.clone()));
        assert_eq!(
            e.reason.as_deref(),
            Some("limitAboveCeiling"),
            "{params}: {e:?}"
        );
    }
    for params in [
        json!({"rate": 0}),
        json!({"grab": true}),
        json!({"block": ["key"]}),
        json!({"grab": "yes"}),
    ] {
        assert_eq!(
            rpc_err(c.call("inputhook.start", params.clone())).code,
            ErrorCode::BadRequest,
            "{params}"
        );
    }
    assert_eq!(h.hook.installs.load(Ordering::SeqCst), 0);
    // Positive control: lower than the ceiling starts.
    let r = c
        .call(
            "inputhook.start",
            json!({"rate": 10, "maxDurationSeconds": 5, "classes": ["key"]}),
        )
        .unwrap();
    assert_eq!(r["rate"], 10);
    assert_eq!(r["keys"], "none");
}

#[test]
fn other_platforms_report_platform_not_implemented() {
    let h = host(
        "plat",
        Opts {
            hook: Some(Arc::new(UnimplementedPlatform)),
            inject: Some(Arc::new(UnimplementedPlatform)),
            ..Default::default()
        },
    );
    let mut c = h.client("t");
    let d = c.describe().unwrap();
    for g in ["input-hook", "input-inject"] {
        assert_eq!(group(&d, g)["state"], "backendUnavailable");
        assert_eq!(group(&d, g)["detail"], "platformNotImplemented", "{g}");
    }
    let r = open(&mut c, ALL_CAPS);
    assert_eq!(
        r["deniedReasons"]["input.hook.listen"], "backendUnavailable",
        "{r}"
    );
}

#[test]
fn one_hook_per_host_and_indicator_failure_starts_nothing() {
    let h = host("busy", Opts::default());
    let (mut a, mut b) = (h.client("a"), h.client("b"));
    open(&mut a, ALL_CAPS);
    open(&mut b, ALL_CAPS);
    h.ind.fail_show.store(true, Ordering::SeqCst);
    let e = rpc_err(a.call("inputhook.start", json!({})));
    assert_eq!(e.reason.as_deref(), Some("indicatorFailed"), "{e:?}");
    assert_eq!(
        h.hook.installs.load(Ordering::SeqCst),
        0,
        "nothing installed"
    );
    h.ind.fail_show.store(false, Ordering::SeqCst);
    h.ind.panic.store(true, Ordering::SeqCst);
    assert_eq!(
        rpc_err(a.call("inputhook.start", json!({})))
            .reason
            .as_deref(),
        Some("indicatorFailed"),
        "panic = fail"
    );
    h.ind.panic.store(false, Ordering::SeqCst);
    a.call("inputhook.start", json!({})).unwrap();
    let e = rpc_err(b.call("inputhook.start", json!({})));
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Busy, Some("hookBusy"))
    );
    // Another session sees nothing of the hook.
    assert_eq!(
        b.call("inputhook.state", json!({})).unwrap()["state"],
        "idle"
    );
    assert_eq!(
        rpc_err(b.call("inputhook.poll", json!({})))
            .reason
            .as_deref(),
        Some("noHook")
    );
    assert!(
        !b.call("inputhook.stop", json!({})).unwrap()["stopped"]
            .as_bool()
            .unwrap()
    );
    assert!(h.hook.is_installed(), "b cannot stop a's hook");
}

#[test]
fn describe_lists_methods_and_no_mcp_tools() {
    let h = host("desc", Opts::default());
    let mut c = h.client("t");
    let d = c.describe().unwrap();
    let m = d["methods"].as_array().unwrap();
    for x in [
        "inputhook.start",
        "inputhook.poll",
        "inputinject.send",
        "inputinject.state",
    ] {
        assert!(m.contains(&json!(x)), "{x}");
    }
    assert_eq!(d["mcpTools"], json!([]));
    assert_eq!(group(&d, "input-hook")["state"], "available");
    assert_eq!(group(&d, "input-hook")["policy"]["keys"], "none");
    assert_eq!(group(&d, "input-hook")["simulated"], true);
}
