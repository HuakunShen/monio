//! Group `menu` host side: [`HelperMenu`] spawns `monio-menu-helper` lazily via
//! [`crate::line_helper::LineHelper`] and translates helper replies/errors into `RpcError`.
use crate::line_helper::LineHelper;
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::menu::{
    MAX_MENU_DEPTH, MAX_SEGMENT_LEN, MenuDelivery, MenuInvokeResult, MenuItem, MenuListResult,
    MenuProvider, prune_depth, validate_invoke_path,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::time::Duration;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ITEMS_PER_LEVEL: usize = 256;
const MAX_TOTAL_ITEMS: usize = 2048;

/// REAL macOS application menu provider backed by `monio-menu-helper` (AXUIElement menu bar).
/// Spawns the helper process lazily on first RPC call.
pub struct HelperMenu {
    helper_path: PathBuf,
    helper: Mutex<Option<LineHelper>>,
    timeout: Duration,
}

impl HelperMenu {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self::with_timeout(path, DEFAULT_TIMEOUT)
    }

    pub fn with_timeout(path: impl Into<PathBuf>, timeout: Duration) -> Self {
        Self {
            helper_path: path.into(),
            helper: Mutex::new(None),
            timeout,
        }
    }

    pub fn helper_path(&self) -> &Path {
        &self.helper_path
    }

    pub fn is_running(&self) -> bool {
        self.helper
            .lock()
            .unwrap_or_else(|p| p.into_inner())
            .is_some()
    }

    fn call(&self, stage: &'static str, cmd: &str, args: Value) -> Result<Value, RpcError> {
        let mut guard = self.helper.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            let h = LineHelper::spawn(&self.helper_path, "menu").map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to spawn menu helper: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            *guard = Some(h);
        }
        let res = guard
            .as_ref()
            .expect("menu helper initialized")
            .call(cmd, args, self.timeout);
        match res {
            Ok(v) => {
                if let Some(err) = parse_helper_error_json(stage, &v) {
                    return Err(err);
                }
                Ok(v)
            }
            Err(err) => {
                if err.reason.as_deref() == Some("backendUnavailable") {
                    *guard = None;
                }
                Err(map_line_error(stage, err))
            }
        }
    }
}

/// Translate an error returned by [`LineHelper::call`] into menu-specific `RpcError` semantics.
pub fn map_line_error(stage: &str, mut err: RpcError) -> RpcError {
    err.stage = stage.into();
    match err.code {
        ErrorCode::ConsentNeeded => RpcError::new(ErrorCode::ConsentNeeded, stage, err.message)
            .reason("accessibilityNotGranted")
            .next("openSettings"),
        ErrorCode::StaleTarget if err.reason.is_none() => {
            RpcError::new(ErrorCode::NotFound, stage, err.message).reason("targetNotFound")
        }
        ErrorCode::NotFound => {
            if err.reason.is_none() {
                err.reason = Some("targetNotFound".into());
            }
            err
        }
        ErrorCode::Conflict => {
            if err.reason.is_none() {
                err.reason = Some("wrongState".into());
            }
            err
        }
        ErrorCode::BadRequest => {
            if err.reason.is_none() {
                err.reason = Some("badParams".into());
            }
            err
        }
        ErrorCode::Unsupported if err.reason.as_deref() == Some("backendUnavailable") => err,
        ErrorCode::Unsupported if err.reason.is_none() => {
            if err.message == "wrongState"
                || err.message == "conflict"
                || err.message.starts_with("wrongState:")
                || err.message.starts_with("menu item is disabled")
                || err.message.starts_with("menu item cannot be invoked")
            {
                RpcError::new(ErrorCode::Conflict, stage, err.message).reason("wrongState")
            } else if err.message == "targetNotFound" || err.message.starts_with("targetNotFound:")
            {
                RpcError::new(ErrorCode::NotFound, stage, err.message).reason("targetNotFound")
            } else if err.message == "badParams" || err.message.starts_with("badParams:") {
                RpcError::new(ErrorCode::BadRequest, stage, err.message).reason("badParams")
            } else {
                err
            }
        }
        _ => err,
    }
}

