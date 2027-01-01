//! Group `input-control` (cargo feature `input-control`, needs `ui-tree`): background actions in ONE window approved
//! for the session, by ui-tree element token (AX actions, set value) or by window-relative pixel coordinates (events
//! posted to the window's process: no raise, no real pointer movement). Every result says how it was delivered and
//! whether the effect was observed (`Delivery`, PARITY G5). A provider that could only act by raising the window or
//! moving the real pointer refuses with reason `foregroundRequired` unless the host allowed the foreground fallback
//! (call flag `allowForeground` AND capability `input.control.foreground`).
//!
//! Foreground MODE (`Action::foreground`, call `cursorMode: "foreground"` AND the same capability) is different from
//! that fallback: the provider activates the window, moves the real pointer along an eased path to the point and acts
//! there, and leaves the pointer where it is (hover states stay visible, a screen recorder samples the real pointer).
//! Before every button, wheel or key event it checks that the target window is still the frontmost window under the
//! point (keys: the front window of the frontmost app) and refuses with `targetNotFrontmost` otherwise. Only
//! providers that implement that check say so through [`InputProvider::supports_foreground_mode`].
//! Platform providers implement [`InputProvider`]; [`SyntheticInput`] is SIMULATED.
use crate::error::{ErrorCode, RpcError};
use crate::uitree::UiElement;
use std::collections::HashMap;
use std::sync::Mutex;
use std::sync::atomic::{AtomicBool, Ordering};

pub const OPS: &[&str] = &[
    "click",
    "drag",
    "scroll",
    "type",
    "key",
    "set_value",
    "move",
];
/// Longest text accepted by `type` and `set_value` (characters).
pub const MAX_INPUT_TEXT: usize = 4096;
pub const MODIFIERS: &[&str] = &["cmd", "shift", "alt", "ctrl", "fn"];

/// An element from a snapshot: enough for a provider to find the same element again (pre-order index within the
/// snapshot's depth limit) and to notice that the UI changed (role and frame must still match).
#[derive(Debug, Clone)]
pub struct ElementRef {
    pub index: usize,
    pub max_depth: u32,
    pub element: UiElement,
}

#[derive(Debug, Clone)]
pub struct Action {
    pub op: String,
    /// Native window id (the capture provider's source id).
    pub window_id: String,
    pub element: Option<ElementRef>,
    /// Window-relative point (points from the window's top-left).
    pub point: Option<[f64; 2]>,
    /// Drag end, window-relative.
    pub to: Option<[f64; 2]>,
    /// "left" | "right".
    pub button: String,
    /// 1 or 2 (double click).
    pub count: u32,
    pub text: Option<String>,
    pub key: Option<String>,
    pub modifiers: Vec<String>,
    /// Scroll delta in points (dx, dy).
    pub delta: [f64; 2],
    pub value: Option<String>,
    /// The host allows the foreground fallback for this call (flag AND capability).
    pub foreground_allowed: bool,
    /// Foreground MODE for this call (`cursorMode: "foreground"` AND capability): activate, eased real-pointer
    /// travel, frontmost check before each event, pointer left in place. See the module docs.
    pub foreground: bool,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Delivery {
    /// "ax" (accessibility action or attribute), "pid-event" (events posted to the target process), "foreground"
    /// (window raised, real pointer/keyboard path).
    pub mode: String,
    /// "confirmed" (the provider re-read the effect) | "unverifiable" (delivered, effect not observable).
    pub effect: String,
}

pub trait InputProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// Whether the OS permission for acting is held, read WITHOUT prompting (macOS `AXIsProcessTrusted()`).
    /// None when it cannot be read.
    fn trusted(&self) -> Option<bool>;
    fn act(&self, a: &Action) -> Result<Delivery, RpcError>;
    /// Whether this provider implements foreground MODE (eased real-pointer travel and the frontmost check before
    /// every event). The host refuses `cursorMode: "foreground"` for a provider that does not.
    fn supports_foreground_mode(&self) -> bool {
        false
    }
}

pub fn consent() -> RpcError {
    RpcError::new(
        ErrorCode::ConsentNeeded,
        "input.act",
        "Accessibility is not granted; monio never prompts",
    )
    .reason("accessibilityNotGranted")
    .next("openSettings")
}
pub fn secure_field() -> RpcError {
    RpcError::new(
        ErrorCode::NotAuthorized,
        "input.act",
        "secure text fields are never typed into or set",
    )
    .reason("secureField")
}
pub fn outside_window() -> RpcError {
    RpcError::new(
        ErrorCode::BadRequest,
        "input.act",
        "point is outside the window",
    )
    .reason("outsideWindow")
}
pub fn foreground_required() -> RpcError {
    RpcError::new(
        ErrorCode::NotAuthorized,
        "input.act",
        "only a foreground delivery (raise the window, move the real pointer) would work here",
    )
    .reason("foregroundRequired")
    .next("allowForeground")
}
/// Foreground mode: the target window is not (or no longer) the frontmost window under the point; nothing more was
/// sent. Never retried into whatever window is in front.
pub fn not_frontmost() -> RpcError {
    RpcError::new(
        ErrorCode::Conflict,
        "input.act",
        "the target window is not the frontmost window under the point",
    )
    .reason("targetNotFrontmost")
}
pub fn element_changed() -> RpcError {
    RpcError::new(
        ErrorCode::StaleTarget,
        "input.act",
        "the element changed since the snapshot",
    )
    .reason("staleElementToken")
    .next("ui.snapshot")
}
fn bad(m: &str) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, "input.act", m)
}

