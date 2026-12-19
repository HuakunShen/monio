//! Group `annotation` host side (A0-A1 Screen Annotation):
//! owns `SceneStore` keyed by `(session_id, layer_id, annotation_id)`, validates geometry/styles/caps,
//! verifies helper capability handshake (`hello` -> `"annotation"`), enforces per-session ownership
//! and rate/count ceilings, and cleans up all session marks on stop/disconnect/shutdown.
use crate::line_helper::LineHelper;
use monio_native_core::annotation::{
    AnnotationAnchor, AnnotationDrawCommand, AnnotationGeometry, AnnotationProvider,
    AnnotationReceipt, AnnotationShapeKind, AnnotationStyle, DEFAULT_TTL_MS, MAX_LASER_HZ,
    MAX_REMOTE_TTL_MS, MAX_SHAPES_PER_SESSION, validate_layer_id,
};
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const DEFAULT_TIMEOUT: Duration = Duration::from_secs(3);

/// REAL macOS AppKit annotation overlay backed lazily by a compatible overlay helper
/// (`monio-cursor-helper` v2+ advertising `"annotation"` in its `hello` handshake).
pub struct HelperAnnotation {
    helper_path: PathBuf,
    helper: Mutex<Option<LineHelper>>,
    verified: Mutex<bool>,
    timeout: Duration,
}

impl HelperAnnotation {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            helper_path: path.into(),
            helper: Mutex::new(None),
            verified: Mutex::new(false),
            timeout: DEFAULT_TIMEOUT,
        }
    }

    pub fn helper_path(&self) -> &Path {
        &self.helper_path
    }

    fn call_helper(&self, stage: &'static str, cmd: &str, args: Value) -> Result<Value, RpcError> {
        let mut guard = self.helper.lock().unwrap_or_else(|p| p.into_inner());
        let mut ver = self.verified.lock().unwrap_or_else(|p| p.into_inner());
        if guard.is_none() {
            let h = LineHelper::spawn(&self.helper_path, "annotation").map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to spawn annotation helper: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            // Verify helper capability handshake before committing any annotation command.
            let hello = h.call("hello", json!({}), self.timeout).map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("annotation helper handshake failed: {}", e.message),
                )
                .reason("unsupportedHelper")
            })?;
            let supports_annotation = hello
                .get("capabilities")
                .and_then(Value::as_array)
                .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("annotation")));
            if !supports_annotation {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    "helper does not advertise `annotation` capability",
                )
                .reason("unsupportedHelper"));
            }
            *guard = Some(h);
            *ver = true;
        }
        let res = guard.as_ref().unwrap().call(cmd, args, self.timeout);
        match res {
            Ok(v) => Ok(v),
            Err(mut e) => {
                if e.reason.as_deref() == Some("backendUnavailable") {
                    *guard = None;
                    *ver = false;
                }
                e.stage = stage.into();
                Err(e)
            }
        }
    }

    fn call_if_running(&self, stage: &'static str, cmd: &str, args: Value) {
        let mut guard = self.helper.lock().unwrap_or_else(|p| p.into_inner());
        let Some(h) = guard.as_ref() else {
            return;
        };
        if let Err(e) = h.call(cmd, args, self.timeout)
            && e.reason.as_deref() == Some("backendUnavailable")
        {
            *guard = None;
            *self.verified.lock().unwrap_or_else(|p| p.into_inner()) = false;
            let _ = stage;
        }
    }
}

fn wire_command(cmd: &AnnotationDrawCommand) -> Value {
    let mut v = json!({
        "annotationId": cmd.annotation_id,
        "sessionId": cmd.session_id,
        "layerId": cmd.layer_id,
        "revision": cmd.revision,
        "shape": cmd.shape.as_str(),
        "geometry": cmd.geometry,
        "style": cmd.style,
    });
    if let Some(ttl) = cmd.ttl_ms {
        v["ttlMs"] = json!(ttl);
    }
    v
}

