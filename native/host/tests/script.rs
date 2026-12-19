#![cfg(unix)]
#![cfg(all(feature = "window", feature = "ui-tree", feature = "input-control"))]
//! G11 `batch.script` end-to-end host, MCP, and CLI integration tests (SIMULATED providers via `--synthetic`).

#[path = "s04_support/mod.rs"]
mod support;

use monio_native_core::error::ErrorCode;
use serde_json::{Value, json};
use std::process::Command;
use support::*;

#[test]
fn script_runs_vars_if_repeat_and_matches_single_call_error_parity() {
    let h = start_host(
        "script-rpc",
        &[
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "screen.read,window.list,ui.read",
        ],
    );
    let mut c = client(&h, "script-ok");
    c.open_session_with(&["metadata.list", "target.select", "window.list"])
        .unwrap();

    let res = c
        .call(
            "batch.script",
            json!({
                "steps": [
                    {"op": "call", "method": "targets.list", "saveAs": "listed"},
                    {
                        "op": "if",
                        "var": "listed.targets.0.target",
                        "exists": true,
                        "then": [
                            {"op": "call", "method": "targets.pick", "params": {"target": "$listed.targets.0.target"}, "saveAs": "picked"}
                        ],
                        "else": [
                            {"op": "call", "method": "host.health"}
                        ]
                    },
                    {
                        "op": "repeat",
                        "times": 2,
                        "steps": [
                            {"op": "call", "method": "window.list"}
                        ]
                    }
                ]
            }),
        )
        .unwrap();

    assert_eq!(res["executedCalls"], 4);
    assert!(res["stoppedAt"].is_null());
    assert_eq!(res["steps"].as_array().unwrap().len(), 4);
    assert!(
        res["steps"]
            .as_array()
            .unwrap()
            .iter()
            .all(|s| s["ok"] == true)
    );
    assert!(
        res["vars"]["picked"]["target"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );
    assert!(
        res["vars"]["picked"]["title"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    );

    // Single-call parity: calling ui.snapshot without ui.read grant inside batch.script fails identically.
    let single_err = refused(c.call("ui.snapshot", json!({"target": "x"})));
    let script_err = c
        .call(
            "batch.script",
            json!({
                "steps": [
                    {"op": "call", "method": "window.list"},
                    {"op": "call", "method": "ui.snapshot", "params": {"target": "x"}},
                    {"op": "call", "method": "targets.list"}
                ]
            }),
        )
        .unwrap();
    assert_eq!(script_err["stoppedAt"], 1);
    assert_eq!(script_err["steps"].as_array().unwrap().len(), 2);
    assert_eq!(script_err["steps"][1]["ok"], false);
    assert_eq!(
        script_err["steps"][1]["error"]["code"],
        serde_json::to_value(single_err.code).unwrap()
    );
    assert_eq!(script_err["steps"][1]["error"]["stage"], single_err.stage);

    // Nested batch/script and connection-level methods are refused per step; oversized static plans refused at RPC level.
    let nested = c
        .call(
            "batch.script",
            json!({
                "stopOnError": false,
                "steps": [
                    {"op": "call", "method": "batch.run", "params": {"steps": []}},
                    {"op": "call", "method": "batch.script", "params": {"steps": []}},
                    {"op": "call", "method": "session.stop"},
                    {"op": "call", "method": "targets.list"}
                ]
            }),
        )
        .unwrap();
    assert_eq!(nested["steps"][0]["error"]["reason"], "nestedBatch");
    assert_eq!(nested["steps"][1]["error"]["reason"], "nestedBatch");
    assert_eq!(nested["steps"][2]["error"]["reason"], "notBatchable");
    assert_eq!(nested["steps"][3]["ok"], true);

    let too_many = refused(c.call(
        "batch.script",
        json!({
            "maxSteps": 2,
            "steps": [
                {"op": "call", "method": "host.health"},
                {"op": "call", "method": "host.health"},
                {"op": "call", "method": "host.health"}
            ]
        }),
    ));
    assert_eq!(
        (too_many.code, too_many.reason.as_deref()),
        (ErrorCode::ResourceLimit, Some("tooManySteps"))
    );
}

#[test]
fn cli_monio_script_subcommand_runs_and_reports_step_failures() {
    let h = start_host(
        "script-cli",
        &["--synthetic", "--approve", "all", "--grant", "window.list"],
    );
    let cli = monio_cli();
    let ok_file = h.dir.join("ok-script.json");
    std::fs::write(
        &ok_file,
        serde_json::to_string(&json!({
            "request": ["metadata.list", "target.select", "window.list"],
            "steps": [
                {"op": "call", "method": "targets.list", "saveAs": "listed"},
                {"op": "if", "var": "listed.targets.0.target", "exists": true, "then": [
                    {"op": "call", "method": "window.list"}
                ]}
            ]
        }))
        .unwrap(),
    )
    .unwrap();

    let out = Command::new(&cli)
        .args([
            "--runtime-dir",
            h.rt.to_str().unwrap(),
            "script",
            ok_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "monio script failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let parsed: Value = serde_json::from_slice(&out.stdout).unwrap();
    assert_eq!(parsed["executedCalls"], 2);
    assert!(parsed["stoppedAt"].is_null());

    let fail_file = h.dir.join("fail-script.json");
    std::fs::write(
        &fail_file,
        serde_json::to_string(&json!({
            "request": ["metadata.list", "target.select"],
            "steps": [
                {"op": "call", "method": "window.list"}
            ]
        }))
        .unwrap(),
    )
    .unwrap();
    let fail_out = Command::new(&cli)
        .args([
            "--runtime-dir",
            h.rt.to_str().unwrap(),
            "script",
            fail_file.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert_eq!(fail_out.status.code(), Some(1));
}

#[tokio::test(flavor = "current_thread")]
async fn mcp_monio_run_script_is_off_by_default_and_honors_selected_grants() {
    let cli = monio_cli();
    let h = start_host(
        "script-mcp",
        &[
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "window.list,ui.read,input.control",
        ],
    );

    let default_tools = mcp_names(&cli, &h.rt, &[]).await;
    assert!(!default_tools.contains(&"monio_run_script".to_string()));

    let res = mcp_call(
        &cli,
        &h.rt,
        &["--tools", "monio_run_script,monio_list_windows"],
        "monio_run_script",
        json!({
            "stopOnError": false,
            "steps": [
                {"op": "call", "method": "window.list", "saveAs": "wins"},
                {"op": "if", "var": "wins.windows.0", "exists": true, "then": [
                    {"op": "call", "method": "ui.snapshot", "params": {"target": "x"}}
                ]},
                {"op": "call", "method": "batch.script", "params": {"steps": []}}
            ]
        }),
    )
    .await;
    let body = first_text_json(&res);
    assert_eq!(body["steps"][0]["ok"], true);
    assert_eq!(body["steps"][1]["error"]["code"], "notAuthorized");
    assert_eq!(body["steps"][2]["error"]["reason"], "nestedBatch");
}
