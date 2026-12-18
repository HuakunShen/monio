//! S04 layered refusal. For every capability group of the registry, four layers must agree, and each layer may only
//! narrow what the one before it allows: `host.describe` (state), `session.open` (granted or denied with a reason),
//! the RPC method (a typed refusal), and the MCP tool list. The table is one row per registry group, in registry
//! order: a group added to `capabilities.toml` without a row fails `every_registry_group_has_a_row`.
//! SIMULATED providers only (`--synthetic`). Positive control: each compiled group is granted and served when allowed.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use monio_native_core::registry::GROUPS;
use serde_json::{Value, json};
use support::*;

/// (group id, the RPC method that the group serves, if any). Same order as the registry.
const ROWS: &[(&str, Option<&str>)] = &[
    ("core", None),
    ("screen", Some("capture.subscribe")),
    ("audio-system", Some("audio.subscribe")),
    ("audio-mic", None),
    ("audio-playback", None),
    ("camera", None),
    ("input-observe", None),
    ("input-control", Some("input.act")),
    ("ui-tree", Some("ui.snapshot")),
    ("ui-act", Some("action.commit")),
    ("window", Some("window.list")),
    ("trajectory", None),
    ("record", None),
    ("input-hook", None),
    ("input-inject", None),
    ("display", Some("display.list")),
    // G11: no capability, so no grant layer to probe; `batch.rs` & `script.rs` cover it (every step re-enters the single-call path).
    ("batch", None),
    ("menu", Some("menu.list")),
    ("encode", Some("encode.capabilities")),
    ("scroll-capture", Some("scroll.capture")),
    ("obs", Some("obs.status")),
    ("cursor", Some("cursor.state")),
    ("annotation", Some("annotation.clear")),
    ("mcp", None),
];

/// Whether this build compiles the group in, i.e. whether `host.describe` must not report `notCompiledIn`.
/// A group with no rule panics, so a new registry group cannot pass through unchecked.
fn compiled(id: &str) -> bool {
    match id {
        "core" | "screen" | "ui-act" | "batch" => true,
        "audio-system" => cfg!(feature = "audio"),
        "window" => cfg!(feature = "window"),
        "ui-tree" => cfg!(feature = "ui-tree"),
        "input-control" => cfg!(feature = "input-control"),
        "input-hook" => cfg!(feature = "input-hook"),
        "input-inject" => cfg!(feature = "input-inject"),
        "display" => cfg!(feature = "display"),
        "menu" => cfg!(feature = "menu"),
        "encode" => cfg!(feature = "encode"),
        "scroll-capture" => cfg!(feature = "scroll-capture"),
        "obs" => cfg!(feature = "obs"),
        "cursor" => cfg!(feature = "cursor"),
        "annotation" => cfg!(feature = "annotation"),
        // Registry groups this build does not implement at all (no cargo feature yet).
        "audio-mic" | "audio-playback" | "camera" | "input-observe" | "trajectory" | "record"
        | "mcp" => false,
        other => panic!("group {other} has no compiled rule: add a row and a rule for it"),
    }
}

/// With feature `record` the group's availability depends on host-owner setup (provider, recordings dir,
/// indicator) that these `--synthetic` hosts do not have; `record_*.rs` covers its layers instead. The same holds for
/// `trajectory` (a private trajectory directory); `trajectory_*.rs` covers it.
fn skipped(id: &str) -> bool {
    (id == "record" && cfg!(feature = "record"))
        || (id == "trajectory" && cfg!(feature = "trajectory"))
        // G14: needs a host-owner policy file and an indicator; `inputhook_*.rs` covers its layers.
        || (id == "input-hook" && cfg!(feature = "input-hook"))
        || (id == "input-inject" && cfg!(feature = "input-inject"))
}

fn row_method(id: &str) -> Option<&'static str> {
    ROWS.iter().find(|r| r.0 == id).and_then(|r| r.1)
}

/// Host where the operator granted every capability in the registry (including the ones this build lacks).
fn host_all_granted() -> Host {
    let grant = csv(&all_caps());
    start_host(
        "all",
        &["--synthetic", "--approve", "all", "--grant", grant.as_str()],
    )
}

