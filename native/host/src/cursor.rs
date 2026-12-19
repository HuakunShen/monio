//! Group `cursor` host side (G8 Agent Cursor Overlay): tracks exclusive session ownership while
//! visible (`busy` + `alreadyActive`), auto-hides on session stop or host shutdown, and dispatches
//! `cursor.show`, `cursor.move`, `cursor.click`, `cursor.hide`, `cursor.state` (as well as
//! best-effort automatic cursor animation during `input.act`).
use crate::line_helper::LineHelper;
use monio_native_core::cursor::{
    CursorAppearance, CursorProvider, CursorState, CursorStyle, validate_coord,
};
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

/// REAL macOS AppKit agent cursor overlay backed lazily by `monio-cursor-helper`.
/// Never spawns the AppKit helper process until a visible command (`show`/`move`/`click`/`appearance`) runs.
pub struct HelperCursor {
    helper_path: PathBuf,
    helper: Mutex<Option<LineHelper>>,
    timeout: Duration,
}

impl HelperCursor {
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

    fn call_loaded(&self, stage: &'static str, cmd: &str, args: Value) -> Result<Value, RpcError> {
        let mut guard = self.helper.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            let h = LineHelper::spawn(&self.helper_path, "cursor").map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to spawn cursor helper: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            *guard = Some(h);
        }
        let res = guard
            .as_ref()
            .expect("cursor helper initialized")
            .call(cmd, args, self.timeout);
        match res {
            Ok(v) => Ok(v),
            Err(err) => {
                if err.reason.as_deref() == Some("backendUnavailable") {
                    *guard = None;
                }
                let mut err = err;
                err.stage = stage.into();
                Err(err)
            }
        }
    }

    fn call_if_running(
        &self,
        stage: &'static str,
        cmd: &str,
        args: Value,
    ) -> Result<Option<Value>, RpcError> {
        let mut guard = self.helper.lock().unwrap_or_else(|p| p.into_inner());
        let Some(h) = guard.as_ref() else {
            return Ok(None);
        };
        match h.call(cmd, args, self.timeout) {
            Ok(v) => Ok(Some(v)),
            Err(err) => {
                if err.reason.as_deref() == Some("backendUnavailable") {
                    *guard = None;
                    return Ok(None);
                }
                let mut err = err;
                err.stage = stage.into();
                Err(err)
            }
        }
    }
}

fn hidden_native_state() -> CursorState {
    CursorState {
        visible: false,
        x: 0.0,
        y: 0.0,
        style: CursorStyle::default(),
        appearance: CursorAppearance::default(),
        click_count: 0,
        owner_session: None,
        simulated: false,
    }
}

fn parse_cursor_state(v: &Value, stage: &str) -> Result<CursorState, RpcError> {
    let visible = v
        .get("visible")
        .and_then(Value::as_bool)
        .ok_or_else(|| bad_params(stage, "missing `visible` in cursor helper reply"))?;
    let x = v.get("x").and_then(Value::as_f64).unwrap_or(0.0);
    let y = v.get("y").and_then(Value::as_f64).unwrap_or(0.0);
    let style = match v.get("style").and_then(Value::as_str) {
        Some(s) => CursorStyle::parse(s).unwrap_or_default(),
        None => CursorStyle::default(),
    };
    let appearance: CursorAppearance = v
        .get("appearance")
        .filter(|a| a.is_object())
        .and_then(|a| serde_json::from_value(a.clone()).ok())
        .unwrap_or_default();
    let click_count = v.get("clickCount").and_then(Value::as_u64).unwrap_or(0);
    Ok(CursorState {
        visible,
        x,
        y,
        style,
        appearance,
        click_count,
        owner_session: None,
        simulated: false,
    })
}

impl CursorProvider for HelperCursor {
    fn is_simulated(&self) -> bool {
        false
    }