impl AnnotationProvider for HelperAnnotation {
    fn name(&self) -> &'static str {
        "appkit-overlay"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn check_ready(&self) -> Result<(), RpcError> {
        // Preflight path check without spawning helper eagerly.
        if !self.helper_path.exists() {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "annotation",
                "annotation helper binary not found",
            )
            .reason("backendUnavailable"));
        }
        Ok(())
    }

    fn draw(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let res = self.call_helper("annotation.draw", "annotation.draw", wire_command(cmd))?;
        Ok(AnnotationReceipt {
            annotation_id: cmd.annotation_id.clone(),
            layer_id: cmd.layer_id.clone(),
            revision: res
                .get("revision")
                .and_then(Value::as_u64)
                .unwrap_or(cmd.revision),
            expires_at_ms: cmd.ttl_ms,
            delivery_state: res
                .get("deliveryState")
                .and_then(Value::as_str)
                .unwrap_or("submitted")
                .into(),
            provider: self.name().into(),
            simulated: false,
        })
    }

    fn update(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let res = self.call_helper("annotation.update", "annotation.update", wire_command(cmd))?;
        Ok(AnnotationReceipt {
            annotation_id: cmd.annotation_id.clone(),
            layer_id: cmd.layer_id.clone(),
            revision: res
                .get("revision")
                .and_then(Value::as_u64)
                .unwrap_or(cmd.revision),
            expires_at_ms: cmd.ttl_ms,
            delivery_state: res
                .get("deliveryState")
                .and_then(Value::as_str)
                .unwrap_or("submitted")
                .into(),
            provider: self.name().into(),
            simulated: false,
        })
    }

    fn remove(
        &self,
        session_id: &str,
        layer_id: &str,
        annotation_id: &str,
    ) -> Result<bool, RpcError> {
        let res = self.call_helper(
            "annotation.remove",
            "annotation.remove",
            json!({
                "sessionId": session_id,
                "layerId": layer_id,
                "annotationId": annotation_id,
            }),
        )?;
        Ok(res.get("removed").and_then(Value::as_bool).unwrap_or(false))
    }

    fn clear(&self, session_id: &str, layer_id: Option<&str>) -> Result<usize, RpcError> {
        let mut p = json!({ "sessionId": session_id });
        if let Some(l) = layer_id {
            p["layerId"] = json!(l);
        }
        let res = self.call_helper("annotation.clear", "annotation.clear", p)?;
        Ok(res.get("cleared").and_then(Value::as_u64).unwrap_or(0) as usize)
    }

    fn session_ended(&self, session_id: &str) {
        self.call_if_running(
            "annotation.clear",
            "annotation.clear",
            json!({ "sessionId": session_id }),
        );
    }

    fn shutdown(&self) {
        self.call_if_running("annotation.clear", "annotation.clearAll", json!({}));
        let old = self.helper.lock().unwrap_or_else(|p| p.into_inner()).take();
        *self.verified.lock().unwrap_or_else(|p| p.into_inner()) = false;
        drop(old);
    }
}

struct StoredMark {
    layer_id: String,
    shape: AnnotationShapeKind,
    revision: u64,
    expires_at: Option<Instant>,
    updated_at: Instant,
}

#[derive(Default)]
struct SceneStore {
    /// `(session_id, annotation_id)` -> `StoredMark`
    marks: HashMap<(String, String), StoredMark>,
}

impl SceneStore {
    fn prune_expired(&mut self, now: Instant) {
        self.marks
            .retain(|_, m| m.expires_at.is_none_or(|t| t > now));
    }

    fn count_session(&self, session_id: &str) -> usize {
        self.marks.keys().filter(|(s, _)| s == session_id).count()
    }
}

pub(crate) struct AnnotationHost {
    provider: Option<Arc<dyn AnnotationProvider>>,
    store: Mutex<SceneStore>,
    next_id: AtomicU64,
}

