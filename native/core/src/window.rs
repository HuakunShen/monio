//! Group `window` (cargo feature `window`): desktop window listing (`window.list`, read-only) and window/app
//! management (`window.manage`: focus/raise, frame geometry, app launch/kill). Titles are sensitive: the host
//! shows a title only for a window approved for the session (same rule as `targets.list`). Platform providers
//! implement [`WindowProvider`] and [`WindowManageProvider`]; [`SyntheticWindows`] and [`SyntheticWindowManage`]
//! are SIMULATED.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex};

#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    /// Native window id as a string (macOS CGWindowID; the same id the capture provider uses for that window).
    pub id: String,
    pub pid: i32,
    /// Opaque OS process start-time token (e.g. macOS `sec.usec` from `proc_pidinfo`) to detect PID reuse.
    pub proc_start_time: Option<String>,
    pub app: String,
    /// Provider-side title; the host strips it unless the window is approved for the session.
    pub title: String,
    pub on_screen: bool,
    /// x, y, width, height in global display points (top-left origin).
    pub frame: [f64; 4],
}

pub trait WindowProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Every normal (layer 0) window, on screen or not. Must never prompt for a permission.
    fn windows(&self) -> Result<Vec<WindowInfo>, RpcError>;
}

/// SIMULATED window list. `lab()` mirrors `SyntheticProvider::lab()` (ids A, B, C) plus `D`, an off-screen window
/// that is not a capture target (so it can never be approved and never shows a title).
pub struct SyntheticWindows {
    pub windows: Mutex<Vec<WindowInfo>>,
}

impl SyntheticWindows {
    pub fn lab() -> Self {
        let w = |id: &str, pid: i32, app: &str, title: &str, on: bool, x: f64| WindowInfo {
            id: id.into(),
            pid,
            proc_start_time: Some(format!("1700000000.{pid:06}")),
            app: app.into(),
            title: title.into(),
            on_screen: on,
            frame: [x, 100.0, 320.0, 240.0],
        };
        Self {
            windows: Mutex::new(vec![
                w("A", 4101, "FixtureOne", "Window A", true, 80.0),
                w("B", 4101, "FixtureOne", "Window B", true, 440.0),
                w("C", 4102, "FixtureTwo", "Window C", true, 800.0),
                w("D", 4103, "FixtureHidden", "Secret D", false, -4000.0),
            ]),
        }
    }
}

impl WindowProvider for SyntheticWindows {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn windows(&self) -> Result<Vec<WindowInfo>, RpcError> {
        Ok(self.windows.lock().unwrap().clone())
    }
}

/// Global display-point rectangle for `window.manage` `setFrame`.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize)]
pub struct WindowFrame {
    pub x: f64,
    pub y: f64,
    pub w: f64,
    pub h: f64,
}

impl WindowFrame {
    /// Validates that coordinates are finite and width/height are strictly positive.
    pub fn validate(&self) -> Result<(), RpcError> {
        if !self.x.is_finite()
            || !self.y.is_finite()
            || !self.w.is_finite()
            || !self.h.is_finite()
            || self.w <= 0.0
            || self.h <= 0.0
        {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                "window.manage",
                "frame must have finite x, y and w > 0, h > 0",
            )
            .reason("badParams"));
        }
        Ok(())
    }
}

/// Operations supported by [`WindowManageProvider`] (`window.manage`).
#[derive(Debug, Clone, PartialEq)]
pub enum WindowManageOp {
    Focus {
        window_id: Option<String>,
        pid: Option<i32>,
    },
    SetFrame {
        window_id: String,
        pid: Option<i32>,
        frame: WindowFrame,
    },
    LaunchApp {
        bundle_id: Option<String>,
        app_path: Option<String>,
    },
    KillApp {
        pid: Option<i32>,
        bundle_id: Option<String>,
        force: bool,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WindowManageResult {
    pub op: String,
    pub ok: bool,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub window_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub bundle_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frame: Option<WindowFrame>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub launched: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub terminated: Option<bool>,
}

pub trait WindowManageProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Read-only Accessibility trust state when the provider can report it. Must never prompt.
    fn trusted(&self) -> Option<bool> {
        None
    }
    fn manage(&self, op: &WindowManageOp) -> Result<WindowManageResult, RpcError>;
}

/// SIMULATED window/app management provider backed by [`SyntheticWindows`].
pub struct SyntheticWindowManage {
    windows: Arc<SyntheticWindows>,
    apps: Mutex<HashMap<i32, String>>,
    focused_window: Mutex<Option<String>>,
    approved_windows: Mutex<Option<HashSet<String>>>,
    next_pid: AtomicI32,
}

impl SyntheticWindowManage {
    pub fn lab() -> Self {
        Self::with_windows(Arc::new(SyntheticWindows::lab()))
    }