    fn name(&self) -> &'static str {
        "appkit-overlay"
    }

    fn show(
        &self,
        x: f64,
        y: f64,
        style: Option<CursorStyle>,
        appearance: Option<CursorAppearance>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.show";
        validate_coord(x, "x", STAGE)?;
        validate_coord(y, "y", STAGE)?;
        if let Some(ref app) = appearance {
            app.validate().map_err(|mut e| {
                e.stage = STAGE.into();
                e
            })?;
        }
        let v = self.call_loaded(
            STAGE,
            "show",
            json!({
                "x": x,
                "y": y,
                "style": style.map(CursorStyle::as_str),
                "appearance": appearance,
            }),
        )?;
        parse_cursor_state(&v, STAGE)
    }

    fn move_to(
        &self,
        x: f64,
        y: f64,
        duration_ms: Option<u64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.move";
        validate_coord(x, "x", STAGE)?;
        validate_coord(y, "y", STAGE)?;
        let v = self.call_loaded(
            STAGE,
            "move",
            json!({
                "x": x,
                "y": y,
                "durationMs": duration_ms,
                "style": style.map(CursorStyle::as_str),
            }),
        )?;
        parse_cursor_state(&v, STAGE)
    }

    fn click(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.click";
        if let (Some(nx), Some(ny)) = (x, y) {
            validate_coord(nx, "x", STAGE)?;
            validate_coord(ny, "y", STAGE)?;
        } else if x.is_some() || y.is_some() {
            return Err(bad_params(
                STAGE,
                "`x` and `y` must both be provided or both omitted",
            ));
        }
        let v = self.call_loaded(
            STAGE,
            "click",
            json!({
                "x": x,
                "y": y,
                "style": style.map(CursorStyle::as_str),
            }),
        )?;
        parse_cursor_state(&v, STAGE)
    }

    fn hide(&self) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.hide";
        match self.call_if_running(STAGE, "hide", json!({}))? {
            Some(v) => parse_cursor_state(&v, STAGE),
            None => Ok(hidden_native_state()),
        }
    }

    fn state(&self) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.state";
        match self.call_if_running(STAGE, "state", json!({}))? {
            Some(v) => parse_cursor_state(&v, STAGE),
            None => Ok(hidden_native_state()),
        }
    }

    fn set_appearance(&self, appearance: CursorAppearance) -> Result<(), RpcError> {
        const STAGE: &str = "cursor.appearance";
        appearance.validate().map_err(|mut e| {
            e.stage = STAGE.into();
            e
        })?;
        let _ = self.call_loaded(STAGE, "appearance", json!({ "appearance": appearance }))?;
        Ok(())
    }
}

pub struct CursorHost {
    provider: Option<Arc<dyn CursorProvider>>,
    owner: Mutex<Option<String>>,
    auto_cursor: bool,
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}

impl CursorHost {
    pub fn new(provider: Option<Arc<dyn CursorProvider>>) -> Self {
        Self::new_with_auto(provider, false)
    }

    pub fn new_with_auto(provider: Option<Arc<dyn CursorProvider>>, auto_cursor: bool) -> Self {
        Self {
            provider,
            owner: Mutex::new(None),
            auto_cursor,
        }
    }

    pub fn is_ready(&self) -> bool {
        self.provider.is_some()
    }

    pub fn available(&self) -> bool {
        self.is_ready()
    }

    pub fn owner_session(&self) -> Option<String> {
        self.owner.lock().unwrap_or_else(|p| p.into_inner()).clone()
    }

    pub fn describe(&self, v: &mut Value) {
        if let Some(p) = &self.provider {
            v["provider"] = json!(p.name());
            v["simulated"] = json!(p.is_simulated());
        }
        v["detail"] =
            json!("click-through agent cursor overlay; owned by one session while visible");
    }