impl AnnotationHost {
    pub(crate) fn new(provider: Option<Arc<dyn AnnotationProvider>>) -> Self {
        Self {
            provider,
            store: Mutex::new(SceneStore::default()),
            next_id: AtomicU64::new(1),
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.provider.is_some()
    }

    pub(crate) fn describe(&self, entry: &mut Value) {
        entry["available"] = json!(self.available());
        if let Some(p) = &self.provider {
            entry["provider"] = json!(p.name());
            entry["simulated"] = json!(p.is_simulated());
        }
    }

    fn provider(&self, stage: &'static str) -> Result<&Arc<dyn AnnotationProvider>, RpcError> {
        self.provider.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "annotation overlay provider unavailable",
            )
            .reason("backendUnavailable")
        })
    }

    pub(crate) fn dispatch(
        &self,
        session_id: &str,
        method: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let prov = self.provider(match method {
            "annotation.draw" => "annotation.draw",
            "annotation.update" => "annotation.update",
            "annotation.remove" => "annotation.remove",
            "annotation.clear" => "annotation.clear",
            "annotation.pointer" => "annotation.pointer",
            _ => "annotation",
        })?;
        match method {
            "annotation.draw" => self.draw(prov, session_id, p),
            "annotation.update" => self.update(prov, session_id, p),
            "annotation.remove" => self.remove(prov, session_id, p),
            "annotation.clear" => self.clear(prov, session_id, p),
            "annotation.pointer" => self.pointer(prov, session_id, p),
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                "annotation",
                "unknown annotation method",
            )),
        }
    }

    fn draw(
        &self,
        prov: &Arc<dyn AnnotationProvider>,
        session_id: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let layer_id = parse_layer(p)?;
        let shape: AnnotationShapeKind = p
            .get("shape")
            .cloned()
            .ok_or_else(|| bad_params("annotation.draw", "missing shape"))
            .and_then(|v| {
                serde_json::from_value(v)
                    .map_err(|_| bad_params("annotation.draw", "invalid shape kind"))
            })?;
        let geometry = parse_geometry(shape, p.get("geometry"), "annotation.draw")?;
        geometry.validate_for(shape)?;
        let style = parse_style(p.get("style"))?;
        style.validate()?;
        let ttl_ms = parse_ttl(p)?;
        let anchor = parse_anchor(p.get("anchor"))?;

        let now = Instant::now();
        let annotation_id = {
            let mut st = self.store.lock().unwrap();
            st.prune_expired(now);
            if st.count_session(session_id) >= MAX_SHAPES_PER_SESSION {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "annotation.draw",
                    format!("session exceeded {MAX_SHAPES_PER_SESSION} active marks"),
                ));
            }
            let seq = self.next_id.fetch_add(1, Ordering::Relaxed);
            format!("ann_{seq}")
        };

        let cmd = AnnotationDrawCommand {
            annotation_id: annotation_id.clone(),
            session_id: session_id.to_string(),
            layer_id: layer_id.clone(),
            revision: 1,
            shape,
            geometry,
            style,
            ttl_ms,
            anchor,
        };
        let receipt = prov.draw(&cmd)?;
        {
            let mut st = self.store.lock().unwrap();
            st.marks.insert(
                (session_id.to_string(), annotation_id),
                StoredMark {
                    layer_id,
                    shape,
                    revision: receipt.revision,
                    expires_at: ttl_ms.map(|ms| now + Duration::from_millis(ms)),
                    updated_at: now,
                },
            );
        }
        Ok(serde_json::to_value(receipt).unwrap())
    }

    fn update(
        &self,
        prov: &Arc<dyn AnnotationProvider>,
        session_id: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let annotation_id = p
            .get("annotationId")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_params("annotation.update", "missing annotationId"))?
            .to_string();
        let revision = p
            .get("revision")
            .and_then(Value::as_u64)
            .ok_or_else(|| bad_params("annotation.update", "missing revision"))?;

        let now = Instant::now();
        let (layer_id, shape) = {
            let mut st = self.store.lock().unwrap();
            st.prune_expired(now);
            let Some(prev) = st
                .marks
                .get(&(session_id.to_string(), annotation_id.clone()))
            else {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "annotation.update",
                    "annotation not found for this session",
                )
                .reason("targetNotFound"));
            };
            if revision <= prev.revision {
                return Err(RpcError::new(
                    ErrorCode::Conflict,
                    "annotation.update",
                    "revision must be strictly greater than current revision",
                )
                .reason("staleRevision"));
            }
            if prev.shape == AnnotationShapeKind::Laser {
                let min_dt = Duration::from_micros(1_000_000 / MAX_LASER_HZ);
                if now.saturating_duration_since(prev.updated_at) < min_dt {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        "annotation.update",
                        format!("laser update rate exceeds {MAX_LASER_HZ} Hz"),
                    ));
                }
            }
            (prev.layer_id.clone(), prev.shape)
        };

        let geometry = parse_geometry(shape, p.get("geometry"), "annotation.update")?;
        geometry.validate_for(shape)?;
        let style = parse_style(p.get("style"))?;
        style.validate()?;
        let ttl_ms = parse_ttl(p)?;
        let anchor = parse_anchor(p.get("anchor"))?;

        let cmd = AnnotationDrawCommand {
            annotation_id: annotation_id.clone(),
            session_id: session_id.to_string(),
            layer_id: layer_id.clone(),
            revision,
            shape,
            geometry,
            style,
            ttl_ms,
            anchor,
        };
        let receipt = prov.update(&cmd)?;
        {
            let mut st = self.store.lock().unwrap();
            if let Some(m) = st.marks.get_mut(&(session_id.to_string(), annotation_id)) {
                m.revision = receipt.revision;
                m.expires_at = ttl_ms.map(|ms| now + Duration::from_millis(ms));
                m.updated_at = now;
            }
        }
        Ok(serde_json::to_value(receipt).unwrap())
    }

    fn remove(
        &self,
        prov: &Arc<dyn AnnotationProvider>,
        session_id: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let annotation_id = p
            .get("annotationId")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_params("annotation.remove", "missing annotationId"))?;
        let now = Instant::now();
        let entry = {
            let mut st = self.store.lock().unwrap();
            st.prune_expired(now);
            st.marks
                .remove(&(session_id.to_string(), annotation_id.to_string()))
        };
        let Some(mark) = entry else {
            // Idempotent & cross-session safe: never delete another session's annotation.
            return Ok(json!({ "removed": false, "annotationId": annotation_id }));
        };
        let removed = prov.remove(session_id, &mark.layer_id, annotation_id)?;
        Ok(json!({ "removed": removed, "annotationId": annotation_id }))
    }

    fn clear(
        &self,
        prov: &Arc<dyn AnnotationProvider>,
        session_id: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let layer_filter = match p.get("layerId") {
            Some(Value::String(s)) => {
                validate_layer_id(s)?;
                Some(s.clone())
            }
            Some(Value::Null) | None => None,
            Some(_) => return Err(bad_params("annotation.clear", "layerId must be a string")),
        };
        let now = Instant::now();
        {
            let mut st = self.store.lock().unwrap();
            st.prune_expired(now);
            st.marks.retain(|(s, _), m| {
                !(s == session_id && layer_filter.as_deref().is_none_or(|l| l == m.layer_id))
            });
        }
        let cleared = prov.clear(session_id, layer_filter.as_deref())?;
        Ok(json!({ "cleared": cleared }))
    }

    fn pointer(
        &self,
        prov: &Arc<dyn AnnotationProvider>,
        session_id: &str,
        p: &Value,
    ) -> Result<Value, RpcError> {
        let layer_id = parse_layer(p)?;
        let geometry = parse_geometry(
            AnnotationShapeKind::Laser,
            p.get("geometry")
                .or_else(|| p.get("point"))
                .or_else(|| p.get("x").map(|_| p)),
            "annotation.pointer",
        )?;
        geometry.validate_for(AnnotationShapeKind::Laser)?;
        let style = parse_style(p.get("style"))?;
        style.validate()?;
        let ttl_ms = parse_ttl(p)?;

        let laser_id = format!("laser_{layer_id}");
        let now = Instant::now();
        let (is_update, next_rev) = {
            let mut st = self.store.lock().unwrap();
            st.prune_expired(now);
            if let Some(prev) = st.marks.get(&(session_id.to_string(), laser_id.clone())) {
                let min_dt = Duration::from_micros(1_000_000 / MAX_LASER_HZ);
                if now.saturating_duration_since(prev.updated_at) < min_dt {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        "annotation.pointer",
                        format!("laser update rate exceeds {MAX_LASER_HZ} Hz"),
                    ));
                }
                (true, prev.revision + 1)
            } else {
                if st.count_session(session_id) >= MAX_SHAPES_PER_SESSION {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        "annotation.pointer",
                        format!("session exceeded {MAX_SHAPES_PER_SESSION} active marks"),
                    ));
                }
                (false, 1)
            }
        };

        let cmd = AnnotationDrawCommand {
            annotation_id: laser_id.clone(),
            session_id: session_id.to_string(),
            layer_id: layer_id.clone(),
            revision: next_rev,
            shape: AnnotationShapeKind::Laser,
            geometry,
            style,
            ttl_ms,
            anchor: None,
        };
        let receipt = if is_update {
            prov.update(&cmd)?
        } else {
            prov.draw(&cmd)?
        };
        {
            let mut st = self.store.lock().unwrap();
            st.marks.insert(
                (session_id.to_string(), laser_id),
                StoredMark {
                    layer_id,
                    shape: AnnotationShapeKind::Laser,
                    revision: receipt.revision,
                    expires_at: ttl_ms.map(|ms| now + Duration::from_millis(ms)),
                    updated_at: now,
                },
            );
        }
        Ok(serde_json::to_value(receipt).unwrap())
    }

    pub(crate) fn on_session_end(&self, session_id: &str) {
        self.store
            .lock()
            .unwrap()
            .marks
            .retain(|(s, _), _| s != session_id);
        if let Some(p) = &self.provider {
            p.session_ended(session_id);
        }
    }

    pub(crate) fn shutdown(&self) {
        self.store.lock().unwrap().marks.clear();
        if let Some(p) = &self.provider {
            p.shutdown();
        }
    }

    /// Force-hide and clear every session's annotations host-wide without tearing down
    /// the overlay helper (called when a consent dialog opens, per A1).
    pub(crate) fn force_hide_all(&self) {
        let sessions: Vec<String> = {
            let mut st = self.store.lock().unwrap_or_else(|p| p.into_inner());
            let mut ids: Vec<String> = st.marks.keys().map(|(s, _)| s.clone()).collect();
            ids.sort();
            ids.dedup();
            st.marks.clear();
            ids
        };
        if let Some(p) = &self.provider {
            for sid in sessions {
                p.session_ended(&sid);
            }
        }
    }
}

