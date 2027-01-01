//! Request/response client for the small desktop-control helpers (Swift `monio-window-helper`,
//! `monio-ui-tree-helper` on macOS). Protocol: one JSON object per line each way, matched by `id`:
//!   -> {"id": 7, "cmd": "windows"}          <- {"id": 7, "windows": [...]}
//!   <- {"id": 7, "error": "consentNeeded", "msg": "..."} on refusal.
//! A helper never prompts for a permission; a missing grant comes back as `consentNeeded`. A dead or
//! desynchronised helper fails closed (`unsupported` + reason `backendUnavailable`), never "empty".
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Largest reply line accepted from a helper (a 2000-element tree is well below this).
const MAX_LINE: usize = 8 * 1024 * 1024;

struct Inner {
    stdin: Mutex<ChildStdin>,
    replies: Mutex<HashMap<u64, Value>>,
    cv: Condvar,
    dead: AtomicBool,
}

pub struct LineHelper {
    inner: Arc<Inner>,
    next: AtomicU64,
    child: Mutex<Child>,
    stage: &'static str,
}

impl LineHelper {
    pub fn spawn(path: &Path, stage: &'static str) -> std::io::Result<Self> {
        let child = Command::new(path)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        Self::from_child(child, stage)
    }

    pub fn from_child(mut child: Child, stage: &'static str) -> std::io::Result<Self> {
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        let inner = Arc::new(Inner {
            stdin: Mutex::new(stdin),
            replies: Mutex::new(HashMap::new()),
            cv: Condvar::new(),
            dead: AtomicBool::new(false),
        });
        let i2 = inner.clone();
        std::thread::spawn(move || {
            let mut r = BufReader::new(stdout);
            let mut line = String::new();
            loop {
                line.clear();
                match r.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
                    Ok(0) | Err(_) => break,
                    Ok(_) => {}
                }
                if !line.ends_with('\n') {
                    break; // over the cap: cannot resync
                }
                let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                    break;
                };
                let Some(id) = v.get("id").and_then(Value::as_u64) else {
                    continue;
                };
                let mut m = i2.replies.lock().unwrap();
                if m.len() < 64 {
                    m.insert(id, v);
                }
                i2.cv.notify_all();
            }
            i2.dead.store(true, Ordering::SeqCst);
            i2.cv.notify_all();
        });
        Ok(Self {
            inner,
            next: AtomicU64::new(1),
            child: Mutex::new(child),
            stage,
        })
    }

    fn unavailable(&self, m: &str) -> RpcError {
        RpcError::new(ErrorCode::Unsupported, self.stage, m).reason("backendUnavailable")
    }

    /// Send `cmd` with `args` and wait up to `timeout` for the matching reply. Helper refusals map to typed errors.
    pub fn call(&self, cmd: &str, mut args: Value, timeout: Duration) -> Result<Value, RpcError> {
        if self.inner.dead.load(Ordering::SeqCst) {
            return Err(self.unavailable("helper is not running"));
        }
        let id = self.next.fetch_add(1, Ordering::SeqCst);
        args["id"] = json!(id);
        args["cmd"] = json!(cmd);
        let mut line = serde_json::to_vec(&args).unwrap();
        line.push(b'\n');
        let sent = self
            .inner
            .stdin
            .lock()
            .map(|mut s| s.write_all(&line).is_ok() && s.flush().is_ok())
            .unwrap_or(false);
        if !sent {
            return Err(self.unavailable("helper is not running"));
        }
        let deadline = Instant::now() + timeout;
        let mut m = self.inner.replies.lock().unwrap();
        let v = loop {
            if let Some(v) = m.remove(&id) {
                break v;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.inner.dead.load(Ordering::SeqCst) {
                return Err(self.unavailable("helper did not answer"));
            }
            m = self.inner.cv.wait_timeout(m, left).unwrap().0;
        };
        drop(m);
        if let Some(e) = v.get("error").and_then(Value::as_str) {
            let msg: String = v
                .get("msg")
                .and_then(Value::as_str)
                .unwrap_or(e)
                .chars()
                .take(200)
                .collect();
            return Err(match e {
                "consentNeeded" => RpcError::new(ErrorCode::ConsentNeeded, self.stage, msg)
                    // A helper may name the missing permission (`screenRecordingNotGranted`); default: Accessibility.
                    .reason(match v.get("reason").and_then(Value::as_str) {
                        Some("screenRecordingNotGranted") => "screenRecordingNotGranted",
                        _ => "accessibilityNotGranted",
                    })
                    .next("openSettings"),
                "resourceLimit" => RpcError::new(ErrorCode::ResourceLimit, self.stage, msg)
                    .reason("maxBytesExceeded"),
                "notFound" => {
                    RpcError::new(ErrorCode::StaleTarget, self.stage, msg).next("targets.list")
                }
                "stale" => RpcError::new(ErrorCode::StaleTarget, self.stage, msg)
                    .reason("staleElementToken")
                    .next("ui.snapshot"),
                "secureField" => {
                    RpcError::new(ErrorCode::NotAuthorized, self.stage, msg).reason("secureField")
                }
                "outsideWindow" => {
                    RpcError::new(ErrorCode::BadRequest, self.stage, msg).reason("outsideWindow")
                }
                "foregroundRequired" => RpcError::new(ErrorCode::NotAuthorized, self.stage, msg)
                    .reason("foregroundRequired")
                    .next("allowForeground"),
                "notFrontmost" => {
                    RpcError::new(ErrorCode::Conflict, self.stage, msg).reason("targetNotFrontmost")
                }
                "conflict" => {
                    let mut err = RpcError::new(ErrorCode::Conflict, self.stage, msg);
                    if let Some("wrongState") | None = v.get("reason").and_then(Value::as_str) {
                        err = err.reason("wrongState");
                    }
                    err
                }
                "badRequest" => {
                    let mut err = RpcError::new(ErrorCode::BadRequest, self.stage, msg);
                    if v.get("reason").and_then(Value::as_str) == Some("badParams") {
                        err = err.reason("badParams");
                    }
                    err
                }
                _ => RpcError::new(ErrorCode::Unsupported, self.stage, msg),
            });
        }
        Ok(v)
    }
}