fn d(mode: &str, effect: &str) -> Delivery {
    Delivery {
        mode: mode.into(),
        effect: effect.into(),
    }
}

/// SIMULATED input for the synthetic windows A, B, C (frames as in `SyntheticWindows::lab`). Window B stands for an
/// app that ignores background pixel events: pixel actions there need the foreground fallback. Every delivered
/// action is appended to `log` as ``"<window> <op> <detail>"`` so tests can see what landed.
pub struct SyntheticInput {
    pub trusted: AtomicBool,
    pub log: Mutex<Vec<String>>,
    /// Foreground mode: the window that is frontmost under the point after activation. `None`: the target itself.
    /// Set it to another id to simulate a window that covers the target (the action is then refused).
    pub frontmost: Mutex<Option<String>>,
    /// The SIMULATED real pointer (global points). Foreground mode moves it and never puts it back.
    pub pointer: Mutex<Option<[f64; 2]>>,
    frames: HashMap<String, [f64; 4]>,
    values: Mutex<HashMap<(String, String), String>>,
}

impl SyntheticInput {
    pub fn lab() -> Self {
        let f = |x: f64| [x, 100.0, 320.0, 240.0];
        Self {
            trusted: AtomicBool::new(true),
            log: Mutex::new(vec![]),
            frontmost: Mutex::new(None),
            pointer: Mutex::new(None),
            frames: HashMap::from([
                ("A".to_string(), f(80.0)),
                ("B".to_string(), f(440.0)),
                ("C".to_string(), f(800.0)),
            ]),
            values: Mutex::new(HashMap::new()),
        }
    }
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }
    fn record(&self, w: &str, op: &str, detail: String) {
        self.log.lock().unwrap().push(format!("{w} {op} {detail}"));
    }

    /// SIMULATED foreground mode: "activate" the window, check it is frontmost (see `frontmost`), "travel" the
    /// pointer to the global point and act there. The pointer stays at the last point.
    fn act_foreground(&self, a: &Action) -> Result<Delivery, RpcError> {
        let fr = *self.frames.get(&a.window_id).ok_or_else(|| {
            RpcError::new(ErrorCode::StaleTarget, "input.act", "window is gone")
                .next("targets.list")
        })?;
        let w = a.window_id.as_str();
        if let Some(e) = &a.element
            && e.element.secure.is_protected()
            && matches!(a.op.as_str(), "type" | "set_value")
        {
            return Err(secure_field());
        }
        let front = self.frontmost.lock().unwrap().clone();
        if front.as_deref().is_some_and(|f| f != w) {
            return Err(not_frontmost());
        }
        let inside = |p: [f64; 2]| p[0] >= 0.0 && p[1] >= 0.0 && p[0] < fr[2] && p[1] < fr[3];
        let global = |p: [f64; 2]| [fr[0] + p[0], fr[1] + p[1]];
        let point = match (&a.element, a.point) {
            (Some(e), _) => Some([
                e.element.frame[0] + e.element.frame[2] / 2.0,
                e.element.frame[1] + e.element.frame[3] / 2.0,
            ]),
            (None, Some(p)) if inside(p) => Some(global(p)),
            (None, Some(_)) => return Err(outside_window()),
            (None, None) => None,
        };
        let travel = |g: [f64; 2]| {
            *self.pointer.lock().unwrap() = Some(g);
            format!("travel {},{}", g[0], g[1])
        };
        match a.op.as_str() {
            "move" | "click" | "scroll" => {
                let g = point.ok_or_else(|| bad("needs elementToken or x,y"))?;
                let t = travel(g);
                let what = match a.op.as_str() {
                    "click" => format!(" {} x{}", a.button, a.count),
                    "scroll" => format!(" by {},{}", a.delta[0], a.delta[1]),
                    _ => String::new(),
                };
                self.record(w, &a.op, format!("foreground-mode {t}{what}"));
            }
            "drag" => {
                let p = point.ok_or_else(|| bad("drag needs x,y"))?;
                let q = a.to.ok_or_else(|| bad("drag needs toX,toY"))?;
                if !inside(q) {
                    return Err(outside_window());
                }
                let t = travel(p);
                let q = global(q);
                *self.pointer.lock().unwrap() = Some(q);
                self.record(
                    w,
                    "drag",
                    format!("foreground-mode {t} to {},{}", q[0], q[1]),
                );
            }
            "type" | "key" | "set_value" => {
                self.record(w, &a.op, "foreground-mode keys".to_string());
            }
            _ => return Err(bad("unknown op")),
        }
        Ok(d("foreground", "unverifiable"))
    }
}

