#![cfg(all(
    unix,
    feature = "trajectory",
    feature = "input-control",
    feature = "window"
))]
//! Group `trajectory` redaction (SIMULATED providers). Redaction runs before any byte reaches the writer, so these
//! tests grep the WHOLE exported folder: typed text, set values, secure-field content, the fixture password, window
//! titles and frame payloads must never appear; lengths do (except for secure fields).
//!
//! Negative control (run by hand, recorded in the lane log): make `redact_params` copy `text` verbatim and
//! `typed_text_and_secure_field_content_never_reach_disk` fails on TEXT_MARKER.
#[path = "trajectory_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::path::PathBuf;
use support::*;

const SECRET_MARKER: &str = "SECRETMARKER-7f3a";
const TEXT_MARKER: &str = "TEXTMARKER-91bc";
const VALUE_MARKER: &str = "VALUEMARKER-55de";

fn export(c: &mut monio_native_client::Client, id: &str) -> PathBuf {
    let ex = c.call("trajectory.export", json!({"trajId": id})).unwrap();
    PathBuf::from(ex["dir"].as_str().unwrap())
}

#[test]
fn typed_text_and_secure_field_content_never_reach_disk() {
    let h = host("redact", Opts::default());
    let mut c = h.client("redact");
    let t = ready(&mut c);
    let id = start(&mut c, json!({"options": {"tree": "inline"}}));
    subscribe_and_wait(&mut c, &t);
    // 1: snapshot (inline tree), 2: secure type (refused), 3: secure set_value (refused), 4: snapshot,
    // 5: ordinary type, 6: ordinary set_value, 7: snapshot, 8: element read of the password field.
    let pw = snap_token(&mut c, &t, "Password");
    let e = rpc_err(c.call(
        "input.act",
        json!({"op": "type", "elementToken": pw, "text": SECRET_MARKER}),
    ));
    assert_eq!(e.reason.as_deref(), Some("secureField"));
    let e = rpc_err(c.call(
        "input.act",
        json!({"op": "set_value", "elementToken": pw, "value": SECRET_MARKER}),
    ));
    assert_eq!(e.code, ErrorCode::NotAuthorized);
    let name = snap_token(&mut c, &t, "Name");
    c.call(
        "input.act",
        json!({"op": "type", "elementToken": name, "text": TEXT_MARKER}),
    )
    .unwrap();
    let r = c.call(
        "input.act",
        json!({"op": "set_value", "elementToken": name, "value": VALUE_MARKER}),
    );
    let _ = r; // delivered or refused by the synthetic provider: either way it is a turn
    let pw = snap_token(&mut c, &t, "Password");
    c.call("ui.element", json!({"elementToken": pw})).unwrap();
    let dir = export(&mut c, &id);
    // The markers and the fixture's secure value appear nowhere in the folder.
    for needle in [SECRET_MARKER, TEXT_MARKER, VALUE_MARKER, "hunter2"] {
        assert!(!folder_contains(&dir, needle), "{needle} reached disk");
    }
    // Positive control: the files are there and the ordinary lengths are recorded.
    let typed = action(&dir, 5);
    assert_eq!(typed["method"], "input.act");
    assert_eq!(typed["params"]["textLength"], TEXT_MARKER.len(), "{typed}");
    assert_eq!(action(&dir, 6)["params"]["valueLength"], VALUE_MARKER.len());
    // Secure turns: refusal only, no length, element marked secure.
    for n in [2, 3] {
        let a = action(&dir, n);
        assert_eq!(a["error"]["reason"], "secureField", "{a}");
        assert_eq!(a["element"]["secure"], true);
        assert!(
            a["params"].get("textLength").is_none() && a["params"].get("valueLength").is_none(),
            "{a}"
        );
    }
    // The inline tree has the secure element without any value field.
    let tree: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("turn-0001/tree.json")).unwrap()).unwrap();
    let pwd = tree["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["label"] == "Password")
        .unwrap();
    assert!(
        pwd.get("value").is_none() && pwd.get("valueLength").is_none(),
        "{pwd}"
    );
}

#[test]
fn single_printable_keys_are_redacted_but_named_keys_are_kept() {
    let h = host("keys", Opts::default());
    let mut c = h.client("keys");
    let t = ready(&mut c);
    let id = start(&mut c, json!({}));
    for k in ["q", "Z"] {
        let _ = c.call("input.act", json!({"op": "key", "target": t, "key": k}));
    }
    let _ = c.call(
        "input.act",
        json!({"op": "key", "target": t, "key": "return"}),
    );
    let dir = export(&mut c, &id);
    assert_eq!(action(&dir, 1)["params"]["keyRedacted"], true);
    assert!(action(&dir, 2)["params"].get("key").is_none());
    assert_eq!(action(&dir, 3)["params"]["key"], "return");
}