/// Arguments of a probe call for one RPC method. `target` is an approved target (positive) or a bogus one (refusal).
fn probe_params(method: &str, target: &str) -> Value {
    match method {
        "capture.subscribe" | "ui.snapshot" | "menu.list" | "scroll.capture" => {
            json!({ "target": target })
        }
        "window.list"
        | "audio.subscribe"
        | "display.list"
        | "encode.capabilities"
        | "obs.status"
        | "cursor.state"
        | "annotation.clear" => json!({}),
        "input.act" => json!({"op": "click", "target": target, "x": 1, "y": 1}),
        "action.commit" => {
            json!({"opId": "s04-probe", "target": target, "color": "blue", "generation": 1})
        }
        other => panic!("no probe for {other}"),
    }
}

/// The key a successful call of `method` must return (the data this layer protects).
fn success_key(method: &str) -> &'static str {
    match method {
        "capture.subscribe" | "audio.subscribe" => "subscription",
        "window.list" => "windows",
        "display.list" => "displays",
        "ui.snapshot" => "elements",
        "input.act" => "delivery",
        "action.commit" => "counter",
        "menu.list" => "items",
        "encode.capabilities" => "videoCodecs",
        "scroll.capture" => "dataB64",
        "obs.status" => "publications",
        "cursor.state" => "visible",
        "annotation.clear" => "cleared",
        other => panic!("no success key for {other}"),
    }
}

#[test]
fn every_registry_group_has_a_row() {
    let reg: Vec<&str> = GROUPS.iter().map(|g| g.id).collect();
    let rows: Vec<&str> = ROWS.iter().map(|r| r.0).collect();
    assert_eq!(
        rows, reg,
        "every registry group needs exactly one row in ROWS, in registry order"
    );
    for g in GROUPS {
        let _ = compiled(g.id); // panics for a group with no rule
    }
}

