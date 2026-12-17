//! G14: the MCP surface never carries a global hook or injection tool. `tools/list` with every compiled tool named
//! contains no hook/inject tool, and naming one at launch is an error (the server does not start). Runs in every
//! build (also the featured one). SIMULATED host child.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "s04_support/mod.rs"]
mod support;

use support::*;

#[tokio::test(flavor = "current_thread")]
async fn mcp_never_lists_or_accepts_hook_or_inject_tools() {
    let cli = monio_cli();
    let h = start_host(
        "ih-mcp",
        &["--synthetic", "--approve", "all", "--grant", "screen.read"],
    );
    // Every compiled tool, selected at once.
    let all = monio_native_client::mcp::tools()
        .map(|t| t.0)
        .collect::<Vec<_>>()
        .join(",");
    let names = mcp_names(&cli, &h.rt, &["--tools", all.as_str()]).await;
    assert!(!names.is_empty(), "positive control: tools are listed");
    for n in &names {
        let l = n.to_ascii_lowercase();
        assert!(
            !l.contains("hook") && !l.contains("inject") && !l.contains("grab"),
            "{n}"
        );
    }
    let default = mcp_names(&cli, &h.rt, &[]).await;
    assert!(
        default
            .iter()
            .all(|n| !n.contains("hook") && !n.contains("inject")),
        "{default:?}"
    );
    for bad in [
        "monio_input_hook_start",
        "monio_inputinject_send",
        "monio_hook_poll",
    ] {
        let out = std::process::Command::new(&cli)
            .args([
                "--runtime-dir",
                h.rt.to_str().unwrap(),
                "mcp",
                "--tools",
                bad,
            ])
            .output()
            .unwrap();
        assert!(!out.status.success(), "{bad} must be a launch error");
        let err = String::from_utf8_lossy(&out.stderr);
        assert!(err.contains("never exposed over MCP"), "{bad}: {err}");
    }
}