    fn provider(&self, stage: &str) -> Result<&Arc<dyn CursorProvider>, RpcError> {
        self.provider.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "no cursor provider in this host",
            )
            .reason("backendUnavailable")
        })
    }

    fn check_owner(owner: &Option<String>, session_id: &str, stage: &str) -> Result<(), RpcError> {
        if let Some(cur) = owner.as_deref()
            && cur != session_id
        {
            return Err(RpcError::new(
                ErrorCode::Busy,
                stage,
                "agent cursor is already active in another session",
            )
            .reason("alreadyActive"));
        }
        Ok(())
    }

    pub fn cursor_show(
        &self,
        session_id: &str,
        x: f64,
        y: f64,
        style: Option<CursorStyle>,
        appearance: Option<CursorAppearance>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.show";
        let prov = self.provider(STAGE)?;
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        Self::check_owner(&owner, session_id, STAGE)?;
        let mut st = prov.show(x, y, style, appearance)?;
        if st.visible {
            *owner = Some(session_id.to_string());
            st.owner_session = Some(session_id.to_string());
        } else {
            *owner = None;
            st.owner_session = None;
        }
        Ok(st)
    }

    pub fn cursor_move(
        &self,
        session_id: &str,
        x: f64,
        y: f64,
        duration_ms: Option<u64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.move";
        let prov = self.provider(STAGE)?;
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        Self::check_owner(&owner, session_id, STAGE)?;
        let mut st = prov.move_to(x, y, duration_ms, style)?;
        if st.visible {
            *owner = Some(session_id.to_string());
            st.owner_session = Some(session_id.to_string());
        } else {
            *owner = None;
            st.owner_session = None;
        }
        Ok(st)
    }

    pub fn cursor_click(
        &self,
        session_id: &str,
        x: Option<f64>,
        y: Option<f64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.click";
        let prov = self.provider(STAGE)?;
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        Self::check_owner(&owner, session_id, STAGE)?;
        let mut st = prov.click(x, y, style)?;
        if st.visible {
            *owner = Some(session_id.to_string());
            st.owner_session = Some(session_id.to_string());
        } else {
            *owner = None;
            st.owner_session = None;
        }
        Ok(st)
    }

    pub fn cursor_hide(&self, session_id: &str) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.hide";
        let prov = self.provider(STAGE)?;
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        Self::check_owner(&owner, session_id, STAGE)?;
        let mut st = prov.hide()?;
        *owner = None;
        st.owner_session = None;
        Ok(st)
    }

    pub fn cursor_state(&self) -> Result<CursorState, RpcError> {
        const STAGE: &str = "cursor.state";
        let prov = self.provider(STAGE)?;
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        let mut st = prov.state()?;
        if !st.visible {
            *owner = None;
            st.owner_session = None;
        } else {
            st.owner_session = owner.clone();
        }
        Ok(st)
    }

    /// Hide the cursor automatically when its owning session stops, expires, or disconnects.
    pub fn on_session_end(&self, session_id: &str) {
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        if owner.as_deref() == Some(session_id) {
            *owner = None;
            if let Some(prov) = &self.provider {
                let _ = prov.hide();
            }
        }
    }

    /// Hide any active cursor on host shutdown.
    pub fn shutdown(&self) {
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        if owner.take().is_some()
            && let Some(prov) = &self.provider
        {
            let _ = prov.hide();
        }
    }

    /// Force-hide any active cursor overlay host-wide (called when a consent dialog opens).
    pub(crate) fn force_hide_all(&self) {
        self.shutdown();
    }

    /// Best-effort automatic visual cursor update during `input.act` (computer use).
    /// Respects another session's active lock and never fails the caller's input action.
    pub fn auto_show_for_input(
        &self,
        session_id: &str,
        op: &str,
        x: f64,
        y: f64,
        to: Option<(f64, f64)>,
    ) {
        if !self.auto_cursor || !x.is_finite() || !y.is_finite() {
            return;
        }
        let Some(prov) = &self.provider else {
            return;
        };
        let mut owner = self.owner.lock().unwrap_or_else(|p| p.into_inner());
        if let Some(cur) = owner.as_deref()
            && cur != session_id
        {
            return;
        }
        let (color, label) = match op {
            "click" => ("7EAFFF", "Clicking"),
            "drag" => ("7EAFFF", "Dragging"),
            "scroll" => ("35C7C7", "Scrolling"),
            "type" | "set_value" | "key" => ("B58AFF", "Typing"),
            _ => ("FF7246", "Working"),
        };
        let _ = prov.set_appearance(CursorAppearance {
            color: Some(color.into()),
            label: Some(label.into()),
            glyph: None,
            animation: None,
        });
        let st = match op {
            "click" => prov.click(Some(x), Some(y), None),
            "drag" => {
                let first = prov.move_to(x, y, None, None);
                if let Some((tx, ty)) = to
                    && tx.is_finite()
                    && ty.is_finite()
                {
                    prov.move_to(tx, ty, None, None)
                } else {
                    first
                }
            }
            _ => prov.move_to(x, y, None, None),
        };
        if let Ok(state) = st
            && state.visible
        {
            *owner = Some(session_id.to_string());
        }
    }

    /// Dispatch a cursor group RPC (`cursor.show`, `cursor.move`, `cursor.click`, `cursor.hide`, `cursor.state`).
    pub fn dispatch(
        &self,
        session_id: &str,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        match method {
            "cursor.show" => {
                let x = req_f64(params, "x", method)?;
                let y = req_f64(params, "y", method)?;
                let style = opt_style(params, method)?;
                let appearance = opt_appearance(params, method)?;
                let st = self.cursor_show(session_id, x, y, style, appearance)?;
                Ok(serde_json::to_value(st).unwrap())
            }
            "cursor.move" => {
                let x = req_f64(params, "x", method)?;
                let y = req_f64(params, "y", method)?;
                let duration_ms = opt_u64(params, "durationMs", method)?;
                let style = opt_style(params, method)?;
                let st = self.cursor_move(session_id, x, y, duration_ms, style)?;
                Ok(serde_json::to_value(st).unwrap())
            }
            "cursor.click" => {
                let (x, y) = opt_point(params, method)?;
                let style = opt_style(params, method)?;
                let st = self.cursor_click(session_id, x, y, style)?;
                Ok(serde_json::to_value(st).unwrap())
            }
            "cursor.hide" => {
                let st = self.cursor_hide(session_id)?;
                Ok(serde_json::to_value(st).unwrap())
            }
            "cursor.state" => {
                let st = self.cursor_state()?;
                Ok(serde_json::to_value(st).unwrap())
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown cursor method",
            )),
        }
    }
}

