#![cfg(feature = "display")]
#![allow(clippy::result_large_err)]
//! MCP display tools (group `display`) over a real `monio-host --synthetic` child (SIMULATED provider) and the
//! `monio` CLI on stdio. Needs `monio` built with `--features display` next to `monio-host` (see native/README.md).
//! The tools are off unless named in `--tools`.
mod display_support;
use display_support::*;
use rmcp::{RoleClient, ServiceExt, model::CallToolRequestParams, service::RunningService};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::process::Stdio;
use std::time::Duration;

const T: Duration = Duration::from_secs(30);

struct Mcp {
    svc: RunningService<RoleClient, ()>,
    _proc: Box<dyn std::any::Any>,
}

async fn stdio_mcp(h: &Host, tools: Option<&str>) -> Mcp {
    let cli_name = if cfg!(windows) { "monio.exe" } else { "monio" };
    let cli = PathBuf::from(env!("CARGO_BIN_EXE_monio-host")).with_file_name(cli_name);
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    let mut cmd = tokio::process::Command::new(cli);
    cmd.args(["--runtime-dir", h.rt.to_str().unwrap(), "mcp"]);
    if let Some(t) = tools {
        cmd.args(["--tools", t]);
    }
    let mut child = cmd
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let (i, o) = (child.stdin.take().unwrap(), child.stdout.take().unwrap());
    let svc = tokio::time::timeout(T, ().serve((o, i)))
        .await
        .unwrap()
        .unwrap();
    Mcp {
        svc,
        _proc: Box::new(child),
    }
}

async fn names(c: &Mcp) -> Vec<String> {
    let mut v: Vec<String> = c
        .svc
        .list_tools(Default::default())
        .await
        .unwrap()
        .tools
        .iter()
        .map(|t| t.name.to_string())
        .collect();
    v.sort();
    v
}

/// (is_error, content blocks as JSON)
async fn call(c: &Mcp, name: &'static str, args: Value) -> (bool, Vec<Value>) {
    let r = c
        .svc
        .call_tool(
            CallToolRequestParams::new(name)
                .with_arguments(args.as_object().cloned().unwrap_or_default()),
        )
        .await;
    match r {
        Err(e) => (true, vec![json!({"text": e.to_string()})]),
        Ok(r) => (
            r.is_error == Some(true),
            r.content
                .iter()
                .map(|b| serde_json::to_value(b).unwrap())
                .collect(),
        ),
    }
}

fn text(b: &Value) -> Value {
    serde_json::from_str(b["text"].as_str().unwrap()).unwrap()
}

