//! Background input in one approved window (group `input-control`, design 19 step X5-S3).
//!
//! Start a host (SIMULATED here; for the REAL macOS path use `--helper <capture> --ui-tree-helper <path>
//! --input-helper <path>` instead of `--synthetic`):
//!   monio-host --runtime-dir /Volumes/Portable2TB/tmp/monio-rt --synthetic --approve FixtureOne \
//!     --grant ui.read,input.control
//! then:
//!   cargo run -p monio-native-client --example input_act -- /Volumes/Portable2TB/tmp/monio-rt
//! It approves the first target, takes a ui snapshot, presses the first button by element token, types into the
//! first text field, clicks a window-relative pixel, and prints each `delivery {mode, effect}` or the typed refusal.
use monio_native_client::Client;
use serde_json::{Value, json};
use std::path::PathBuf;

fn main() -> Result<(), Box<dyn std::error::Error>> {
    let dir = PathBuf::from(
        std::env::args()
            .nth(1)
            .ok_or("usage: input_act RUNTIME_DIR")?,
    );
    let mut c = Client::connect(&dir, "input-act-example")?;
    let r = c.call(
        "session.open",
        json!({"request": ["metadata.list", "target.select", "ui.read", "input.control"]}),
    )?;
    println!(
        "granted {} deniedReasons {}",
        r["granted"], r["deniedReasons"]
    );
    let target = c.targets()?.into_iter().next().ok_or("no targets")?.target;
    c.pick(&target)?;
    let snap = c.call("ui.snapshot", json!({"target": target.0}))?;
    let els = snap["elements"].as_array().cloned().unwrap_or_default();
    let first = |role: &str| -> Option<Value> {
        els.iter()
            .find(|e| e["role"] == role && e["secure"] != true)
            .map(|e| e["elementToken"].clone())
    };
    let mut act = |what: &str, p: Value| match c.call("input.act", p) {
        Ok(v) => println!("{what}: delivery {}", v["delivery"]),
        Err(e) => println!("{what}: refused {e}"),
    };
    if let Some(t) = first("AXButton") {
        act("press button", json!({"op": "click", "elementToken": t}));
    }
    if let Some(t) = first("AXTextField") {
        act(
            "type",
            json!({"op": "type", "elementToken": t, "text": "hello"}),
        );
    }
    act(
        "pixel click",
        json!({"op": "click", "target": target.0, "x": 10, "y": 10}),
    );
    act(
        "outside",
        json!({"op": "click", "target": target.0, "x": 9999, "y": 1}),
    );
    Ok(())
}