/// Translate a raw helper JSON response containing `"error"`, optional `"reason"`, and optional `"msg"`.
pub fn parse_helper_error_json(stage: &str, v: &Value) -> Option<RpcError> {
    let code_str = v
        .get("error")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/error/code").and_then(Value::as_str))?;
    let reason_str = v
        .get("reason")
        .and_then(Value::as_str)
        .or_else(|| v.pointer("/error/reason").and_then(Value::as_str));
    let msg: String = v
        .get("msg")
        .or_else(|| v.get("message"))
        .or_else(|| v.pointer("/error/msg"))
        .and_then(Value::as_str)
        .unwrap_or(code_str)
        .chars()
        .take(200)
        .collect();

    let err = match (code_str, reason_str) {
        ("consentNeeded", _) => RpcError::new(ErrorCode::ConsentNeeded, stage, msg)
            .reason("accessibilityNotGranted")
            .next("openSettings"),
        ("conflict" | "wrongState", _) | (_, Some("wrongState")) => {
            RpcError::new(ErrorCode::Conflict, stage, msg).reason("wrongState")
        }
        ("notFound" | "targetNotFound", _) | (_, Some("targetNotFound")) => {
            RpcError::new(ErrorCode::NotFound, stage, msg).reason("targetNotFound")
        }
        ("badRequest" | "badParams", _) | (_, Some("badParams")) => {
            RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
        }
        ("backendUnavailable", _) | (_, Some("backendUnavailable")) => {
            RpcError::new(ErrorCode::Unsupported, stage, msg).reason("backendUnavailable")
        }
        (_, Some(r)) => RpcError::new(ErrorCode::Unsupported, stage, msg).reason(r),
        (_, None) => RpcError::new(ErrorCode::Unsupported, stage, msg),
    };
    Some(err)
}

fn parse_items(
    arr: &[Value],
    parent_path: &[String],
    depth: usize,
    max_depth: usize,
    budget: &mut usize,
) -> Vec<MenuItem> {
    if depth > max_depth || *budget == 0 {
        return Vec::new();
    }
    let mut out = Vec::new();
    for raw in arr.iter().take(MAX_ITEMS_PER_LEVEL) {
        if *budget == 0 {
            break;
        }
        let Some(title) = raw.get("title").and_then(Value::as_str) else {
            continue;
        };
        let title: String = title.chars().take(MAX_SEGMENT_LEN).collect();
        if title.is_empty() {
            continue;
        }
        *budget -= 1;
        let path: Vec<String> = raw
            .get("path")
            .and_then(Value::as_array)
            .map(|p| {
                p.iter()
                    .filter_map(Value::as_str)
                    .take(MAX_MENU_DEPTH)
                    .map(|s| s.chars().take(MAX_SEGMENT_LEN).collect())
                    .collect()
            })
            .filter(|p: &Vec<String>| !p.is_empty())
            .unwrap_or_else(|| {
                let mut next = parent_path.to_vec();
                next.push(title.clone());
                next
            });
        let enabled = raw.get("enabled").and_then(Value::as_bool).unwrap_or(true);
        let shortcut = raw
            .get("shortcut")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .map(|s| s.chars().take(64).collect());
        let children = if depth < max_depth {
            raw.get("children")
                .and_then(Value::as_array)
                .map(|c| parse_items(c, &path, depth + 1, max_depth, budget))
                .unwrap_or_default()
        } else {
            Vec::new()
        };
        out.push(MenuItem {
            title,
            path,
            enabled,
            shortcut,
            children,
        });
    }
    out
}

impl MenuProvider for HelperMenu {
    fn is_simulated(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "ax"
    }

    fn trusted(&self) -> Option<bool> {
        self.call("menu.trusted", "trusted", json!({}))
            .ok()
            .and_then(|v| v.get("accessibility").and_then(Value::as_bool))
    }

