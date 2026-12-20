//! Capability groups: the one table that build trimming, host refusals and `host.describe` all read.
//! Mirrors `native/capabilities.toml`; the test `registry_matches_toml` fails when they differ.

pub struct Group {
    pub id: &'static str,
    pub capabilities: &'static [&'static str],
    /// Cargo feature that compiles the group in (None: always part of the host or not implemented yet).
    pub cargo_feature: Option<&'static str>,
    pub risk: &'static str,
    /// RPC methods that exist only when the group is compiled in.
    pub rpc_methods: &'static [&'static str],
    /// MCP tools owned by the group (the client's `TOOLS` table must match).
    pub mcp_tools: &'static [&'static str],
}

pub const GROUPS: &[Group] = &[
    g("core", &["target.select", "metadata.list"], None, "read").tools(&["monio_describe"]),
    g("screen", &["screen.read"], None, "read").tools(&["monio_list_targets", "monio_read_frame"]),
    g("audio-system", &["audio.system"], Some("audio"), "observe").methods(&[
        "audio.subscribe",
        "audio.unsubscribe",
        "audio.dataChannel",
    ]),
    g("audio-mic", &["audio.mic"], None, "observe"),
    g("audio-playback", &["audio.playback"], None, "act"),
    g("camera", &["camera.read"], None, "observe"),
    g(
        "input-observe",
        &["input.observe", "input.grab"],
        None,
        "observe",
    ),
    g(
        "input-control",
        &["input.control", "input.control.foreground"],
        Some("input-control"),
        "act",
    )
    .methods(&["input.act"])
    .tools(&[
        "monio_click",
        "monio_type_text",
        "monio_press_key",
        "monio_scroll",
        "monio_drag",
        "monio_set_value",
        "monio_move",
    ]),
    g("ui-tree", &["ui.read"], Some("ui-tree"), "read")
        .methods(&["ui.snapshot", "ui.element"])
        .tools(&["monio_get_window_state"]),
    g("ui-act", &["ui.act"], None, "act"),
    g(
        "window",
        &["window.list", "window.manage"],
        Some("window"),
        "act",
    )
    .methods(&["window.list", "window.manage"])
    .tools(&["monio_list_windows", "monio_manage_window"]),
    g(
        "trajectory",
        &["trajectory.record", "artifact.export"],
        Some("trajectory"),
        "export",
    )
    .methods(&[
        "trajectory.start",
        "trajectory.stop",
        "trajectory.state",
        "trajectory.export",
        "trajectory.discard",
    ])
    .tools(&[
        "monio_trajectory_start",
        "monio_trajectory_stop",
        "monio_trajectory_state",
    ]),
    g("record", &["screen.record"], Some("record"), "export")
        .methods(&[
            "record.start",
            "record.pause",
            "record.resume",
            "record.stop",
            "record.state",
            "record.list",
            "record.release",
            "record.discard",
        ])
        .tools(&[
            "monio_record_start",
            "monio_record_stop",
            "monio_record_state",
        ]),
    // G14: global input hook and injection. Default off, never in a profile by default, NO MCP tools (embedder-only
    // RPC); `input.hook.listen.keys` (printable key content) and `input.hook.grab` (blocking) are separate grants.
    g(
        "input-hook",
        &[
            "input.hook.listen",
            "input.hook.listen.keys",
            "input.hook.grab",
        ],
        Some("input-hook"),
        "observe",
    )
    .methods(&[
        "inputhook.start",
        "inputhook.stop",
        "inputhook.state",
        "inputhook.poll",
    ]),
    g(
        "input-inject",
        &["input.inject", "input.inject.keys"],
        Some("input-inject"),
        "act",
    )
    .methods(&["inputinject.send", "inputinject.state"]),
    // display (G7): screenshot of a whole display or a region. Distinct from `screen.read` (frames of an approved
    // window). Risk `read`; the host additionally requires a per-session display approval (`display.pick`).
    g("display", &["screen.display.read"], Some("display"), "read")
        .methods(&[
            "display.list",
            "display.pick",
            "display.capture",
            "display.snapshot",
            "display.snapshotRelease",
        ])
        .tools(&[
            "monio_list_displays",
            "monio_screenshot_display",
            "monio_zoom",
        ]),
    // batch (G11): `batch.run` and `batch.script` run RPC calls in order. Always compiled, owns no capability: every
    // step is checked exactly as the same call made alone (host/src/server.rs `run_batch` / `run_script`). MCP tools
    // off unless named.
    g("batch", &[], None, "none")
        .methods(&["batch.run", "batch.script"])
        .tools(&["monio_batch", "monio_run_script"]),
    g("menu", &["menu.read", "menu.invoke"], Some("menu"), "act")
        .methods(&["menu.list", "menu.invoke"])
        .tools(&["monio_list_menus", "monio_invoke_menu"]),
    g("encode", &["stream.encode"], Some("encode"), "export").methods(&[
        "encode.capabilities",
        "encode.start",
        "encode.pull",
        "encode.keyframe",
        "encode.stop",
        "encode.state",
    ]),
    g(
        "scroll-capture",
        &["screen.scroll"],
        Some("scroll-capture"),
        "act",
    )
    .methods(&["scroll.capture"])
    .tools(&["monio_scroll_capture"]),
    g("obs", &["obs.publish"], Some("obs"), "export").methods(&[
        "obs.start",
        "obs.publish",
        "obs.unpublish",
        "obs.stop",
        "obs.status",
        "obs.pushFrame",
        "obs.pushAudio",
    ]),
    g("cursor", &["cursor.control"], Some("cursor"), "none")
        .methods(&[
            "cursor.show",
            "cursor.move",
            "cursor.click",
            "cursor.hide",
            "cursor.state",
        ])
        .tools(&[
            "monio_cursor_move",
            "monio_cursor_click",
            "monio_cursor_hide",
        ]),
    g(
        "annotation",
        &["screen.annotate"],
        Some("annotation"),
        "act",
    )
    .methods(&[
        "annotation.draw",
        "annotation.update",
        "annotation.remove",
        "annotation.clear",
        "annotation.pointer",
    ]),
    g("mcp", &[], None, "none"),
];

