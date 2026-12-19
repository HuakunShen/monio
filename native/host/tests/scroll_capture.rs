#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(feature = "scroll-capture")]
mod with_scroll_capture {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use monio_native_core::protocol::unb64;
    use monio_native_core::scroll_capture::decode_rgba_png;
    use serde_json::json;

    const EXPECTED_SYNTHETIC_HEIGHT: u32 = 320;

    #[test]
    fn scroll_capture_stitches_png_and_enforces_ceilings_and_approvals() {
        let h = start_host(
            "sc-rpc",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.read,screen.scroll",
            ],
        );
        let mut c = client(&h, "sc-ok");
        c.open_session_with(&["metadata.list", "target.select", "screen.scroll"])
            .unwrap();
        let target = c.targets().unwrap()[0].target.0.clone();

        // Unapproved target is refused.
        let unapp = refused(c.call("scroll.capture", json!({"target": target})));
        assert_eq!(
            (unapp.code, unapp.reason.as_deref()),
            (ErrorCode::NotAuthorized, Some("targetNotApproved"))
        );

        c.call("targets.pick", json!({"target": target})).unwrap();

        let cap = c
            .call(
                "scroll.capture",
                json!({"target": target, "direction": "down", "stepPx": 120, "maxSteps": 10}),
            )
            .unwrap();
        assert_eq!(cap["simulated"], true);
        assert_eq!(cap["height"], EXPECTED_SYNTHETIC_HEIGHT);
        assert_eq!(cap["format"], "png");
        let raw = unb64(cap["dataB64"].as_str().unwrap()).unwrap();
        let (_, decoded_height, _) = decode_rgba_png(&raw).unwrap();
        assert_eq!(decoded_height, EXPECTED_SYNTHETIC_HEIGHT);

        let too_many_steps =
            refused(c.call("scroll.capture", json!({"target": target, "maxSteps": 100})));
        assert_eq!(
            (too_many_steps.code, too_many_steps.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("limitAboveCeiling"))
        );

        let tiny_budget =
            refused(c.call("scroll.capture", json!({"target": target, "maxBytes": 16})));
        assert_eq!(
            (tiny_budget.code, tiny_budget.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("badMaxBytes"))
        );

        // Missing grant is refused even when another capability is granted.
        let mut no_grant = client(&h, "sc-ng");
        no_grant
            .open_session_with(&["metadata.list", "target.select", "screen.read"])
            .unwrap();
        let t2 = no_grant.targets().unwrap()[0].target.0.clone();
        no_grant
            .call("targets.pick", json!({"target": t2}))
            .unwrap();
        let denied = refused(no_grant.call("scroll.capture", json!({"target": t2})));
        assert_eq!(denied.code, ErrorCode::NotAuthorized);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mcp_scroll_capture_is_off_by_default_and_returns_image_when_named() {
        let cli = monio_cli();
        let h = start_host(
            "sc-mcp",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.scroll",
            ],
        );

        let default_tools = mcp_names(&cli, &h.rt, &[]).await;
        assert!(!default_tools.contains(&"monio_scroll_capture".to_string()));

        let res = mcp_target_call(
            &cli,
            &h.rt,
            &["--tools", "monio_list_targets,monio_scroll_capture"],
            "monio_scroll_capture",
        )
        .await;
        match res {
            Outcome::Data(blocks) => {
                assert_eq!(blocks.len(), 2);
                assert_eq!(blocks[0]["type"], "image");
                assert_eq!(blocks[0]["mimeType"], "image/png");
                let meta: serde_json::Value =
                    serde_json::from_str(blocks[1]["text"].as_str().unwrap()).unwrap();
                assert_eq!(meta["height"], EXPECTED_SYNTHETIC_HEIGHT);
            }
            Outcome::Refused(e) => panic!("expected scroll image, refused: {e}"),
        }
    }
}

#[cfg(not(feature = "scroll-capture"))]
mod without_scroll_capture {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn scroll_capture_is_not_compiled_in() {
        let h = start_host(
            "sc-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.scroll",
            ],
        );
        let mut c = client(&h, "sc-off-c");
        let opened = c
            .call("session.open", json!({"request": ["screen.scroll"]}))
            .unwrap();
        assert_eq!(opened["granted"], json!([]));
        assert_eq!(opened["deniedReasons"]["screen.scroll"], "notCompiledIn");

        let e = refused(c.call("scroll.capture", json!({"target": "x"})));
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::Unsupported, Some("notCompiledIn"))
        );
    }
}