    fn list_menus(&self, pid: i32, max_depth: usize) -> Result<MenuListResult, RpcError> {
        let clamped_depth = max_depth.min(MAX_MENU_DEPTH);
        let wire_depth = clamped_depth.max(1);
        let v = self.call(
            "menu.list",
            "list",
            json!({ "pid": pid, "maxDepth": wire_depth }),
        )?;
        let raw_items = v
            .get("menus")
            .or_else(|| v.get("items"))
            .and_then(Value::as_array)
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::Internal,
                    "menu.list",
                    "helper returned invalid menu items",
                )
                .reason("backendUnavailable")
            })?;
        let mut budget = MAX_TOTAL_ITEMS;
        let items = prune_depth(
            &parse_items(raw_items, &[], 1, clamped_depth, &mut budget),
            clamped_depth,
        );
        Ok(MenuListResult {
            items,
            simulated: false,
        })
    }

    fn invoke_menu(&self, pid: i32, path: &[String]) -> Result<MenuInvokeResult, RpcError> {
        validate_invoke_path(path)?;
        let v = self.call("menu.invoke", "invoke", json!({ "pid": pid, "path": path }))?;
        let invoked = v.get("invoked").and_then(Value::as_bool).unwrap_or(true);
        let res_path: Vec<String> = v
            .get("path")
            .and_then(Value::as_array)
            .map(|p| {
                p.iter()
                    .filter_map(Value::as_str)
                    .take(MAX_MENU_DEPTH)
                    .map(|s| s.chars().take(MAX_SEGMENT_LEN).collect())
                    .collect()
            })
            .filter(|p: &Vec<String>| !p.is_empty())
            .unwrap_or_else(|| path.to_vec());
        let title = v
            .get("title")
            .and_then(Value::as_str)
            .map(|s| s.chars().take(MAX_SEGMENT_LEN).collect())
            .unwrap_or_else(|| res_path.last().cloned().unwrap_or_default());
        let mode = v
            .pointer("/delivery/mode")
            .or_else(|| v.get("mode"))
            .and_then(Value::as_str)
            .unwrap_or("ax")
            .chars()
            .take(32)
            .collect();
        let effect = v
            .pointer("/delivery/effect")
            .or_else(|| v.get("effect"))
            .and_then(Value::as_str)
            .unwrap_or("unverifiable")
            .chars()
            .take(32)
            .collect();
        Ok(MenuInvokeResult {
            invoked,
            path: res_path,
            title,
            delivery: MenuDelivery { mode, effect },
            simulated: false,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::menu::SyntheticMenu;

    #[test]
    fn parse_helper_error_json_maps_all_menu_reasons() {
        let e = parse_helper_error_json(
            "menu.list",
            &json!({"error": "consentNeeded", "msg": "Accessibility not granted"}),
        )
        .unwrap();
        assert_eq!(e.code, ErrorCode::ConsentNeeded);
        assert_eq!(e.reason.as_deref(), Some("accessibilityNotGranted"));
        assert_eq!(e.next_action.as_deref(), Some("openSettings"));

        let e = parse_helper_error_json(
            "menu.invoke",
            &json!({"error": "conflict", "reason": "wrongState", "msg": "Export is disabled"}),
        )
        .unwrap();
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(e.reason.as_deref(), Some("wrongState"));
        assert_eq!(e.message, "Export is disabled");

        let e = parse_helper_error_json(
            "menu.invoke",
            &json!({"error": "notFound", "reason": "targetNotFound", "msg": "no such item"}),
        )
        .unwrap();
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.reason.as_deref(), Some("targetNotFound"));

        let e = parse_helper_error_json(
            "menu.invoke",
            &json!({"error": "badRequest", "reason": "badParams", "msg": "bad path"}),
        )
        .unwrap();
        assert_eq!(e.code, ErrorCode::BadRequest);
        assert_eq!(e.reason.as_deref(), Some("badParams"));

        let e = parse_helper_error_json(
            "menu.list",
            &json!({"error": "backendUnavailable", "msg": "dead"}),
        )
        .unwrap();
        assert_eq!(e.code, ErrorCode::Unsupported);
        assert_eq!(e.reason.as_deref(), Some("backendUnavailable"));
    }

    #[test]
    fn map_line_error_translates_line_helper_errors() {
        let e = map_line_error(
            "menu.invoke",
            RpcError::new(ErrorCode::StaleTarget, "menu", "missing"),
        );
        assert_eq!(e.code, ErrorCode::NotFound);
        assert_eq!(e.reason.as_deref(), Some("targetNotFound"));
        assert_eq!(e.stage, "menu.invoke");

        let e = map_line_error(
            "menu.invoke",
            RpcError::new(ErrorCode::BadRequest, "menu", "invalid"),
        );
        assert_eq!(e.code, ErrorCode::BadRequest);
        assert_eq!(e.reason.as_deref(), Some("badParams"));

        let e = map_line_error(
            "menu.invoke",
            RpcError::new(ErrorCode::Unsupported, "menu", "wrongState"),
        );
        assert_eq!(e.code, ErrorCode::Conflict);
        assert_eq!(e.reason.as_deref(), Some("wrongState"));
    }

    #[test]
    fn synthetic_menu_conforms_to_provider_trait() {
        let prov: Box<dyn MenuProvider> = Box::new(SyntheticMenu::lab());
        assert!(prov.is_simulated());
        let list = prov.list_menus(100, 2).unwrap();
        assert!(list.simulated);
        assert_eq!(list.items.len(), 2);
        let res = prov
            .invoke_menu(100, &["Edit".into(), "Copy".into()])
            .unwrap();
        assert!(res.invoked);
        assert!(res.simulated);
        assert_eq!(res.title, "Copy");
    }

    #[cfg(unix)]
    #[test]
    fn helper_menu_lazy_spawn_protocol_and_crash_recovery() {
        use std::os::unix::fs::PermissionsExt;
        use std::sync::atomic::{AtomicU64, Ordering};
        static SEQ: AtomicU64 = AtomicU64::new(1);

        let dir = std::env::temp_dir().join(format!(
            "monio-menu-test-{}-{}",
            std::process::id(),
            SEQ.fetch_add(1, Ordering::SeqCst)
        ));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let script = dir.join("fake-menu-helper.py");
        std::fs::write(
            &script,
            r#"#!/usr/bin/env python3
import sys, json
for line in sys.stdin:
    req = json.loads(line)
    rid = req["id"]
    cmd = req["cmd"]
    def out(obj):
        obj["id"] = rid
        sys.stdout.write(json.dumps(obj) + "\n")
        sys.stdout.flush()
    pid = req.get("pid")
    if cmd == "trusted":
        out({"accessibility": True})
    elif cmd == "list":
        if req.get("maxDepth", 0) < 1:
            out({"error": "badRequest", "reason": "badParams", "msg": "maxDepth must be >= 1"})
        elif pid == 11:
            out({"error": "consentNeeded", "msg": "Accessibility missing"})
        elif pid == 12:
            out({"error": "notFound", "reason": "targetNotFound", "msg": "no pid"})
        elif pid == 14:
            sys.exit(1)
        else:
            out({
                "menus": [{
                    "title": "File",
                    "path": ["File"],
                    "enabled": True,
                    "children": [
                        {"title": "Save", "path": ["File", "Save"], "enabled": True, "shortcut": "Cmd+S"},
                        {"title": "Export", "path": ["File", "Export"], "enabled": False}
                    ]
                }]
            })
    elif cmd == "invoke":
        path = req.get("path", [])
        if path == ["File", "Save"]:
            out({"invoked": True, "path": path, "title": "Save"})
        elif path == ["File", "Export"]:
            out({"error": "conflict", "reason": "wrongState", "msg": "menu item is disabled: Export"})
        elif path == ["File", "Missing"]:
            out({"error": "notFound", "reason": "targetNotFound", "msg": "missing"})
        else:
            out({"error": "badRequest", "reason": "badParams", "msg": "bad path"})
"#,
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();

        let helper = HelperMenu::with_timeout(&script, Duration::from_secs(3));
        assert!(!helper.is_running(), "must spawn lazily on first call");

        let listed = helper.list_menus(10, 2).unwrap();
        assert!(helper.is_running());
        assert_eq!(helper.trusted(), Some(true));
        assert!(!listed.simulated);
        assert_eq!(listed.items.len(), 1);
        assert_eq!(listed.items[0].children.len(), 2);
        assert_eq!(
            listed.items[0].children[0].shortcut.as_deref(),
            Some("Cmd+S")
        );

        let depth0 = helper.list_menus(10, 0).unwrap();
        assert!(depth0.items.is_empty());

        let depth1 = helper.list_menus(10, 1).unwrap();
        assert!(depth1.items[0].children.is_empty());

        let invoked = helper
            .invoke_menu(10, &["File".into(), "Save".into()])
            .unwrap();
        assert!(invoked.invoked);
        assert!(!invoked.simulated);
        assert_eq!(invoked.delivery.mode, "ax");
        assert_eq!(invoked.delivery.effect, "unverifiable");

        let err = helper
            .invoke_menu(10, &["File".into(), "Export".into()])
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Conflict);
        assert_eq!(err.reason.as_deref(), Some("wrongState"));

        let err = helper
            .invoke_menu(10, &["File".into(), "Missing".into()])
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.reason.as_deref(), Some("targetNotFound"));

        let err = helper.invoke_menu(10, &["Other".into()]).unwrap_err();
        assert_eq!(err.code, ErrorCode::BadRequest);
        assert_eq!(err.reason.as_deref(), Some("badParams"));

        let err = helper.list_menus(11, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::ConsentNeeded);
        assert_eq!(err.reason.as_deref(), Some("accessibilityNotGranted"));

        let err = helper.list_menus(12, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::NotFound);
        assert_eq!(err.reason.as_deref(), Some("targetNotFound"));

        let err = helper.list_menus(14, 2).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(err.reason.as_deref(), Some("backendUnavailable"));
        assert!(!helper.is_running(), "dead helper slot must clear on crash");

        // Subsequent call recovers by respawning lazily.
        assert!(helper.list_menus(10, 1).is_ok());
        assert!(helper.is_running());

        drop(helper);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