impl Drop for LineHelper {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

#[cfg(feature = "window")]
pub use window::{HelperWindowManage, HelperWindows};

#[cfg(feature = "window")]
mod window {
    use super::LineHelper;
    use monio_native_core::error::{ErrorCode, RpcError};
    use monio_native_core::window::{
        WindowFrame, WindowInfo, WindowManageOp, WindowManageProvider, WindowManageResult,
        WindowProvider,
    };
    use serde_json::{Value, json};
    use std::path::Path;
    use std::time::Duration;

    /// REAL macOS window list through `monio-window-helper` (CGWindowListCopyWindowInfo; no permission prompt).
    pub struct HelperWindows(LineHelper);
    impl HelperWindows {
        pub fn spawn(path: &Path) -> std::io::Result<Self> {
            LineHelper::spawn(path, "window.list").map(Self)
        }
    }
    impl WindowProvider for HelperWindows {
        fn name(&self) -> &'static str {
            "cgwindowlist"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn windows(&self) -> Result<Vec<WindowInfo>, RpcError> {
            let v = self.0.call("windows", json!({}), Duration::from_secs(3))?;
            let s = |w: &Value, k: &str, n: usize| -> String {
                w[k].as_str().unwrap_or_default().chars().take(n).collect()
            };
            Ok(v["windows"]
                .as_array()
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .take(4096)
                .filter_map(|w| {
                    Some(WindowInfo {
                        id: w["id"].as_str()?.chars().take(32).collect(),
                        pid: w["pid"].as_i64()? as i32,
                        proc_start_time: w["procStartTime"]
                            .as_str()
                            .filter(|x| !x.is_empty())
                            .map(|x| x.chars().take(64).collect()),
                        app: s(w, "app", 128),
                        title: s(w, "title", 256),
                        on_screen: w["onScreen"].as_bool().unwrap_or(false),
                        frame: [
                            w["x"].as_f64().unwrap_or(0.0),
                            w["y"].as_f64().unwrap_or(0.0),
                            w["w"].as_f64().unwrap_or(0.0),
                            w["h"].as_f64().unwrap_or(0.0),
                        ],
                    })
                })
                .collect())
        }
    }