impl InputProvider for SyntheticInput {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn trusted(&self) -> Option<bool> {
        Some(self.trusted.load(Ordering::SeqCst))
    }
    fn supports_foreground_mode(&self) -> bool {
        true
    }
    fn act(&self, a: &Action) -> Result<Delivery, RpcError> {
        if !self.trusted.load(Ordering::SeqCst) {
            return Err(consent());
        }
        if a.foreground {
            return self.act_foreground(a);
        }
        if a.op == "move" {
            return Err(bad("move needs cursorMode virtual or foreground"));
        }
        let fr = *self.frames.get(&a.window_id).ok_or_else(|| {
            RpcError::new(ErrorCode::StaleTarget, "input.act", "window is gone")
                .next("targets.list")
        })?;
        let w = a.window_id.as_str();
        if let Some(e) = &a.element
            && e.element.secure.is_protected()
            && matches!(a.op.as_str(), "type" | "set_value")
        {
            return Err(secure_field());
        }
        let inside = |p: [f64; 2]| p[0] >= 0.0 && p[1] >= 0.0 && p[0] < fr[2] && p[1] < fr[3];
        // Pixel delivery (also the fallback for an element without a suitable AX action: its centre).
        let pixel = |p: [f64; 2], what: String| -> Result<Delivery, RpcError> {
            if !inside(p) {
                return Err(outside_window());
            }
            if w == "B" {
                if !a.foreground_allowed {
                    return Err(foreground_required());
                }
                self.record(w, &a.op, format!("foreground {what} at {},{}", p[0], p[1]));
                return Ok(d("foreground", "unverifiable"));
            }
            self.record(w, &a.op, format!("{what} at {},{}", p[0], p[1]));
            Ok(d("pid-event", "unverifiable"))
        };
        let centre = |e: &UiElement| {
            [
                e.frame[0] + e.frame[2] / 2.0 - fr[0],
                e.frame[1] + e.frame[3] / 2.0 - fr[1],
            ]
        };
        let field = |e: &UiElement| (w.to_string(), e.label.clone().unwrap_or_default());
        match a.op.as_str() {
            "click" => match (&a.element, a.point) {
                (Some(e), _)
                    if e.element.role == "AXButton" && a.button == "left" && a.count == 1 =>
                {
                    self.record(
                        w,
                        "click",
                        format!("press {}", e.element.label.clone().unwrap_or_default()),
                    );
                    Ok(d("ax", "unverifiable"))
                }
                (Some(e), _) => pixel(centre(&e.element), format!("{} x{}", a.button, a.count)),
                (None, Some(p)) => pixel(p, format!("{} x{}", a.button, a.count)),
                (None, None) => Err(bad("click needs elementToken or x,y")),
            },
            "scroll" => {
                let p = match (&a.element, a.point) {
                    (Some(e), _) => centre(&e.element),
                    (None, Some(p)) => p,
                    _ => return Err(bad("scroll needs elementToken or x,y")),
                };
                pixel(p, format!("by {},{}", a.delta[0], a.delta[1]))
            }
            "drag" => {
                let (p, q) = (
                    a.point.ok_or_else(|| bad("drag needs x,y"))?,
                    a.to.ok_or_else(|| bad("drag needs toX,toY"))?,
                );
                if !inside(q) {
                    return Err(outside_window());
                }
                pixel(p, format!("to {},{}", q[0], q[1]))
            }
            "type" => {
                let text = a.text.clone().unwrap_or_default();
                match &a.element {
                    Some(e) if e.element.role == "AXTextField" => {
                        let mut v = self.values.lock().unwrap();
                        let cur = v.entry(field(&e.element)).or_default();
                        cur.push_str(&text);
                        self.record(
                            w,
                            "type",
                            format!(
                                "{:?} into {}",
                                text,
                                e.element.label.clone().unwrap_or_default()
                            ),
                        );
                        Ok(d("pid-event", "confirmed"))
                    }
                    Some(_) => Err(bad("element is not a text field")),
                    None => {
                        self.record(w, "type", format!("{text:?} into focused"));
                        Ok(d("pid-event", "unverifiable"))
                    }
                }
            }
            "set_value" => {
                let e = a
                    .element
                    .as_ref()
                    .ok_or_else(|| bad("set_value needs elementToken"))?;
                if e.element.role != "AXTextField" {
                    return Err(bad("element has no settable value"));
                }
                let value = a.value.clone().unwrap_or_default();
                self.values
                    .lock()
                    .unwrap()
                    .insert(field(&e.element), value.clone());
                self.record(
                    w,
                    "set_value",
                    format!(
                        "{value:?} on {}",
                        e.element.label.clone().unwrap_or_default()
                    ),
                );
                Ok(d("ax", "confirmed"))
            }
            "key" => {
                let k = a.key.clone().unwrap_or_default();
                self.record(
                    w,
                    "key",
                    format!(
                        "{}{k}",
                        a.modifiers
                            .iter()
                            .map(|m| format!("{m}+"))
                            .collect::<String>()
                    ),
                );
                Ok(d("pid-event", "unverifiable"))
            }
            _ => Err(bad("unknown op")),
        }
    }
}