fn parse_layer(p: &Value) -> Result<String, RpcError> {
    match p.get("layerId") {
        Some(Value::String(s)) => {
            validate_layer_id(s)?;
            Ok(s.clone())
        }
        None | Some(Value::Null) => Ok("default".into()),
        Some(_) => Err(bad_params("annotation", "layerId must be a string")),
    }
}

fn parse_geometry(
    kind: AnnotationShapeKind,
    v: Option<&Value>,
    stage: &str,
) -> Result<AnnotationGeometry, RpcError> {
    let raw = v.ok_or_else(|| bad_params(stage, "missing geometry"))?;
    let g: AnnotationGeometry = match kind {
        AnnotationShapeKind::Rectangle | AnnotationShapeKind::Ellipse => {
            let x = raw.get("x").and_then(Value::as_f64);
            let y = raw.get("y").and_then(Value::as_f64);
            let w = raw
                .get("w")
                .or_else(|| raw.get("width"))
                .and_then(Value::as_f64);
            let h = raw
                .get("h")
                .or_else(|| raw.get("height"))
                .and_then(Value::as_f64);
            match (x, y, w, h) {
                (Some(x), Some(y), Some(w), Some(h)) => AnnotationGeometry::Rect { x, y, w, h },
                _ => return Err(bad_params(stage, "rect geometry needs finite x, y, w, h")),
            }
        }
        AnnotationShapeKind::Line | AnnotationShapeKind::Underline | AnnotationShapeKind::Arrow => {
            if let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                raw.get("x1").and_then(Value::as_f64),
                raw.get("y1").and_then(Value::as_f64),
                raw.get("x2").and_then(Value::as_f64),
                raw.get("y2").and_then(Value::as_f64),
            ) {
                AnnotationGeometry::Segment { x1, y1, x2, y2 }
            } else if let (Some(from), Some(to)) = (raw.get("from"), raw.get("to"))
                && let (Some(x1), Some(y1), Some(x2), Some(y2)) = (
                    from.get("x").and_then(Value::as_f64),
                    from.get("y").and_then(Value::as_f64),
                    to.get("x").and_then(Value::as_f64),
                    to.get("y").and_then(Value::as_f64),
                )
            {
                AnnotationGeometry::Segment { x1, y1, x2, y2 }
            } else {
                return Err(bad_params(
                    stage,
                    "segment geometry needs finite x1,y1,x2,y2 or from/to",
                ));
            }
        }
        AnnotationShapeKind::Laser => {
            if let (Some(x), Some(y)) = (
                raw.get("x").and_then(Value::as_f64),
                raw.get("y").and_then(Value::as_f64),
            ) {
                AnnotationGeometry::Point { x, y }
            } else {
                return Err(bad_params(stage, "laser geometry needs finite x and y"));
            }
        }
        AnnotationShapeKind::Freehand => {
            let pts_val = raw
                .get("points")
                .and_then(Value::as_array)
                .ok_or_else(|| bad_params(stage, "freehand geometry needs points array"))?;
            let mut pts = Vec::with_capacity(pts_val.len());
            for item in pts_val {
                if let Some(arr) = item.as_array()
                    && arr.len() == 2
                    && let (Some(x), Some(y)) = (arr[0].as_f64(), arr[1].as_f64())
                {
                    pts.push([x, y]);
                } else if let (Some(x), Some(y)) = (
                    item.get("x").and_then(Value::as_f64),
                    item.get("y").and_then(Value::as_f64),
                ) {
                    pts.push([x, y]);
                } else {
                    return Err(bad_params(stage, "freehand points must be [x,y] or {x,y}"));
                }
            }
            AnnotationGeometry::Points { points: pts }
        }
    };
    Ok(g)
}