    /// REAL macOS window/app management through `monio-window-manage-helper` (AXUIElement + NSWorkspace).
    /// Never prompts: the helper checks `AXIsProcessTrusted()` and refuses with `consentNeeded` when absent.
    pub struct HelperWindowManage(LineHelper);
    impl HelperWindowManage {
        pub fn spawn(path: &Path) -> std::io::Result<Self> {
            LineHelper::spawn(path, "window.manage").map(Self)
        }
    }
    impl WindowManageProvider for HelperWindowManage {
        fn name(&self) -> &'static str {
            "ax+nsworkspace"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn trusted(&self) -> Option<bool> {
            self.0
                .call("trusted", json!({}), Duration::from_secs(3))
                .ok()
                .and_then(|v| v["accessibility"].as_bool())
        }
        fn manage(&self, op: &WindowManageOp) -> Result<WindowManageResult, RpcError> {
            let (cmd, args, timeout) = match op {
                WindowManageOp::Focus { window_id, pid } => (
                    "focus",
                    json!({ "windowId": window_id, "pid": pid }),
                    Duration::from_secs(5),
                ),
                WindowManageOp::SetFrame {
                    window_id,
                    pid,
                    frame,
                } => {
                    frame.validate()?;
                    (
                        "setFrame",
                        json!({
                            "windowId": window_id,
                            "pid": pid,
                            "frame": { "x": frame.x, "y": frame.y, "w": frame.w, "h": frame.h }
                        }),
                        Duration::from_secs(5),
                    )
                }
                WindowManageOp::LaunchApp {
                    bundle_id,
                    app_path,
                } => (
                    "launchApp",
                    json!({ "bundleId": bundle_id, "appPath": app_path }),
                    Duration::from_secs(10),
                ),
                WindowManageOp::KillApp {
                    pid,
                    bundle_id,
                    force,
                } => (
                    "killApp",
                    json!({ "pid": pid, "bundleId": bundle_id, "force": force }),
                    Duration::from_secs(5),
                ),
            };
            let v = self.0.call(cmd, args, timeout).map_err(|e| {
                if e.code == ErrorCode::StaleTarget {
                    RpcError::new(ErrorCode::NotFound, "window.manage", e.message)
                        .reason("targetNotFound")
                        .next("window.list")
                } else {
                    e
                }
            })?;
            let frame = v.get("frame").and_then(|f| {
                Some(WindowFrame {
                    x: f.get("x")?.as_f64()?,
                    y: f.get("y")?.as_f64()?,
                    w: f.get("w")?.as_f64()?,
                    h: f.get("h")?.as_f64()?,
                })
            });
            Ok(WindowManageResult {
                op: v["op"].as_str().unwrap_or(cmd).to_string(),
                ok: v["ok"].as_bool().unwrap_or(true),
                window_id: v["windowId"].as_str().map(String::from),
                pid: v["pid"].as_i64().map(|p| p as i32),
                bundle_id: v["bundleId"].as_str().map(String::from),
                frame,
                launched: v["launched"].as_bool(),
                terminated: v["terminated"].as_bool(),
            })
        }
    }
}

#[cfg(feature = "ui-tree")]
pub use uitree::HelperUiTree;

#[cfg(feature = "ui-tree")]
mod uitree {
    use super::LineHelper;
    use monio_native_core::error::RpcError;
    use monio_native_core::uitree::{
        MAX_ACTION_LEN, MAX_ACTIONS, MAX_SUBROLE, SecureState, UiElement, UiLimits, UiTree,
        UiTreeProvider,
    };
    use serde_json::{Value, json};
    use std::path::Path;
    use std::time::Duration;

