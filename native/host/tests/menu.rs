#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(feature = "menu")]
mod with_menu {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn menu_list_and_invoke_enforces_approvals_grants_and_disabled_items() {
        let h = start_host(
            "menu-rpc",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.read,menu.read,menu.invoke",
            ],
        );

        let mut c = client(&h, "menu-ok");
        c.open_session_with(&[
            "metadata.list",
            "target.select",
            "screen.read",
            "menu.read",
            "menu.invoke",
        ])
        .unwrap();
        let target = c.targets().unwrap()[0].target.0.clone();

        // Target must be approved before menu.list / menu.invoke.
        let e = refused(c.call("menu.list", json!({"target": target})));
        assert_eq!(e.code, ErrorCode::NotAuthorized);
        assert_eq!(e.reason.as_deref(), Some("targetNotApproved"));

        c.call("targets.pick", json!({"target": target})).unwrap();

        let listed = c
            .call("menu.list", json!({"target": target, "maxDepth": 3}))
            .unwrap();
        assert_eq!(listed["simulated"], true);
        let items = listed["items"].as_array().unwrap();
        assert!(!items.is_empty());

        let invoked = c
            .call(
                "menu.invoke",
                json!({"target": target, "path": ["Edit", "Copy"]}),
            )
            .unwrap();
        assert_eq!(invoked["invoked"], true);
        assert_eq!(invoked["title"], "Copy");
        assert_eq!(invoked["simulated"], true);

        let disabled = refused(c.call(
            "menu.invoke",
            json!({"target": target, "path": ["File", "Export"]}),
        ));
        assert_eq!(disabled.code, ErrorCode::Conflict);
        assert_eq!(disabled.reason.as_deref(), Some("wrongState"));

        let missing = refused(c.call(
            "menu.invoke",
            json!({"target": target, "path": ["File", "NoSuchItem"]}),
        ));
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(missing.reason.as_deref(), Some("targetNotFound"));

        // Separate session without menu.invoke grant can list menus (if menu.read granted) but not invoke.
        let mut ro = client(&h, "menu-ro");
        ro.open_session_with(&["metadata.list", "target.select", "menu.read"])
            .unwrap();
        let ro_target = ro.targets().unwrap()[0].target.0.clone();
        ro.call("targets.pick", json!({"target": ro_target}))
            .unwrap();
        assert!(ro.call("menu.list", json!({"target": ro_target})).is_ok());
        let no_inv = refused(ro.call(
            "menu.invoke",
            json!({"target": ro_target, "path": ["Edit", "Copy"]}),
        ));
        assert_eq!(no_inv.code, ErrorCode::NotAuthorized);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn mcp_menu_tools_are_off_by_default_and_work_when_named() {
        let cli = monio_cli();
        let h = start_host(
            "menu-mcp",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "menu.read,menu.invoke",
            ],
        );

        let default_tools = mcp_names(&cli, &h.rt, &[]).await;
        assert!(!default_tools.contains(&"monio_list_menus".to_string()));
        assert!(!default_tools.contains(&"monio_invoke_menu".to_string()));

        let listed = mcp_target_call(
            &cli,
            &h.rt,
            &["--tools", "monio_list_targets,monio_list_menus"],
            "monio_list_menus",
        )
        .await;
        let json = first_text_json(&listed);
        assert!(!json["items"].as_array().unwrap().is_empty());

        let (c, _child) = mcp_start(
            &cli,
            &h.rt,
            &["--tools", "monio_list_targets,monio_invoke_menu"],
        )
        .await;
        let targets_res = c
            .call_tool(rmcp::model::CallToolRequestParams::new(
                "monio_list_targets",
            ))
            .await
            .unwrap();
        let t_txt = serde_json::to_value(&targets_res.content[0]).unwrap();
        let targets: serde_json::Value =
            serde_json::from_str(t_txt["text"].as_str().unwrap()).unwrap();
        let target = targets[0]["target"].as_str().unwrap().to_string();

        let inv = c
            .call_tool(
                rmcp::model::CallToolRequestParams::new("monio_invoke_menu").with_arguments(
                    json!({"target": target, "path": ["Edit", "Copy"]})
                        .as_object()
                        .cloned()
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
        assert_ne!(inv.is_error, Some(true), "{inv:?}");
        let inv_txt = serde_json::to_value(&inv.content[0]).unwrap();
        let inv_json: serde_json::Value =
            serde_json::from_str(inv_txt["text"].as_str().unwrap()).unwrap();
        assert_eq!(inv_json["invoked"], true);
        let _ = c.cancel().await;
    }
}

#[cfg(not(feature = "menu"))]
mod without_menu {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;
    use std::process::Command;

    #[test]
    fn menu_is_not_compiled_in_and_flag_is_rejected() {
        let h = start_host(
            "menu-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "menu.read,menu.invoke",
            ],
        );
        let mut c = client(&h, "menu-off-c");
        let opened = c
            .call(
                "session.open",
                json!({"request": ["menu.read", "menu.invoke"]}),
            )
            .unwrap();
        assert_eq!(opened["granted"], json!([]));
        assert_eq!(opened["deniedReasons"]["menu.read"], "notCompiledIn");
        assert_eq!(opened["deniedReasons"]["menu.invoke"], "notCompiledIn");

        for m in ["menu.list", "menu.invoke"] {
            let e = refused(c.call(m, json!({"target": "x", "path": ["File"]})));
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::Unsupported, Some("notCompiledIn"))
            );
        }

        let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args([
                "--runtime-dir",
                "/nonexistent-menu",
                "--synthetic",
                "--menu-helper",
                "/x",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
}