    pub fn with_windows(windows: Arc<SyntheticWindows>) -> Self {
        let apps = HashMap::from([
            (4101, "com.monio.fixtureone".to_string()),
            (4102, "com.monio.fixturetwo".to_string()),
            (4103, "com.monio.fixturehidden".to_string()),
        ]);
        Self {
            windows,
            apps: Mutex::new(apps),
            focused_window: Mutex::new(None),
            approved_windows: Mutex::new(None),
            next_pid: AtomicI32::new(5001),
        }
    }

    /// Optional provider-local window allowlist for standalone tests (the host checks session approvals separately).
    pub fn with_approved(self, ids: impl IntoIterator<Item = String>) -> Self {
        *self.approved_windows.lock().unwrap() = Some(ids.into_iter().collect());
        self
    }

    pub fn focused_window(&self) -> Option<String> {
        self.focused_window.lock().unwrap().clone()
    }

    fn check_window_approved(&self, window_id: &str) -> Result<(), RpcError> {
        if let Some(allowed) = &*self.approved_windows.lock().unwrap()
            && !allowed.contains(window_id)
        {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                "window.manage",
                "window not approved",
            )
            .reason("targetNotApproved")
            .next("targets.pick"));
        }
        Ok(())
    }
}

impl WindowManageProvider for SyntheticWindowManage {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn trusted(&self) -> Option<bool> {
        Some(true)
    }
    fn manage(&self, op: &WindowManageOp) -> Result<WindowManageResult, RpcError> {
        match op {
            WindowManageOp::Focus { window_id, pid } => {
                if let Some(wid) = window_id {
                    let wins = self.windows.windows.lock().unwrap();
                    let w = wins.iter().find(|w| w.id == *wid).ok_or_else(|| {
                        RpcError::new(ErrorCode::NotFound, "window.manage", "window not found")
                            .reason("targetNotFound")
                            .next("window.list")
                    })?;
                    if let Some(p) = pid
                        && w.pid != *p
                    {
                        return Err(RpcError::new(
                            ErrorCode::NotFound,
                            "window.manage",
                            "window does not belong to pid",
                        )
                        .reason("targetNotFound"));
                    }
                    let resolved_pid = w.pid;
                    drop(wins);
                    self.check_window_approved(wid)?;
                    *self.focused_window.lock().unwrap() = Some(wid.clone());
                    let bundle_id = self.apps.lock().unwrap().get(&resolved_pid).cloned();
                    Ok(WindowManageResult {
                        op: "focus".into(),
                        ok: true,
                        window_id: Some(wid.clone()),
                        pid: Some(resolved_pid),
                        bundle_id,
                        frame: None,
                        launched: None,
                        terminated: None,
                    })
                } else if let Some(p) = pid {
                    if *p <= 0 {
                        return Err(RpcError::new(
                            ErrorCode::BadRequest,
                            "window.manage",
                            "pid must be a positive integer",
                        )
                        .reason("badParams"));
                    }
                    let bundle_id = self.apps.lock().unwrap().get(p).cloned();
                    let has_win = self
                        .windows
                        .windows
                        .lock()
                        .unwrap()
                        .iter()
                        .any(|w| w.pid == *p);
                    if bundle_id.is_none() && !has_win {
                        return Err(RpcError::new(
                            ErrorCode::NotFound,
                            "window.manage",
                            "process not found",
                        )
                        .reason("targetNotFound"));
                    }
                    Ok(WindowManageResult {
                        op: "focus".into(),
                        ok: true,
                        window_id: None,
                        pid: Some(*p),
                        bundle_id,
                        frame: None,
                        launched: None,
                        terminated: None,
                    })
                } else {
                    Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "window.manage",
                        "focus requires windowId or pid",
                    )
                    .reason("badParams"))
                }
            }
            WindowManageOp::SetFrame {
                window_id,
                pid,
                frame,
            } => {
                frame.validate()?;
                let mut wins = self.windows.windows.lock().unwrap();
                let w = wins
                    .iter_mut()
                    .find(|w| w.id == *window_id)
                    .ok_or_else(|| {
                        RpcError::new(ErrorCode::NotFound, "window.manage", "window not found")
                            .reason("targetNotFound")
                            .next("window.list")
                    })?;
                if let Some(p) = pid
                    && w.pid != *p
                {
                    return Err(RpcError::new(
                        ErrorCode::NotFound,
                        "window.manage",
                        "window does not belong to pid",
                    )
                    .reason("targetNotFound"));
                }
                self.check_window_approved(window_id)?;
                w.frame = [frame.x, frame.y, frame.w, frame.h];
                let resolved_pid = w.pid;
                drop(wins);
                let bundle_id = self.apps.lock().unwrap().get(&resolved_pid).cloned();
                Ok(WindowManageResult {
                    op: "setFrame".into(),
                    ok: true,
                    window_id: Some(window_id.clone()),
                    pid: Some(resolved_pid),
                    bundle_id,
                    frame: Some(*frame),
                    launched: None,
                    terminated: None,
                })
            }
            WindowManageOp::LaunchApp {
                bundle_id,
                app_path,
            } => {
                let b = bundle_id.as_deref().filter(|s| !s.trim().is_empty());
                let p = app_path.as_deref().filter(|s| !s.trim().is_empty());
                if b.is_none() && p.is_none() {
                    return Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "window.manage",
                        "launchApp requires bundleId or appPath",
                    )
                    .reason("badParams"));
                }
                if p.is_some_and(|s| s.contains("Missing"))
                    || b.is_some_and(|s| s.contains("missing"))
                {
                    return Err(RpcError::new(
                        ErrorCode::NotFound,
                        "window.manage",
                        "application not found",
                    )
                    .reason("targetNotFound"));
                }
                let pid = self.next_pid.fetch_add(1, Ordering::SeqCst);
                let bid = b
                    .map(String::from)
                    .unwrap_or_else(|| format!("com.monio.launched.{pid}"));
                self.apps.lock().unwrap().insert(pid, bid.clone());
                Ok(WindowManageResult {
                    op: "launchApp".into(),
                    ok: true,
                    window_id: None,
                    pid: Some(pid),
                    bundle_id: Some(bid),
                    frame: None,
                    launched: Some(true),
                    terminated: None,
                })
            }
            WindowManageOp::KillApp {
                pid,
                bundle_id,
                force: _,
            } => {
                let b = bundle_id.as_deref().filter(|s| !s.trim().is_empty());
                if pid.is_none() && b.is_none() {
                    return Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "window.manage",
                        "killApp requires pid or bundleId",
                    )
                    .reason("badParams"));
                }
                let mut apps = self.apps.lock().unwrap();
                let target_pid = if let Some(p) = pid {
                    if *p <= 0 {
                        return Err(RpcError::new(
                            ErrorCode::BadRequest,
                            "window.manage",
                            "pid must be a positive integer",
                        )
                        .reason("badParams"));
                    }
                    if !apps.contains_key(p)
                        && !self
                            .windows
                            .windows
                            .lock()
                            .unwrap()
                            .iter()
                            .any(|w| w.pid == *p)
                    {
                        return Err(RpcError::new(
                            ErrorCode::NotFound,
                            "window.manage",
                            "process not found",
                        )
                        .reason("targetNotFound"));
                    }
                    if let Some(expected_bid) = b
                        && apps.get(p).map(String::as_str) != Some(expected_bid)
                    {
                        return Err(RpcError::new(
                            ErrorCode::NotFound,
                            "window.manage",
                            "pid does not match bundleId",
                        )
                        .reason("targetNotFound"));
                    }
                    *p
                } else {
                    let bid = b.unwrap();
                    apps.iter()
                        .find(|(_, v)| v.as_str() == bid)
                        .map(|(k, _)| *k)
                        .ok_or_else(|| {
                            RpcError::new(
                                ErrorCode::NotFound,
                                "window.manage",
                                "application not running",
                            )
                            .reason("targetNotFound")
                        })?
                };
                let resolved_bid = apps.remove(&target_pid).or_else(|| b.map(String::from));
                drop(apps);
                self.windows
                    .windows
                    .lock()
                    .unwrap()
                    .retain(|w| w.pid != target_pid);
                Ok(WindowManageResult {
                    op: "killApp".into(),
                    ok: true,
                    window_id: None,
                    pid: Some(target_pid),
                    bundle_id: resolved_bid,
                    frame: None,
                    launched: None,
                    terminated: Some(true),
                })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn set_frame_validates_dimensions_and_updates_window() {
        let wins = Arc::new(SyntheticWindows::lab());
        let mgr = SyntheticWindowManage::with_windows(wins.clone()).with_approved(["A".into()]);
        let bad = mgr
            .manage(&WindowManageOp::SetFrame {
                window_id: "A".into(),
                pid: None,
                frame: WindowFrame {
                    x: 0.0,
                    y: 0.0,
                    w: 0.0,
                    h: 100.0,
                },
            })
            .unwrap_err();
        assert_eq!(bad.code, ErrorCode::BadRequest);
        assert_eq!(bad.reason.as_deref(), Some("badParams"));

        let unapproved = mgr
            .manage(&WindowManageOp::SetFrame {
                window_id: "B".into(),
                pid: None,
                frame: WindowFrame {
                    x: 10.0,
                    y: 20.0,
                    w: 300.0,
                    h: 200.0,
                },
            })
            .unwrap_err();
        assert_eq!(unapproved.code, ErrorCode::NotAuthorized);

        let missing = mgr
            .manage(&WindowManageOp::SetFrame {
                window_id: "NOPE".into(),
                pid: None,
                frame: WindowFrame {
                    x: 10.0,
                    y: 20.0,
                    w: 300.0,
                    h: 200.0,
                },
            })
            .unwrap_err();
        assert_eq!(missing.code, ErrorCode::NotFound);

        let ok = mgr
            .manage(&WindowManageOp::SetFrame {
                window_id: "A".into(),
                pid: None,
                frame: WindowFrame {
                    x: 50.0,
                    y: 60.0,
                    w: 640.0,
                    h: 480.0,
                },
            })
            .unwrap();
        assert_eq!(ok.pid, Some(4101));
        assert_eq!(wins.windows().unwrap()[0].frame, [50.0, 60.0, 640.0, 480.0]);
    }

    #[test]
    fn focus_launch_and_kill_work_and_validate() {
        let mgr = SyntheticWindowManage::lab().with_approved(["A".into()]);
        let f = mgr
            .manage(&WindowManageOp::Focus {
                window_id: Some("A".into()),
                pid: None,
            })
            .unwrap();
        assert_eq!(f.pid, Some(4101));
        assert_eq!(mgr.focused_window().as_deref(), Some("A"));

        let unapproved = mgr
            .manage(&WindowManageOp::Focus {
                window_id: Some("C".into()),
                pid: None,
            })
            .unwrap_err();
        assert_eq!(unapproved.code, ErrorCode::NotAuthorized);

        let launched = mgr
            .manage(&WindowManageOp::LaunchApp {
                bundle_id: Some("com.example.App".into()),
                app_path: None,
            })
            .unwrap();
        assert_eq!(launched.launched, Some(true));
        let pid = launched.pid.unwrap();

        let killed = mgr
            .manage(&WindowManageOp::KillApp {
                pid: Some(pid),
                bundle_id: None,
                force: true,
            })
            .unwrap();
        assert_eq!(killed.terminated, Some(true));

        let gone = mgr
            .manage(&WindowManageOp::KillApp {
                pid: Some(pid),
                bundle_id: None,
                force: false,
            })
            .unwrap_err();
        assert_eq!(gone.code, ErrorCode::NotFound);
    }
}