fn req_f64(p: &Value, key: &str, stage: &str) -> Result<f64, RpcError> {
    let n = p
        .get(key)
        .and_then(Value::as_f64)
        .ok_or_else(|| bad_params(stage, format!("missing or invalid number `{key}`")))?;
    validate_coord(n, key, stage)
}

fn opt_point(p: &Value, stage: &str) -> Result<(Option<f64>, Option<f64>), RpcError> {
    let vx = p.get("x").filter(|v| !v.is_null());
    let vy = p.get("y").filter(|v| !v.is_null());
    match (vx, vy) {
        (None, None) => Ok((None, None)),
        (Some(xv), Some(yv)) => {
            let x = xv
                .as_f64()
                .ok_or_else(|| bad_params(stage, "`x` must be a number"))?;
            let y = yv
                .as_f64()
                .ok_or_else(|| bad_params(stage, "`y` must be a number"))?;
            validate_coord(x, "x", stage)?;
            validate_coord(y, "y", stage)?;
            Ok((Some(x), Some(y)))
        }
        _ => Err(bad_params(
            stage,
            "`x` and `y` must both be provided or both omitted",
        )),
    }
}

fn opt_u64(p: &Value, key: &str, stage: &str) -> Result<Option<u64>, RpcError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => v
            .as_u64()
            .map(Some)
            .ok_or_else(|| bad_params(stage, format!("`{key}` must be a non-negative integer"))),
    }
}

fn opt_style(p: &Value, stage: &str) -> Result<Option<CursorStyle>, RpcError> {
    match p.get("style") {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| bad_params(stage, "`style` must be a string"))?;
            CursorStyle::parse(s).map(Some).map_err(|mut e| {
                e.stage = stage.into();
                e
            })
        }
    }
}

