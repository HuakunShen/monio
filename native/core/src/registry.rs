//! Capability groups: the one table that build trimming, host refusals and `host.describe` all read.
//! Mirrors `native/capabilities.toml`; the test `registry_matches_toml` fails when they differ.

pub struct Group {
    pub id: &'static str,
    pub capabilities: &'static [&'static str],
    /// Cargo feature that compiles the group in (None: always part of the host or not implemented yet).
    pub cargo_feature: Option<&'static str>,
    pub risk: &'static str,
}

pub const GROUPS: &[Group] = &[
    g("core", &["target.select", "metadata.list"], None, "read"),
    g("screen", &["screen.read"], None, "read"),
    g("audio-system", &["audio.system"], Some("audio"), "observe"),
    g("audio-mic", &["audio.mic"], None, "observe"),
    g("audio-playback", &["audio.playback"], None, "act"),
    g("camera", &["camera.read"], None, "observe"),
    g(
        "input-observe",
        &["input.observe", "input.grab"],
        None,
        "observe",
    ),
    g("input-control", &["input.control"], None, "act"),
    g("ui-tree", &["ui.read"], None, "read"),
    g("ui-act", &["ui.act"], None, "act"),
    g("window", &["window.manage"], None, "act"),
    g("trajectory", &["artifact.export"], None, "export"),
    g("record", &["screen.record"], None, "export"),
    g("obs", &[], None, "export"),
    g("cursor", &[], None, "none"),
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
    }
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
        }
    }
}