#[test]
fn window_titles_and_frame_payloads_are_never_stored() {
    let h = host("titles", Opts::default());
    let mut c = h.client("titles");
    let t = ready(&mut c);
    let id = start(&mut c, json!({}));
    let sub = subscribe_and_wait(&mut c, &t);
    let w = c.call("window.list", json!({})).unwrap();
    let approved_title = w["windows"]
        .as_array()
        .unwrap()
        .iter()
        .find_map(|w| w["title"].as_str())
        .expect("the approved window shows its title to the session")
        .to_string();
    let p = c.call("targets.pick", json!({"target": t})).unwrap();
    assert!(p["title"].is_string());
    let fr = c
        .call("capture.latest", json!({"subscription": sub}))
        .unwrap();
    let payload = fr["payloadB64"].as_str().unwrap().to_string();
    let dir = export(&mut c, &id);
    assert!(
        !folder_contains(&dir, &approved_title),
        "titles are omitted"
    );
    assert!(
        !folder_contains(&dir, &payload),
        "frame payloads are never stored"
    );
    assert!(
        !folder_contains(&dir, "SRC-A"),
        "no pixels from capture.latest"
    );
    assert_eq!(action(&dir, 3)["method"], "capture.latest");
    assert_eq!(
        action(&dir, 3)["result"]["meta"]["format"],
        "synthetic-bgra-marker"
    );
}

#[test]
fn screenshots_only_of_the_approved_window_acted_on() {
    let h = host("shots", Opts::default());
    let mut c = h.client("shots");
    open(&mut c, ALL);
    let ts: Vec<String> = c.call("targets.list", json!({})).unwrap()["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["target"].as_str().unwrap().to_string())
        .collect();
    let (a, b, cc) = (&ts[0], &ts[1], &ts[2]);
    c.call("targets.pick", json!({"target": a})).unwrap();
    c.call("targets.pick", json!({"target": cc})).unwrap();
    let id = start(&mut c, json!({}));
    subscribe_and_wait(&mut c, a);
    subscribe_and_wait(&mut c, cc);
    c.call(
        "input.act",
        json!({"op": "click", "target": a, "x": 5, "y": 5}),
    )
    .unwrap();
    c.call(
        "input.act",
        json!({"op": "click", "target": cc, "x": 5, "y": 5}),
    )
    .unwrap();
    // B is not approved: refused, and no screenshot of it.
    let _ = rpc_err(c.call(
        "input.act",
        json!({"op": "click", "target": b, "x": 5, "y": 5}),
    ));
    // window.list acts on no window: no screenshot.
    c.call("window.list", json!({})).unwrap();
    let dir = export(&mut c, &id);
    let marker = |n: u64| {
        let b = std::fs::read(dir.join(format!("turn-{n:04}/after.synthetic"))).unwrap();
        monio_native_core::capture::parse_synthetic(&b).unwrap().0
    };
    assert_eq!(marker(1), "SRC-A");
    assert_eq!(marker(2), "SRC-C");
    assert!(!dir.join("turn-0003/after.synthetic").exists());
    assert!(!dir.join("turn-0004/after.synthetic").exists());
    assert!(!folder_contains(&dir, "SRC-B"));
    let shots: Vec<_> = files(&dir)
        .into_iter()
        .filter(|f| {
            f.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("after.")
        })
        .collect();
    assert_eq!(shots.len(), 2, "{shots:?}");
}

#[test]
fn no_screenshot_without_screen_read_option_none_or_a_subscription() {
    let h = host("noshot", Opts::default());
    // Without screen.read.
    let mut c = h.client("noshot-a");
    let caps: Vec<&str> = ALL
        .iter()
        .copied()
        .filter(|c| *c != "screen.read")
        .collect();
    let t = ready_with(&mut c, &caps);
    let id = start(&mut c, json!({}));
    c.call(
        "input.act",
        json!({"op": "click", "target": t, "x": 5, "y": 5}),
    )
    .unwrap();
    let dir = export(&mut c, &id);
    assert_eq!(action(&dir, 1)["screenshot"]["skipped"], "notGranted");
    // screenshots: none.
    let mut c = h.client("noshot-b");
    let t = ready(&mut c);
    let id = start(&mut c, json!({"options": {"screenshots": "none"}}));
    subscribe_and_wait(&mut c, &t);
    c.call(
        "input.act",
        json!({"op": "click", "target": t, "x": 5, "y": 5}),
    )
    .unwrap();
    let dir = export(&mut c, &id);
    assert!(action(&dir, 1).get("screenshot").is_none());
    assert!(!dir.join("turn-0001/after.synthetic").exists());
    // A subscription made BEFORE the trajectory started is not used.
    let mut c = h.client("noshot-c");
    let t = ready(&mut c);
    subscribe_and_wait(&mut c, &t);
    let id = start(&mut c, json!({}));
    c.call(
        "input.act",
        json!({"op": "click", "target": t, "x": 5, "y": 5}),
    )
    .unwrap();
    let dir = export(&mut c, &id);
    assert_eq!(action(&dir, 1)["screenshot"]["skipped"], "noCapture");
}

#[test]
fn tree_reference_is_the_default_and_holds_no_elements() {
    let h = host("treeref", Opts::default());
    let mut c = h.client("treeref");
    let t = ready(&mut c);
    let id = start(&mut c, json!({}));
    let s = c.call("ui.snapshot", json!({"target": t})).unwrap();
    let dir = export(&mut c, &id);
    let a = action(&dir, 1);
    assert_eq!(a["tree"]["snapshotId"], s["snapshot"], "{a}");
    assert!(!dir.join("turn-0001/tree.json").exists());
    assert!(
        !folder_contains(&dir, "Counter"),
        "no element labels without an inline tree"
    );
}
