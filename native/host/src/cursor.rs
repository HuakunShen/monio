//! Group `cursor` host side (G8 Agent Cursor Overlay): tracks exclusive session ownership while
//! visible (`busy` + `alreadyActive`), auto-hides on session stop or host shutdown, and dispatches
//! `cursor.show`, `cursor.move`, `cursor.click`, `cursor.hide`, `cursor.state`.
use monio_native_core::cursor::{
    CursorAppearance, CursorProvider, CursorState, CursorStyle, validate_coord,
};
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::sync::{Arc, Mutex};

pub struct CursorHost {
    provider: Option<Arc<dyn CursorProvider>>,
    owner: Mutex<Option<String>>,
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}

impl CursorHost {
    pub fn new(provider: Option<Arc<dyn CursorProvider>>) -> Self {
        Self {
            provider,
            owner: Mutex::new(None),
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
}
