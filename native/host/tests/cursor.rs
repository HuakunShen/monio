#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(feature = "cursor")]
mod with_cursor {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn cursor_exclusive_ownership_and_session_close_auto_hide() {
        let h = start_host(
            "cur-rpc",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "cursor.control",
            ],
        );

        let mut c1 = client(&h, "cur-s1");
        c1.open_session_with(&["metadata.list", "target.select", "cursor.control"])
            .unwrap();

        let shown = c1
            .call(
                "cursor.show",
                json!({"x": 120.0, "y": 240.0, "style": "spring", "appearance": {"color": "FF7246"}}),
            )
            .unwrap();
        assert_eq!(shown["visible"], true);
        assert_eq!(shown["x"], 120.0);

        let moved = c1
            .call(
                "cursor.move",
                json!({"x": 300.0, "y": 400.0, "durationMs": 50}),
            )
            .unwrap();
        assert_eq!(moved["x"], 300.0);

        let clicked = c1.call("cursor.click", json!({})).unwrap();
        assert_eq!(clicked["clickCount"], 1);

        // Second session cannot hijack active cursor while s1 holds it.
        let mut c2 = client(&h, "cur-s2");
        c2.open_session_with(&["metadata.list", "target.select", "cursor.control"])
            .unwrap();
        let busy = refused(c2.call("cursor.move", json!({"x": 10.0, "y": 10.0})));
        assert_eq!(
            (busy.code, busy.reason.as_deref()),
            (ErrorCode::Busy, Some("alreadyActive"))
        );

        // Disconnecting / closing s1 auto-hides the cursor so s2 can take ownership.
        c1.call("session.close", json!({})).unwrap();
        drop(c1);

        let st = c2.call("cursor.state", json!({})).unwrap();
        assert_eq!(st["visible"], false);

        let taken = c2
            .call("cursor.show", json!({"x": 10.0, "y": 20.0}))
            .unwrap();
        assert_eq!(taken["visible"], true);

        let hidden = c2.call("cursor.hide", json!({})).unwrap();
        assert_eq!(hidden["visible"], false);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mcp_cursor_tools_are_off_by_default_and_work_within_session() {
        let cli = monio_cli();
        let h = start_host(
            "cur-mcp",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "cursor.control",
            ],
        );

        let default_tools = mcp_names(&cli, &h.rt, &[]).await;
        for name in [
            "monio_cursor_move",
            "monio_cursor_click",
            "monio_cursor_hide",
        ] {
            assert!(!default_tools.contains(&name.to_string()));
        }

        let res = mcp_calls(
            &cli,
            &h.rt,
            &[
                "--tools",
                "monio_cursor_move,monio_cursor_click,monio_cursor_hide",
            ],
            &[
                (
                    "monio_cursor_move",
                    json!({"x": 100.0, "y": 150.0, "style": "arc"}),
                ),
                ("monio_cursor_click", json!({})),
                ("monio_cursor_hide", json!({})),
            ],
        )
        .await;
        assert_eq!(first_text_json(&res[0])["visible"], true);
        assert_eq!(first_text_json(&res[1])["clickCount"], 1);
        assert_eq!(first_text_json(&res[2])["visible"], false);
    }
}

#[cfg(not(feature = "cursor"))]
mod without_cursor {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn cursor_is_not_compiled_in() {
        let h = start_host(
            "cur-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "cursor.control",
            ],
        );
        let mut c = client(&h, "cur-off-c");
        let opened = c
            .call("session.open", json!({"request": ["cursor.control"]}))
            .unwrap();
        assert_eq!(opened["granted"], json!([]));
        assert_eq!(opened["deniedReasons"]["cursor.control"], "notCompiledIn");

        for m in [
            "cursor.show",
            "cursor.move",
            "cursor.click",
            "cursor.hide",
            "cursor.state",
        ] {
            let e = refused(c.call(m, json!({"x": 1.0, "y": 2.0})));
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::Unsupported, Some("notCompiledIn"))
            );
        }
    }
}