const fn g(
    id: &'static str,
    capabilities: &'static [&'static str],
    cargo_feature: Option<&'static str>,
    risk: &'static str,
) -> Group {
    Group {
        id,
        capabilities,
        cargo_feature,
        risk,
        rpc_methods: &[],
        mcp_tools: &[],
    }
}

impl Group {
    const fn methods(mut self, m: &'static [&'static str]) -> Self {
        self.rpc_methods = m;
        self
    }
    const fn tools(mut self, t: &'static [&'static str]) -> Self {
        self.mcp_tools = t;
        self
    }
}

/// The group that owns an RPC method, when the method is group-specific.
pub fn group_of_method(method: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.rpc_methods.contains(&method))
}

pub fn group_of(capability: &str) -> Option<&'static Group> {
    GROUPS.iter().find(|g| g.capabilities.contains(&capability))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::permissions::CAPABILITIES;

    #[test]
    fn every_capability_has_exactly_one_group() {
        for c in CAPABILITIES {
            let n = GROUPS.iter().filter(|g| g.capabilities.contains(c)).count();
            assert_eq!(n, 1, "{c} must belong to exactly one group");
        }
        for g in GROUPS {
            for c in g.capabilities {
                assert!(CAPABILITIES.contains(c), "{c} in group {} is unknown", g.id);
            }
        }
    }

    /// G14: hook and inject are separate groups, own no MCP tool, and are never part of another group's grants.
    #[test]
    fn input_hook_and_inject_are_separate_and_never_mcp() {
        let h = GROUPS.iter().find(|g| g.id == "input-hook").unwrap();
        let i = GROUPS.iter().find(|g| g.id == "input-inject").unwrap();
        assert!(h.mcp_tools.is_empty() && i.mcp_tools.is_empty());
        assert_eq!(h.cargo_feature, Some("input-hook"));
        assert_eq!(i.cargo_feature, Some("input-inject"));
        for c in h.capabilities.iter().chain(i.capabilities) {
            assert_ne!(group_of(c).unwrap().id, "input-control", "{c}");
        }
        assert_eq!(group_of("input.hook.listen.keys").unwrap().id, "input-hook");
        assert_eq!(group_of("input.inject.keys").unwrap().id, "input-inject");
    }

    #[test]
    fn registry_matches_toml() {
        let src = include_str!("../../capabilities.toml");
        let doc: toml::Table = src.parse().unwrap();
        let groups = doc["group"].as_table().unwrap();
        assert_eq!(
            groups.len(),
            GROUPS.len(),
            "group count differs from capabilities.toml"
        );
        for g in GROUPS {
            let t = groups
                .get(g.id)
                .unwrap_or_else(|| panic!("{} missing from capabilities.toml", g.id))
                .as_table()
                .unwrap();
            let caps: Vec<&str> = t["capabilities"]
                .as_array()
                .unwrap()
                .iter()
                .map(|v| v.as_str().unwrap())
                .collect();
            assert_eq!(caps, g.capabilities, "{} capabilities", g.id);
            assert_eq!(t["risk"].as_str().unwrap(), g.risk, "{} risk", g.id);
            assert_eq!(
                t.get("cargo_feature").and_then(|v| v.as_str()),
                g.cargo_feature,
                "{} cargo_feature",
                g.id
            );
            let list = |k: &str| -> Vec<String> {
                t.get(k)
                    .and_then(|v| v.as_array())
                    .map(|a| a.iter().map(|v| v.as_str().unwrap().to_string()).collect())
                    .unwrap_or_default()
            };
            assert_eq!(list("rpc_methods"), g.rpc_methods, "{} rpc_methods", g.id);
            assert_eq!(list("mcp_tools"), g.mcp_tools, "{} mcp_tools", g.id);
        }
    }

    /// R0: `record` and `trajectory` are registered (cargo features, RPC names, MCP names) but nothing is implemented,
    /// so both stay `notCompiledIn` in every build. `screen.record` stays in group `record` (not `screen`): it was
    /// already there, and `record` is the group a build trims for recording.
    #[test]
    fn record_and_trajectory_are_registered_but_not_implemented() {
        let rec = GROUPS.iter().find(|g| g.id == "record").unwrap();
        assert_eq!(rec.capabilities.to_vec(), vec!["screen.record"]);
        assert_eq!(rec.cargo_feature, Some("record"));
        assert_eq!(rec.risk, "export");
        assert_eq!(
            rec.rpc_methods.to_vec(),
            vec![
                "record.start",
                "record.pause",
                "record.resume",
                "record.stop",
                "record.state",
                "record.list",
                "record.release",
                "record.discard",
            ]
        );
        assert_eq!(
            rec.mcp_tools.to_vec(),
            vec![
                "monio_record_start",
                "monio_record_stop",
                "monio_record_state"
            ]
        );

        let tr = GROUPS.iter().find(|g| g.id == "trajectory").unwrap();
        assert_eq!(
            tr.capabilities.to_vec(),
            vec!["trajectory.record", "artifact.export"]
        );
        assert_eq!(tr.cargo_feature, Some("trajectory"));
        assert_eq!(tr.risk, "export");
        assert_eq!(
            tr.rpc_methods.to_vec(),
            vec![
                "trajectory.start",
                "trajectory.stop",
                "trajectory.state",
                "trajectory.export",
                "trajectory.discard",
            ]
        );
        assert_eq!(
            tr.mcp_tools.to_vec(),
            vec![
                "monio_trajectory_start",
                "monio_trajectory_stop",
                "monio_trajectory_state"
            ]
        );

        assert_eq!(group_of("screen.record").unwrap().id, "record");
        assert_eq!(group_of("trajectory.record").unwrap().id, "trajectory");
        assert_eq!(group_of("artifact.export").unwrap().id, "trajectory");
    }

    /// G7: `screen.display.read` is its own capability in its own group (never implied by `screen.read`), with the
    /// cargo feature `display` and the three RPCs and two MCP tools named in the registry.
    #[test]
    fn display_group_is_registered_and_distinct_from_screen() {
        let d = GROUPS.iter().find(|g| g.id == "display").unwrap();
        assert_eq!(d.capabilities.to_vec(), vec!["screen.display.read"]);
        assert_eq!(d.cargo_feature, Some("display"));
        assert_eq!(d.risk, "read");
        assert_eq!(
            d.rpc_methods.to_vec(),
            vec![
                "display.list",
                "display.pick",
                "display.capture",
                "display.snapshot",
                "display.snapshotRelease"
            ]
        );
        assert_eq!(
            d.mcp_tools.to_vec(),
            vec![
                "monio_list_displays",
                "monio_screenshot_display",
                "monio_zoom"
            ]
        );
        assert_eq!(group_of("screen.display.read").unwrap().id, "display");
        assert_eq!(group_of("screen.read").unwrap().id, "screen");
        assert_eq!(group_of_method("display.capture").unwrap().id, "display");
    }
}