fn parse_style(v: Option<&Value>) -> Result<AnnotationStyle, RpcError> {
    match v {
        None | Some(Value::Null) => Ok(AnnotationStyle::default()),
        Some(raw) => serde_json::from_value(raw.clone())
            .map_err(|_| bad_params("annotation", "invalid style object")),
    }
}

fn parse_ttl(p: &Value) -> Result<Option<u64>, RpcError> {
    let remote = p.get("remote").and_then(Value::as_bool).unwrap_or(false);
    match p.get("ttlMs") {
        None => Ok(Some(DEFAULT_TTL_MS)),
        Some(Value::Null) if !remote => Ok(None),
        Some(Value::Null) => Ok(Some(MAX_REMOTE_TTL_MS)),
        Some(v) => {
            let ms = v
                .as_u64()
                .ok_or_else(|| bad_params("annotation", "ttlMs must be a positive integer"))?;
            if ms == 0 {
                return Err(bad_params("annotation", "ttlMs must be > 0"));
            }
            if remote && ms > MAX_REMOTE_TTL_MS {
                return Err(bad_params(
                    "annotation",
                    format!("remote ttlMs exceeds {MAX_REMOTE_TTL_MS} ms ceiling"),
                ));
            }
            Ok(Some(ms))
        }
    }
}

fn parse_anchor(v: Option<&Value>) -> Result<Option<AnnotationAnchor>, RpcError> {
    match v {
        None | Some(Value::Null) => Ok(None),
        Some(raw) => serde_json::from_value(raw.clone())
            .map(Some)
            .map_err(|_| bad_params("annotation", "invalid anchor object")),
    }
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}