    /// REAL macOS accessibility tree through `monio-ui-tree-helper` (AXUIElement). The helper checks
    /// `AXIsProcessTrusted()` (never prompts) and answers `consentNeeded` without the Accessibility grant.
    pub struct HelperUiTree(LineHelper);
    impl HelperUiTree {
        pub fn spawn(path: &Path) -> std::io::Result<Self> {
            LineHelper::spawn(path, "ui.snapshot").map(Self)
        }
    }
    impl UiTreeProvider for HelperUiTree {
        fn name(&self) -> &'static str {
            "ax"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn snapshot(&self, window_id: &str, l: UiLimits) -> Result<UiTree, RpcError> {
            let v = self.0.call(
                "snapshot",
                json!({"window": window_id, "maxDepth": l.max_depth, "maxElements": l.max_elements}),
                Duration::from_secs(8),
            )?;
            let s = |e: &Value, k: &str| e[k].as_str().map(|x| x.chars().take(1024).collect());
            let elements = v["elements"]
                .as_array()
                .map(|a| a.as_slice())
                .unwrap_or_default()
                .iter()
                .take(l.max_elements)
                .map(|e| {
                    let f = |i: usize| e["frame"][i].as_f64().unwrap_or(0.0);
                    let secure =
                        SecureState::from_wire(e["secureState"].as_str(), e["secure"].as_bool());
                    let actions: Vec<String> = e["actions"]
                        .as_array()
                        .map(|arr| {
                            arr.iter()
                                .filter_map(Value::as_str)
                                .take(MAX_ACTIONS)
                                .map(|a| a.chars().take(MAX_ACTION_LEN).collect())
                                .collect()
                        })
                        .unwrap_or_default();
                    let actionable =
                        e["actionable"].as_bool().unwrap_or(false) || !actions.is_empty();
                    let protected = secure.is_protected();
                    UiElement {
                        depth: e["depth"].as_u64().unwrap_or(0).min(u32::MAX as u64) as u32,
                        role: e["role"]
                            .as_str()
                            .unwrap_or("AXUnknown")
                            .chars()
                            .take(64)
                            .collect(),
                        label: s(e, "label"),
                        value: if protected { None } else { s(e, "value") },
                        frame: [f(0), f(1), f(2), f(3)],
                        actionable,
                        secure,
                        subrole: e["subrole"]
                            .as_str()
                            .filter(|x| !x.is_empty())
                            .map(|x| x.chars().take(MAX_SUBROLE).collect()),
                        actions,
                        settable: if protected {
                            None
                        } else {
                            e["settable"].as_bool()
                        },
                        focused: e["focused"].as_bool(),
                        selected: e["selected"].as_bool(),
                        url: if protected { None } else { s(e, "url") },
                    }
                })
                .collect();
            Ok(UiTree {
                elements,
                truncated: v["truncated"].as_bool().unwrap_or(true),
            })
        }
    }
}

#[cfg(feature = "input-control")]
pub use input::HelperInput;

#[cfg(feature = "input-control")]
mod input {
    use super::LineHelper;
    use monio_native_core::error::RpcError;
    use monio_native_core::input::{Action, Delivery, InputProvider};
    use serde_json::json;
    use std::path::Path;
    use std::time::Duration;

