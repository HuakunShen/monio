//! S04 no prompt and no capture without a grant. The host runs with a real `--helper` path (not `--synthetic`) and
//! no `--grant`. The helper is a script that records every command line it receives. Every data-returning call must
//! be refused before it reaches the helper, so the command log must not exist after the refusals. Positive control:
//! a host WITH the grant makes the same helper receive commands. (`host.describe` and `targets.list` are metadata and
//! are always available by design, so they are not probes here.)
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use serde_json::json;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use support::*;

/// Fake capture helper: records every command in CMDS and answers `list` with one window. SPAWNED is written at
/// start-up, so a test can tell "started" from "asked".
const HELPER_PY: &str = r#"#!/usr/bin/env python3
import sys, json
with open("__SPAWNED__", "a") as f:
    f.write("spawned\n")
for line in sys.stdin:
    with open("__CMDS__", "a") as f:
        f.write(line)
    try:
        c = json.loads(line)
    except Exception:
        continue
    if c.get("cmd") == "list":
        out = {"t": "list", "windows": [{"id": "1", "app": "App", "title": "T", "w": 10, "h": 10}]}
        sys.stdout.write(json.dumps(out) + "\n")
        sys.stdout.flush()
"#;

/// Writes the fake helper into `dir`; returns (script, spawn marker, command log).
fn helper_script(dir: &Path) -> (PathBuf, PathBuf, PathBuf) {
    std::fs::create_dir_all(dir).unwrap();
    let spawned = dir.join("helper-spawned");
    let cmds = dir.join("helper-cmds.log");
    let script = dir.join("fake-helper.py");
    let body = HELPER_PY
        .replace("__SPAWNED__", spawned.to_str().unwrap())
        .replace("__CMDS__", cmds.to_str().unwrap());
    std::fs::write(&script, body).unwrap();
    std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
    (script, spawned, cmds)
}

#[test]
fn no_grant_means_no_data_call_reaches_the_helper_and_a_grant_does() {
    // Host without any grant.
    let dir = scratch("noprompt");
    let (script, _spawned, cmds) = helper_script(&dir);
    let script_s = script.to_str().unwrap().to_string();
    let h = start_host_in(&dir, &["--helper", script_s.as_str(), "--approve", "all"]);
    let mut c = client(&h, "s04-noprompt");
    c.open_session_with(&[
        "screen.read",
        "ui.read",
        "ui.act",
        "input.control",
        "window.list",
        "audio.system",
    ])
    .unwrap();

    // Every data-returning call is refused before the helper is consulted. Expected code: `notAuthorized` when this
    // build compiles the group (the grant is missing), `unsupported` when it does not.
    let probes: Vec<(&str, serde_json::Value, bool)> = vec![
        ("capture.subscribe", json!({ "target": "x" }), true),
        ("capture.latest", json!({ "subscription": "x" }), true),
        ("capture.next", json!({ "subscription": "x" }), true),
        ("capture.dataChannel", json!({ "subscription": "x" }), true),
        (
            "action.commit",
            json!({ "opId": "p", "target": "x", "color": "blue", "generation": 1 }),
            true,
        ),
        (
            "ui.snapshot",
            json!({ "target": "x" }),
            cfg!(feature = "ui-tree"),
        ),
        (
            "ui.element",
            json!({ "elementToken": "x:0" }),
            cfg!(feature = "ui-tree"),
        ),
        ("window.list", json!({}), cfg!(feature = "window")),
        (
            "input.act",
            json!({ "op": "click", "target": "x", "x": 1, "y": 1 }),
            cfg!(feature = "input-control"),
        ),
        ("audio.subscribe", json!({}), cfg!(feature = "audio")),
    ];
    for (method, params, compiled) in probes {
        let want = if compiled {
            ErrorCode::NotAuthorized
        } else {
            ErrorCode::Unsupported
        };
        let e = refused(c.call(method, params));
        assert_eq!(e.code, want, "{method} without grant: {e:?}");
    }
    assert!(
        !cmds.exists(),
        "no refused call may reach the helper, but it received: {}",
        std::fs::read_to_string(&cmds).unwrap_or_default()
    );
    drop(c);
    drop(h);

    // Positive control: a host with the grant asks the same helper for its window list.
    let dir2 = scratch("prompt-allowed");
    let (script2, _spawned2, cmds2) = helper_script(&dir2);
    let script2_s = script2.to_str().unwrap().to_string();
    let h2 = start_host_in(
        &dir2,
        &[
            "--helper",
            script2_s.as_str(),
            "--approve",
            "all",
            "--grant",
            "screen.read",
        ],
    );
    let mut c2 = client(&h2, "s04-allowed");
    c2.open_session_with(&["metadata.list", "target.select", "screen.read"])
        .unwrap();
    let targets = c2.call("targets.list", json!({})).unwrap();
    assert_eq!(targets["targets"].as_array().unwrap().len(), 1, "{targets}");
    let log = std::fs::read_to_string(&cmds2).expect("the granted host must reach the helper");
    assert!(
        log.contains("\"cmd\": \"list\"") || log.contains("\"cmd\":\"list\""),
        "{log}"
    );
}
