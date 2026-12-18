//! Group `window` (cargo feature `window`): the desktop's window list with pid, native window id, on-screen flag and
//! geometry. Read-only. Titles are sensitive: the host shows a title only for a window approved for the session
//! (same rule as `targets.list`). Platform providers implement [`WindowProvider`]; [`SyntheticWindows`] is SIMULATED.
use crate::error::RpcError;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq)]
pub struct WindowInfo {
    /// Native window id as a string (macOS CGWindowID; the same id the capture provider uses for that window).
    pub id: String,
    pub pid: i32,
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
        let w = |id: &str, pid, app: &str, title: &str, on: bool, x: f64| WindowInfo {
            id: id.into(),
            pid,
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
