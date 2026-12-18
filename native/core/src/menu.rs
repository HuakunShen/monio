//! Group `menu` (G6 Application Menu Invocation): list and invoke an application's menu bar
//! items by path. Platform providers implement [`MenuProvider`]; [`SyntheticMenu`] is SIMULATED.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::collections::HashSet;
use std::sync::Mutex;

/// Maximum menu path depth accepted by `parse_invoke_path` and `list_menus`.
pub const MAX_MENU_DEPTH: usize = 8;
/// Default max depth when a caller omits `maxDepth`.
pub const DEFAULT_MENU_DEPTH: usize = 8;
/// Maximum length (in Unicode scalar values) of a single menu path segment.
pub const MAX_SEGMENT_LEN: usize = 256;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuItem {
    pub title: String,
    pub path: Vec<String>,
    pub enabled: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub shortcut: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub children: Vec<MenuItem>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuDelivery {
    /// `"ax"` | `"simulated"`
    pub mode: String,
    /// `"confirmed"` | `"unverifiable"`
    pub effect: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuListResult {
    pub items: Vec<MenuItem>,
    pub simulated: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MenuInvokeResult {
    pub invoked: bool,
    pub path: Vec<String>,
    pub title: String,
    pub delivery: MenuDelivery,
    pub simulated: bool,
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}

/// Parse and validate a menu invoke path from JSON (`path` parameter).
///
/// Requires a non-empty array of non-empty strings, at most [`MAX_MENU_DEPTH`] segments,
/// each at most [`MAX_SEGMENT_LEN`] characters.
pub fn parse_invoke_path(v: Option<&Value>) -> Result<Vec<String>, RpcError> {
    let arr = v
        .and_then(Value::as_array)
        .ok_or_else(|| bad_params("menu.invoke", "path must be a non-empty array of strings"))?;
    if arr.is_empty() {
        return Err(bad_params("menu.invoke", "path must not be empty"));
    }
    if arr.len() > MAX_MENU_DEPTH {
        return Err(bad_params(
            "menu.invoke",
            format!("path exceeds max depth of {MAX_MENU_DEPTH}"),
        ));
    }
    let mut out = Vec::with_capacity(arr.len());
    for seg in arr {
        let s = seg
            .as_str()
            .ok_or_else(|| bad_params("menu.invoke", "path segments must be strings"))?;
        if s.is_empty() {
            return Err(bad_params("menu.invoke", "path segments must not be empty"));
        }
        if s.chars().count() > MAX_SEGMENT_LEN {
            return Err(bad_params(
                "menu.invoke",
                format!("path segment exceeds max length of {MAX_SEGMENT_LEN}"),
            ));
        }
        out.push(s.to_string());
    }
    Ok(out)
}

/// Validate a pre-parsed menu invoke path slice.
pub fn validate_invoke_path(path: &[String]) -> Result<(), RpcError> {
    if path.is_empty() {
        return Err(bad_params("menu.invoke", "path must not be empty"));
    }
    if path.len() > MAX_MENU_DEPTH {
        return Err(bad_params(
            "menu.invoke",
            format!("path exceeds max depth of {MAX_MENU_DEPTH}"),
        ));
    }
    for seg in path {
        if seg.is_empty() {
            return Err(bad_params("menu.invoke", "path segments must not be empty"));
        }
        if seg.chars().count() > MAX_SEGMENT_LEN {
            return Err(bad_params(
                "menu.invoke",
                format!("path segment exceeds max length of {MAX_SEGMENT_LEN}"),
            ));
        }
    }
    Ok(())
}

/// Prune a menu tree so no item deeper than `max_depth` (1-based path length) is returned.
pub fn prune_depth(items: &[MenuItem], max_depth: usize) -> Vec<MenuItem> {
    let limit = max_depth.min(MAX_MENU_DEPTH);
    if limit == 0 {
        return Vec::new();
    }
    prune_at(items, 1, limit)
}

fn prune_at(items: &[MenuItem], depth: usize, max_depth: usize) -> Vec<MenuItem> {
    items
        .iter()
        .map(|item| MenuItem {
            title: item.title.clone(),
            path: item.path.clone(),
            enabled: item.enabled,
            shortcut: item.shortcut.clone(),
            children: if depth < max_depth {
                prune_at(&item.children, depth + 1, max_depth)
            } else {
                Vec::new()
            },
        })
        .collect()
}

pub trait MenuProvider: Send + Sync {
    fn list_menus(&self, pid: i32, max_depth: usize) -> Result<MenuListResult, RpcError>;
    fn invoke_menu(&self, pid: i32, path: &[String]) -> Result<MenuInvokeResult, RpcError>;
    fn is_simulated(&self) -> bool {
        false
    }
    fn name(&self) -> &'static str {
        if self.is_simulated() {
            "synthetic"
        } else {
            "ax"
        }
    }
    /// Whether Accessibility permission is held (read-only, never prompts); `None` when unknown.
    fn trusted(&self) -> Option<bool> {
        None
    }
}

/// SIMULATED application menu provider with deterministic fixture menus:
/// - `File` -> `New`, `Open`, `Save`, `Export` (disabled)
/// - `Edit` -> `Undo`, `Copy`, `Paste`
pub struct SyntheticMenu {
    items: Vec<MenuItem>,
    known_pids: Mutex<Option<HashSet<i32>>>,
    pub invocations: Mutex<Vec<Vec<String>>>,
}

impl Default for SyntheticMenu {
    fn default() -> Self {
        Self::lab()
    }
}

impl SyntheticMenu {
    pub fn new() -> Self {
        Self::lab()
    }

    pub fn lab() -> Self {
        let leaf = |parent: &str, title: &str, enabled: bool, shortcut: Option<&str>| MenuItem {
            title: title.into(),
            path: vec![parent.into(), title.into()],
            enabled,
            shortcut: shortcut.map(Into::into),
            children: Vec::new(),
        };
        let items = vec![
            MenuItem {
                title: "File".into(),
                path: vec!["File".into()],
                enabled: true,
                shortcut: None,
                children: vec![
                    leaf("File", "New", true, Some("Cmd+N")),
                    leaf("File", "Open", true, Some("Cmd+O")),
                    leaf("File", "Save", true, Some("Cmd+S")),
                    leaf("File", "Export", false, None),
                ],
            },
            MenuItem {
                title: "Edit".into(),
                path: vec!["Edit".into()],
                enabled: true,
                shortcut: None,
                children: vec![
                    leaf("Edit", "Undo", true, Some("Cmd+Z")),
                    leaf("Edit", "Copy", true, Some("Cmd+C")),
                    leaf("Edit", "Paste", true, Some("Cmd+V")),
                ],
            },
        ];
        Self {
            items,
            known_pids: Mutex::new(None),
            invocations: Mutex::new(Vec::new()),
        }
    }

    /// Configure a fixed set of known pids; any other pid fails with `NotFound` + `targetNotFound`.
    pub fn with_pids(pids: impl IntoIterator<Item = i32>) -> Self {
        let menu = Self::lab();
        *menu.known_pids.lock().unwrap_or_else(|p| p.into_inner()) =
            Some(pids.into_iter().collect());
        menu
    }

    /// Replace or clear the configured set of known pids.
    pub fn set_known_pids(&self, pids: Option<Vec<i32>>) {
        *self.known_pids.lock().unwrap_or_else(|p| p.into_inner()) =
            pids.map(|v| v.into_iter().collect());
    }

    /// Snapshot of all successful invocations recorded so far.
    pub fn invocations(&self) -> Vec<Vec<String>> {
        self.invocations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .clone()
    }

    fn check_pid(&self, pid: i32, stage: &str) -> Result<(), RpcError> {
        let guard = self.known_pids.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(pids) = guard.as_ref()
            && !pids.contains(&pid)
        {
            return Err(RpcError::new(
                ErrorCode::NotFound,
                stage,
                format!("unknown process pid {pid}"),
            )
            .reason("targetNotFound"));
        }
        Ok(())
    }
}

impl MenuProvider for SyntheticMenu {
    fn is_simulated(&self) -> bool {
        true
    }

    fn trusted(&self) -> Option<bool> {
        Some(true)
    }

    fn list_menus(&self, pid: i32, max_depth: usize) -> Result<MenuListResult, RpcError> {
        self.check_pid(pid, "menu.list")?;
        Ok(MenuListResult {
            items: prune_depth(&self.items, max_depth),
            simulated: true,
        })
    }

    fn invoke_menu(&self, pid: i32, path: &[String]) -> Result<MenuInvokeResult, RpcError> {
        validate_invoke_path(path)?;
        self.check_pid(pid, "menu.invoke")?;

        let mut level = self.items.as_slice();
        let mut matched: Option<&MenuItem> = None;
        let mut any_disabled = false;

        for seg in path {
            let Some(item) = level.iter().find(|i| i.title == *seg) else {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "menu.invoke",
                    format!("menu item not found: {}", path.join(" > ")),
                )
                .reason("targetNotFound"));
            };
            if !item.enabled {
                any_disabled = true;
            }
            matched = Some(item);
            level = item.children.as_slice();
        }

        let leaf = matched.expect("path is non-empty");
        if any_disabled {
            return Err(RpcError::new(
                ErrorCode::Conflict,
                "menu.invoke",
                format!("menu item '{}' is disabled", leaf.title),
            )
            .reason("wrongState"));
        }

        self.invocations
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .push(path.to_vec());

        Ok(MenuInvokeResult {
            invoked: true,
            path: leaf.path.clone(),
            title: leaf.title.clone(),
            delivery: MenuDelivery {
                mode: "simulated".into(),
                effect: "confirmed".into(),
            },
            simulated: true,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn parse_invoke_path_accepts_valid_paths() {
        assert_eq!(
            parse_invoke_path(Some(&json!(["File", "Save"]))).unwrap(),
            vec!["File", "Save"]
        );
        let max_depth: Vec<String> = (1..=MAX_MENU_DEPTH).map(|i| format!("Level{i}")).collect();
        let val = json!(max_depth);
        assert_eq!(parse_invoke_path(Some(&val)).unwrap(), max_depth);

        let max_seg = "a".repeat(MAX_SEGMENT_LEN);
        assert_eq!(
            parse_invoke_path(Some(&json!([max_seg]))).unwrap(),
            vec![max_seg]
        );
    }

    #[test]
    fn parse_invoke_path_rejects_invalid_inputs() {
        let too_deep: Vec<String> = (0..=MAX_MENU_DEPTH).map(|i| format!("M{i}")).collect();
        let too_long = "x".repeat(MAX_SEGMENT_LEN + 1);
        let cases = [
            None,
            Some(json!(null)),
            Some(json!("File")),
            Some(json!([])),
            Some(json!([""])),
            Some(json!(["File", ""])),
            Some(json!(["File", 123])),
            Some(json!(too_deep)),
            Some(json!(["File", too_long])),
        ];
        for case in cases {
            let err = parse_invoke_path(case.as_ref()).unwrap_err();
            assert_eq!(err.code, ErrorCode::BadRequest, "case={case:?}");
            assert_eq!(err.reason.as_deref(), Some("badParams"), "case={case:?}");
        }
    }

    #[test]
    fn synthetic_menu_lists_and_respects_max_depth() {
        let menu = SyntheticMenu::lab();
        assert!(menu.is_simulated());

        let depth0 = menu.list_menus(4101, 0).unwrap();
        assert!(depth0.simulated);
        assert!(depth0.items.is_empty());

        let depth1 = menu.list_menus(4101, 1).unwrap();
        assert_eq!(depth1.items.len(), 2);
        assert_eq!(depth1.items[0].title, "File");
        assert!(depth1.items[0].children.is_empty());
        assert_eq!(depth1.items[1].title, "Edit");
        assert!(depth1.items[1].children.is_empty());

        let depth2 = menu.list_menus(4101, 2).unwrap();
        assert!(depth2.simulated);
        assert_eq!(depth2.items[0].children.len(), 4);
        assert_eq!(depth2.items[0].children[3].title, "Export");
        assert!(!depth2.items[0].children[3].enabled);
        assert_eq!(depth2.items[1].children.len(), 3);
    }

    #[test]
    fn synthetic_menu_invoke_disabled_missing_and_unknown_pid() {
        let menu = SyntheticMenu::with_pids([4101]);

        let ok = menu
            .invoke_menu(4101, &["File".into(), "Save".into()])
            .unwrap();
        assert!(ok.invoked);
        assert!(ok.simulated);
        assert_eq!(ok.title, "Save");
        assert_eq!(ok.path, vec!["File", "Save"]);
        assert_eq!(ok.delivery.mode, "simulated");
        assert_eq!(ok.delivery.effect, "confirmed");
        assert_eq!(menu.invocations(), vec![vec!["File", "Save"]]);

        let disabled = menu
            .invoke_menu(4101, &["File".into(), "Export".into()])
            .unwrap_err();
        assert_eq!(disabled.code, ErrorCode::Conflict);
        assert_eq!(disabled.reason.as_deref(), Some("wrongState"));

        let missing = menu
            .invoke_menu(4101, &["File".into(), "Print".into()])
            .unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);
        assert_eq!(missing.reason.as_deref(), Some("targetNotFound"));

        let bad_pid_list = menu.list_menus(9999, 2).unwrap_err();
        assert_eq!(bad_pid_list.code, ErrorCode::NotFound);
        assert_eq!(bad_pid_list.reason.as_deref(), Some("targetNotFound"));

        let bad_pid_invoke = menu
            .invoke_menu(9999, &["Edit".into(), "Copy".into()])
            .unwrap_err();
        assert_eq!(bad_pid_invoke.code, ErrorCode::NotFound);
        assert_eq!(bad_pid_invoke.reason.as_deref(), Some("targetNotFound"));
        assert_eq!(menu.invocations().len(), 1);
    }

    #[test]
    fn menu_types_serialize_camel_case_and_omit_empty_optionals() {
        let menu = SyntheticMenu::lab();
        let res = menu.list_menus(1, 2).unwrap();
        let v = serde_json::to_value(&res).unwrap();
        assert_eq!(v["simulated"], true);
        assert!(v["items"][0].get("shortcut").is_none());
        assert_eq!(v["items"][0]["children"][0]["shortcut"], "Cmd+N");
        assert!(v["items"][0]["children"][0].get("children").is_none());
    }
}