#[test]
fn describe_reports_each_group_its_methods_and_its_capabilities_truthfully() {
    let h = host_all_granted();
    let d = client(&h, "s04-describe").describe().unwrap();
    let methods = strings(&d["methods"]);
    for g in GROUPS.iter().filter(|g| !skipped(g.id)) {
        let on = compiled(g.id);
        let want = if on { "available" } else { "notCompiledIn" };
        assert_eq!(group_state(&d, g.id), want, "describe state of {}", g.id);
        for m in g.rpc_methods {
            assert_eq!(
                methods.iter().any(|x| x.as_str() == *m),
                on,
                "method {m} (group {}) in describe",
                g.id
            );
        }
        for cap in g.capabilities {
            let entry = d["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .find(|c| c["id"] == *cap)
                .unwrap_or_else(|| panic!("capability {cap} missing from describe"));
            assert_eq!(entry["compiled"], json!(on), "compiled flag of {cap}");
            assert_eq!(entry["available"], json!(on), "available flag of {cap}");
        }
    }
    assert!(
        d["mcpTools"].as_array().unwrap().is_empty(),
        "the host itself serves no MCP tools"
    );
}

#[test]
fn session_open_grants_only_compiled_and_granted_capabilities() {
    let all = host_all_granted();
    let none = start_host("none", &["--synthetic", "--approve", "all"]);
    for g in GROUPS.iter().filter(|g| !skipped(g.id)) {
        for cap in g.capabilities {
            let on = compiled(g.id);
            // Operator granted everything: compiled groups are granted, the others are denied with a reason.
            let r = client(&all, "s04-open")
                .call("session.open", json!({"request": [cap]}))
                .unwrap();
            if on {
                assert_eq!(
                    r["granted"],
                    json!([cap]),
                    "{cap} granted when compiled: {r}"
                );
            } else {
                assert_eq!(r["granted"], json!([]), "{cap} must not be granted: {r}");
                assert_eq!(r["deniedReasons"][*cap], "notCompiledIn", "{cap}: {r}");
            }
            // Operator granted nothing: only the always-available capabilities are granted.
            let r = client(&none, "s04-open-none")
                .call("session.open", json!({"request": [cap]}))
                .unwrap();
            if matches!(*cap, "metadata.list" | "target.select") {
                assert_eq!(r["granted"], json!([cap]), "{cap} is always available: {r}");
            } else {
                assert_eq!(r["granted"], json!([]), "{cap} without --grant: {r}");
                let want = if on { "notGranted" } else { "notCompiledIn" };
                assert_eq!(r["deniedReasons"][*cap], want, "{cap} reason: {r}");
            }
        }
    }
}

#[test]
fn rpc_is_refused_without_grant_or_compiled_in_and_served_when_allowed() {
    let all = host_all_granted();
    let none = start_host("rpc-none", &["--synthetic", "--approve", "all"]);
    for g in GROUPS {
        let Some(method) = row_method(g.id) else {
            continue;
        };
        if compiled(g.id) {
            // Refused: the session has the group's capabilities requested but not granted (checked before the target).
            let mut c = client(&none, "s04-rpc-none");
            c.open_session_with(g.capabilities).unwrap();
            let e = refused(c.call(method, probe_params(method, "x")));
            assert_eq!(
                e.code,
                ErrorCode::NotAuthorized,
                "{method} without grant: {e:?}"
            );
            assert!(
                e.message.contains("not granted"),
                "{method} refusal must name the missing grant: {e:?}"
            );
            // Positive control: the granted session is served, through an approved target.
            let mut c = client(&all, "s04-rpc-all");
            c.open_session_with(&all_caps()).unwrap();
            let t0 = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
                .as_str()
                .expect("a synthetic target")
                .to_string();
            c.call("targets.pick", json!({ "target": t0 })).unwrap();
            let r = c
                .call(method, probe_params(method, &t0))
                .unwrap_or_else(|e| panic!("{method} must be served when granted: {e:?}"));
            assert!(
                r.get(success_key(method)).is_some(),
                "{method} positive control has no {}: {r}",
                success_key(method)
            );
        } else {
            // Not compiled in: a typed `unsupported` with reason notCompiledIn, granted or not.
            for h in [&all, &none] {
                let mut c = client(h, "s04-rpc-off");
                c.open_session_with(&all_caps()).unwrap();
                let e = refused(c.call(method, probe_params(method, "x")));
                assert_eq!(
                    e.code,
                    ErrorCode::Unsupported,
                    "{method} not compiled: {e:?}"
                );
                assert_eq!(
                    e.reason.as_deref(),
                    Some("notCompiledIn"),
                    "{method}: {e:?}"
                );
            }
        }
    }
}

#[test]
fn mcp_tool_list_is_the_compiled_default_set_plus_what_is_named() {
    if !DEFAULT_FEATURES_ON {
        eprintln!("skipped: this host is not built with every default feature; the monio CLI is");
        return;
    }
    let cli = monio_cli();
    let h = host_all_granted();
    // Tools that are compiled but off until named: the acting ones, display screenshots/zoom, G11 batch/script, menu, scroll-capture, and cursor.
    let mut acting: Vec<&str> = GROUPS
        .iter()
        .filter(|g| {
            matches!(
                g.id,
                "input-control" | "display" | "batch" | "menu" | "scroll-capture" | "cursor"
            )
        })
        .flat_map(|g| g.mcp_tools.iter().copied())
        .collect();
    acting.push("monio_manage_window");
    // Default launch: every compiled tool except the acting (input-control) tools, which need a name in --tools.
    let mut want_default: Vec<String> = GROUPS
        .iter()
        .filter(|g| compiled(g.id))
        .flat_map(|g| g.mcp_tools.iter())
        .filter(|t| !acting.contains(t))
        .map(|t| t.to_string())
        .collect();
    want_default.sort();
    let mut got = mcp_names(&cli, &h.rt, &[]).await_now();
    got.sort();
    assert_eq!(got, want_default, "default MCP tool list");

    // Naming every compiled tool serves exactly those, acting ones included.
    let named: Vec<&str> = GROUPS
        .iter()
        .filter(|g| compiled(g.id))
        .flat_map(|g| g.mcp_tools.iter().copied())
        .collect();
    let arg = csv(&named);
    let mut got = mcp_names(&cli, &h.rt, &["--tools", arg.as_str()]).await_now();
    got.sort();
    let mut want: Vec<String> = named.iter().map(|t| t.to_string()).collect();
    want.sort();
    assert_eq!(got, want, "--tools with every compiled tool");

    // A tool of a group this build lacks is an unknown name: the launch fails, it is never silently served.
    for g in GROUPS.iter().filter(|g| !compiled(g.id) && !skipped(g.id)) {
        for tool in g.mcp_tools {
            let out = std::process::Command::new(&cli)
                .args([
                    "--runtime-dir",
                    h.rt.to_str().unwrap(),
                    "mcp",
                    "--tools",
                    tool,
                ])
                .output()
                .unwrap();
            assert!(!out.status.success(), "{tool} of {} must not start", g.id);
            assert!(String::from_utf8_lossy(&out.stderr).contains("unknown tool"));
        }
    }
}

/// Runs a future to completion on a throwaway current-thread runtime (the layer tests are synchronous).
trait AwaitNow<T> {
    fn await_now(self) -> T;
}
impl<F: std::future::Future> AwaitNow<F::Output> for F {
    fn await_now(self) -> F::Output {
        tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap()
            .block_on(self)
    }
}