#[tokio::test(flavor = "current_thread")]
async fn display_tools_are_off_by_default_and_listed_when_named() {
    let h = host();
    let c = stdio_mcp(&h, None).await;
    let n = names(&c).await;
    assert!(
        !n.iter().any(|t| t.contains("display") || t == "monio_zoom"),
        "off by default: {n:?}"
    );
    let (err, _) = call(&c, "monio_list_displays", json!({})).await;
    assert!(err, "an unnamed tool must be refused");
    let _ = c.svc.cancel().await;
    let c = stdio_mcp(
        &h,
        Some("monio_list_displays,monio_screenshot_display,monio_zoom"),
    )
    .await;
    assert_eq!(
        names(&c).await,
        vec![
            "monio_list_displays",
            "monio_screenshot_display",
            "monio_zoom"
        ]
    );
    let _ = c.svc.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_tool_returns_an_image_with_the_requested_region() {
    let h = host();
    let c = stdio_mcp(&h, Some("monio_list_displays,monio_screenshot_display")).await;
    let (err, b) = call(&c, "monio_list_displays", json!({})).await;
    assert!(!err, "{b:?}");
    assert_eq!(text(&b[0])["displays"].as_array().unwrap().len(), 3);
    let (err, b) = call(
        &c,
        "monio_screenshot_display",
        json!({"displayId": "1", "region": {"x": 2000, "y": 1500, "w": 6, "h": 5}}),
    )
    .await;
    assert!(!err, "{b:?}");
    assert_eq!(b[0]["type"], "image", "{b:?}");
    assert_eq!(b[0]["mimeType"], "image/png");
    let png = monio_native_core::protocol::unb64(b[0]["data"].as_str().unwrap()).unwrap();
    let (w, hh, rgb) = monio_native_core::display::decode_stored_png(&png).unwrap();
    assert_eq!((w, hh), (6, 5));
    assert_eq!(
        px(&rgb, w, 0, 0),
        monio_native_core::display::synthetic_pixel(0x40, 2000, 1500)
    );
    let meta = text(&b[1]);
    assert!(
        meta.get("dataB64").is_none(),
        "the image is not repeated in the text block"
    );
    assert_eq!(
        meta["region"],
        json!({"x": 2000, "y": 1500, "w": 6, "h": 5})
    );
    let _ = c.svc.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn screenshot_refusals_are_typed_code_and_reason() {
    let h = host();
    let c = stdio_mcp(&h, Some("monio_screenshot_display")).await;
    let (err, b) = call(
        &c,
        "monio_screenshot_display",
        json!({"displayId": "3", "region": {"x": 150, "y": 0, "w": 50, "h": 5}}),
    )
    .await;
    assert!(err);
    let v = text(&b[0]);
    assert_eq!(
        (v["code"].as_str(), v["reason"].as_str()),
        (Some("badRequest"), Some("regionOutsideDisplay")),
        "{v}"
    );
    let (err, b) = call(&c, "monio_screenshot_display", json!({"displayId": "nope"})).await;
    assert!(err);
    assert_eq!(text(&b[0])["reason"], "unknownDisplay");
    let (err, _) = call(
        &c,
        "monio_screenshot_display",
        json!({"displayId": "3", "path": "/tmp/x.png"}),
    )
    .await;
    assert!(err, "no path argument exists: unknown fields are refused");
    let _ = c.svc.cancel().await;
}

#[tokio::test(flavor = "current_thread")]
async fn zoom_tool_captures_display_local_region_and_defaults_to_primary() {
    let h = host();
    let c = stdio_mcp(&h, Some("monio_zoom")).await;
    // With region object + explicit displayId:
    let (err, b) = call(
        &c,
        "monio_zoom",
        json!({"displayId": "2", "region": {"x": 100, "y": 200, "w": 8, "h": 6}}),
    )
    .await;
    assert!(!err, "{b:?}");
    assert_eq!(b[0]["type"], "image", "{b:?}");
    let png = monio_native_core::protocol::unb64(b[0]["data"].as_str().unwrap()).unwrap();
    let (w, hh, rgb) = monio_native_core::display::decode_stored_png(&png).unwrap();
    assert_eq!((w, hh), (8, 6));
    assert_eq!(
        px(&rgb, w, 0, 0),
        monio_native_core::display::synthetic_pixel(0x80, 100, 200)
    );

    // With flat x,y,w,h and omitted displayId (defaults to primary display "1"):
    let (err, b) = call(
        &c,
        "monio_zoom",
        json!({"x": 2000, "y": 1500, "w": 5, "h": 4}),
    )
    .await;
    assert!(!err, "{b:?}");
    let png = monio_native_core::protocol::unb64(b[0]["data"].as_str().unwrap()).unwrap();
    let (w, hh, rgb) = monio_native_core::display::decode_stored_png(&png).unwrap();
    assert_eq!((w, hh), (5, 4));
    assert_eq!(
        px(&rgb, w, 0, 0),
        monio_native_core::display::synthetic_pixel(0x40, 2000, 1500)
    );

    // Out-of-bounds region returns typed refusal.
    let (err, b) = call(
        &c,
        "monio_zoom",
        json!({"displayId": "3", "region": {"x": 150, "y": 0, "w": 50, "h": 5}}),
    )
    .await;
    assert!(err);
    assert_eq!(text(&b[0])["reason"], "regionOutsideDisplay");
    let _ = c.svc.cancel().await;
}