    /// REAL macOS background input through `monio-input-helper`: AX actions and attributes for element tokens,
    /// events posted to the window's process (`CGEventPostToPid`) for pixels and keys. Never prompts: the helper
    /// reads `AXIsProcessTrusted()` and refuses without the grant.
    pub struct HelperInput(LineHelper);
    impl HelperInput {
        pub fn spawn(path: &Path) -> std::io::Result<Self> {
            LineHelper::spawn(path, "input.act").map(Self)
        }
    }
    impl InputProvider for HelperInput {
        fn name(&self) -> &'static str {
            "ax+cgevent"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn supports_foreground_mode(&self) -> bool {
            true
        }
        fn trusted(&self) -> Option<bool> {
            self.0
                .call("trusted", json!({}), Duration::from_secs(3))
                .ok()
                .and_then(|v| v["trusted"].as_bool())
        }
        fn act(&self, a: &Action) -> Result<Delivery, RpcError> {
            let el = a.element.as_ref().map(|e| {
                json!({"index": e.index, "maxDepth": e.max_depth, "role": e.element.role,
                    "frame": e.element.frame})
            });
            let v = self.0.call(
                "act",
                json!({"op": a.op, "window": a.window_id, "element": el, "point": a.point, "to": a.to,
                    "button": a.button, "count": a.count, "text": a.text, "key": a.key,
                    "modifiers": a.modifiers, "delta": a.delta, "value": a.value,
                    "foregroundAllowed": a.foreground_allowed, "foreground": a.foreground}),
                Duration::from_secs(8),
            )?;
            let s = |k: &str, d: &str| v[k].as_str().unwrap_or(d).chars().take(16).collect();
            Ok(Delivery {
                mode: s("mode", "pid-event"),
                effect: s("effect", "unverifiable"),
            })
        }
    }
}

#[cfg(feature = "display")]
pub use display::HelperDisplay;

#[cfg(feature = "display")]
mod display {
    use super::LineHelper;
    use monio_native_core::display::{DisplayInfo, DisplayProvider, Format, Region, Shot};
    use monio_native_core::error::{ErrorCode, RpcError};
    use serde_json::json;
    use std::path::Path;
    use std::time::Duration;

    /// REAL macOS display screenshots through `monio-display-helper` (ScreenCaptureKit one-shot). The helper reads
    /// `CGPreflightScreenCaptureAccess()` only and answers `consentNeeded` without the grant: it never prompts.
    pub struct HelperDisplay(LineHelper);
    impl HelperDisplay {
        pub fn spawn(path: &Path) -> std::io::Result<Self> {
            LineHelper::spawn(path, "display.capture").map(Self)
        }
        pub fn spawn_v2(path: &Path) -> std::io::Result<crate::display_transport::HelperDisplayV2> {
            crate::display_transport::HelperDisplayV2::spawn(path)
        }
    }
    impl DisplayProvider for HelperDisplay {
        fn name(&self) -> &'static str {
            "screencapturekit"
        }
        fn is_simulated(&self) -> bool {
            false
        }
        fn screen_recording(&self) -> Option<bool> {
            self.0
                .call("trusted", json!({}), Duration::from_secs(3))
                .ok()
                .and_then(|v| v["screenRecording"].as_bool())
        }
        fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
            let v = self.0.call("displays", json!({}), Duration::from_secs(3))?;
            crate::display::parse_helper_displays(&v)
        }
        fn capture(
            &self,
            d: &DisplayInfo,
            r: Region,
            format: Format,
            max_bytes: u64,
        ) -> Result<Shot, RpcError> {
            let v = self.0.call(
                "capture",
                json!({"displayId": d.id, "region": {"x": r.x, "y": r.y, "w": r.w, "h": r.h},
                    "format": format.name(), "maxBytes": max_bytes}),
                Duration::from_secs(10),
            )?;
            let bad = || {
                RpcError::new(
                    ErrorCode::Internal,
                    "display.capture",
                    "helper returned a bad image",
                )
                .reason("backendUnavailable")
            };
            let bytes = v["dataB64"]
                .as_str()
                .and_then(monio_native_core::protocol::unb64)
                .ok_or_else(bad)?;
            Ok(Shot {
                bytes,
                width: v["width"].as_u64().ok_or_else(bad)? as u32,
                height: v["height"].as_u64().ok_or_else(bad)? as u32,
                format,
            })
        }
    }
}
