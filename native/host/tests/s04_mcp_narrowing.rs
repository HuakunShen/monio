//! S04 MCP narrowing. `monio mcp --tools` only narrows: an unknown name fails at launch, a tool that was not selected
//! cannot be called even when the client names it, and a selected tool whose group the session was not granted
//! returns a tool error, never data. Positive controls: the same calls return data when the grant is present.
//! SIMULATED providers.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use serde_json::json;
use support::*;

#[tokio::test(flavor = "current_thread")]
async fn tool_selection_only_narrows_and_an_unknown_name_fails_at_launch() {
    let cli = monio_cli();
    let h = start_host(
        "mcp-narrow",
        &["--synthetic", "--approve", "all", "--grant", "screen.read"],
    );
    let out = std::process::Command::new(&cli)
        .args([
            "--runtime-dir",
            h.rt.to_str().unwrap(),
            "mcp",
            "--tools",
            "monio_read_fram",
        ])
        .output()
        .unwrap();
    assert!(!out.status.success(), "a typo must not start the server");
    let err = String::from_utf8_lossy(&out.stderr);
    assert!(
        err.contains("unknown tool") && err.contains("monio_read_fram"),
        "{err}"
    );

    // Only the selected tool is listed.
    let names = mcp_names(&cli, &h.rt, &["--tools", "monio_list_targets"]).await;
    assert_eq!(
        names,
        ["monio_list_targets"],
        "only the selected tool is listed"
    );

    // A tool that exists in this build but was not selected is refused when the client names it.
    let o = mcp_call(
        &cli,
        &h.rt,
        &["--tools", "monio_list_targets"],
        "monio_read_frame",
        json!({ "target": "x" }),
    )
    .await;
    assert!(
        matches!(o, Outcome::Refused(_)),
        "unselected tool must not run: {o:?}"
    );

    // Positive control: the selected tool runs.
    let o = mcp_call(
        &cli,
        &h.rt,
        &["--tools", "monio_list_targets"],
        "monio_list_targets",
        json!({}),
    )
    .await;
    assert_eq!(
        first_text_json(&o).as_array().unwrap().len(),
        3,
        "three synthetic windows"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn a_selected_tool_without_its_grant_is_a_tool_error_not_data() {
    let cli = monio_cli();
    let tools = ["--tools", "monio_list_targets,monio_read_frame"];
    // Operator granted nothing: the tool is selected, its session asks for screen.read, the host denies it.
    let none = start_host("mcp-none", &["--synthetic", "--approve", "all"]);
    let o = mcp_target_call(&cli, &none.rt, &tools, "monio_read_frame").await;
    assert!(
        matches!(o, Outcome::Refused(_)),
        "read without the grant must be a tool error: {o:?}"
    );

    // Positive control: the same selection, with screen.read granted, returns a frame.
    let granted = start_host(
        "mcp-granted",
        &["--synthetic", "--approve", "all", "--grant", "screen.read"],
    );
    let o = mcp_target_call(&cli, &granted.rt, &tools, "monio_read_frame").await;
    match &o {
        Outcome::Data(items) => assert!(
            items.iter().any(|i| i["type"] == "image"),
            "granted read returns an image: {o:?}"
        ),
        Outcome::Refused(e) => panic!("granted read must return data, got: {e}"),
    }

    // The window tool follows the same rule when the build has the window group.
    if cfg!(feature = "window") {
        let w = ["--tools", "monio_list_windows"];
        let o = mcp_call(&cli, &none.rt, &w, "monio_list_windows", json!({})).await;
        assert!(
            matches!(o, Outcome::Refused(_)),
            "window list without window.list: {o:?}"
        );
        let win = start_host(
            "mcp-win",
            &["--synthetic", "--approve", "all", "--grant", "window.list"],
        );
        let o = mcp_call(&cli, &win.rt, &w, "monio_list_windows", json!({})).await;
        assert!(
            matches!(o, Outcome::Data(_)),
            "positive control: window list with the grant: {o:?}"
        );
    }
}