fn opt_appearance(p: &Value, stage: &str) -> Result<Option<CursorAppearance>, RpcError> {
    match p.get("appearance") {
        None | Some(Value::Null) => {
            let has_flat = ["color", "label", "glyph", "animation"]
                .iter()
                .any(|k| p.get(*k).is_some_and(|v| !v.is_null()));
            if !has_flat {
                return Ok(None);
            }
            let opt_str = |k: &str| -> Result<Option<String>, RpcError> {
                match p.get(k) {
                    None | Some(Value::Null) => Ok(None),
                    Some(v) => v
                        .as_str()
                        .map(|s| Some(s.to_string()))
                        .ok_or_else(|| bad_params(stage, format!("`{k}` must be a string"))),
                }
            };
            let app = CursorAppearance {
                color: opt_str("color")?,
                label: opt_str("label")?,
                glyph: opt_str("glyph")?,
                animation: opt_str("animation")?,
            };
            app.validate().map_err(|mut e| {
                e.stage = stage.into();
                e
            })?;
            Ok(Some(app))
        }
        Some(v) if v.is_object() => {
            let app: CursorAppearance = serde_json::from_value(v.clone())
                .map_err(|_| bad_params(stage, "invalid `appearance` object"))?;
            app.validate().map_err(|mut e| {
                e.stage = stage.into();
                e
            })?;
            Ok(Some(app))
        }
        Some(_) => Err(bad_params(stage, "`appearance` must be an object")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::cursor::SyntheticCursor;

    fn host() -> CursorHost {
        CursorHost::new(Some(Arc::new(SyntheticCursor::new())))
    }

    #[test]
    fn unavailable_provider_fails_closed() {
        let h = CursorHost::new(None);
        assert!(!h.is_ready());
        let err = h
            .dispatch("s1", "cursor.show", &json!({"x": 10, "y": 20}))
            .unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(err.reason.as_deref(), Some("backendUnavailable"));
        h.on_session_end("s1");
        h.shutdown();
    }

    #[test]
    fn session_ownership_blocks_other_sessions_until_hide() {
        let h = host();
        assert!(h.is_ready());

        let shown = h
            .dispatch(
                "s1",
                "cursor.show",
                &json!({"x": 100, "y": 200, "style": "spring", "appearance": {"color": "FF7246"}}),
            )
            .unwrap();
        assert_eq!(shown["visible"], true);
        assert_eq!(shown["ownerSession"], "s1");
        assert_eq!(h.owner_session().as_deref(), Some("s1"));

        for (method, params) in [
            ("cursor.show", json!({"x": 10, "y": 20})),
            ("cursor.move", json!({"x": 10, "y": 20})),
            ("cursor.click", json!({"x": 10, "y": 20})),
            ("cursor.hide", json!({})),
        ] {
            let err = h.dispatch("s2", method, &params).unwrap_err();
            assert_eq!(err.code, ErrorCode::Busy, "{method}");
            assert_eq!(err.reason.as_deref(), Some("alreadyActive"), "{method}");
        }

        // Owning session can move, click, and read state.
        let moved = h
            .dispatch(
                "s1",
                "cursor.move",
                &json!({"x": 300, "y": 400, "durationMs": 150}),
            )
            .unwrap();
        assert_eq!(moved["x"], 300.0);
        assert_eq!(moved["ownerSession"], "s1");

        let clicked = h.dispatch("s1", "cursor.click", &json!({})).unwrap();
        assert_eq!(clicked["clickCount"], 1);

        // Read-only state is accessible and reflects current owner.
        let st = h.dispatch("s2", "cursor.state", &json!({})).unwrap();
        assert_eq!(st["visible"], true);
        assert_eq!(st["ownerSession"], "s1");

        // Hiding releases ownership so another session can take over.
        let hidden = h.dispatch("s1", "cursor.hide", &json!({})).unwrap();
        assert_eq!(hidden["visible"], false);
        assert!(hidden["ownerSession"].is_null());
        assert_eq!(h.owner_session(), None);

        let s2_shown = h
            .dispatch("s2", "cursor.show", &json!({"x": 50, "y": 60}))
            .unwrap();
        assert_eq!(s2_shown["visible"], true);
        assert_eq!(s2_shown["ownerSession"], "s2");
    }

    #[test]
    fn auto_hides_on_owning_session_end_and_shutdown() {
        let h = host();
        h.cursor_show("s1", 10.0, 20.0, None, None).unwrap();

        // Ending a non-owning session leaves cursor untouched.
        h.on_session_end("s2");
        let st = h.cursor_state().unwrap();
        assert!(st.visible);
        assert_eq!(st.owner_session.as_deref(), Some("s1"));

        // Ending the owning session hides the cursor and clears ownership.
        h.on_session_end("s1");
        let st = h.cursor_state().unwrap();
        assert!(!st.visible);
        assert_eq!(st.owner_session, None);
        assert_eq!(h.owner_session(), None);

        // Another session can now show, and shutdown hides it.
        h.cursor_show("s2", 30.0, 40.0, None, None).unwrap();
        assert!(h.cursor_state().unwrap().visible);
        h.shutdown();
        let st = h.cursor_state().unwrap();
        assert!(!st.visible);
        assert_eq!(st.owner_session, None);
    }

    #[test]
    fn dispatch_rejects_bad_params_and_preserves_ownership() {
        let h = host();
        let e = h
            .dispatch("s1", "cursor.show", &json!({"x": "bad", "y": 10}))
            .unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );
        assert_eq!(h.owner_session(), None);

        let e = h
            .dispatch(
                "s1",
                "cursor.show",
                &json!({"x": 10, "y": 20, "appearance": {"color": "#FF7246"}}),
            )
            .unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );
        assert_eq!(h.owner_session(), None);

        let e = h
            .dispatch("s1", "cursor.click", &json!({"x": 10}))
            .unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );

        let e = h
            .dispatch(
                "s1",
                "cursor.move",
                &json!({"x": 10, "y": 20, "style": "zig"}),
            )
            .unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );

        let e = h.dispatch("s1", "cursor.unknown", &json!({})).unwrap_err();
        assert_eq!(e.code, ErrorCode::Unsupported);
    }

    #[test]
    fn auto_show_updates_cursor_when_enabled() {
        let h = CursorHost::new_with_auto(Some(Arc::new(SyntheticCursor::new())), true);
        h.auto_show_for_input("s1", "click", 220.0, 330.0, None);
        let st = h.cursor_state().unwrap();
        assert!(st.visible);
        assert_eq!((st.x, st.y), (220.0, 330.0));
        assert_eq!(st.click_count, 1);
        assert_eq!(st.appearance.color.as_deref(), Some("7EAFFF"));
        assert_eq!(st.appearance.label.as_deref(), Some("Clicking"));
        assert_eq!(st.owner_session.as_deref(), Some("s1"));

        h.auto_show_for_input("s1", "drag", 10.0, 20.0, Some((150.0, 250.0)));
        let st = h.cursor_state().unwrap();
        assert_eq!((st.x, st.y), (150.0, 250.0));
        assert_eq!(st.appearance.label.as_deref(), Some("Dragging"));
    }

    #[test]
    fn auto_show_is_noop_when_disabled_and_respects_other_session_lock() {
        let disabled = CursorHost::new(Some(Arc::new(SyntheticCursor::new())));
        disabled.auto_show_for_input("s1", "click", 10.0, 20.0, None);
        let st = disabled.cursor_state().unwrap();
        assert!(!st.visible);
        assert_eq!(st.click_count, 0);

        let locked = CursorHost::new_with_auto(Some(Arc::new(SyntheticCursor::new())), true);
        locked.cursor_show("s1", 40.0, 50.0, None, None).unwrap();
        locked.auto_show_for_input("s2", "click", 300.0, 400.0, None);
        let st = locked.cursor_state().unwrap();
        assert_eq!((st.x, st.y), (40.0, 50.0));
        assert_eq!(st.owner_session.as_deref(), Some("s1"));
    }
}
