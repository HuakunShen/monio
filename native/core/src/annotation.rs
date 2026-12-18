//! Group `annotation` (A0-A1 Screen Annotation): click-through vector overlay marks,
//! session/layer isolation, TTL expiry, revision checks, and bounded validation.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use std::collections::HashMap;
use std::sync::Mutex;
use std::time::{Duration, Instant};

pub const MAX_SHAPES_PER_SESSION: usize = 64;
pub const MAX_FREEHAND_POINTS: usize = 512;
pub const MAX_LASER_HZ: u64 = 30;
pub const DEFAULT_TTL_MS: u64 = 5_000;
pub const MAX_REMOTE_TTL_MS: u64 = 30_000;
pub const MAX_LAYER_LEN: usize = 64;
pub const MAX_STROKE_PT: f64 = 64.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum AnnotationShapeKind {
    Rectangle,
    Ellipse,
    Line,
    Underline,
    Arrow,
    Laser,
    Freehand,
}

impl AnnotationShapeKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rectangle => "rectangle",
            Self::Ellipse => "ellipse",
            Self::Line => "line",
            Self::Underline => "underline",
            Self::Arrow => "arrow",
            Self::Laser => "laser",
            Self::Freehand => "freehand",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(tag = "kind", rename_all = "camelCase")]
pub enum AnnotationAnchor {
    Display {
        #[serde(rename = "displayId")]
        display_id: String,
    },
    Window {
        #[serde(rename = "targetRef")]
        target_ref: String,
        #[serde(rename = "layoutGeneration", default)]
        layout_generation: u64,
    },
    Element {
        #[serde(rename = "elementToken")]
        element_token: String,
        #[serde(rename = "layoutGeneration", default)]
        layout_generation: u64,
    },
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(untagged)]
pub enum AnnotationGeometry {
    Rect { x: f64, y: f64, w: f64, h: f64 },
    Segment { x1: f64, y1: f64, x2: f64, y2: f64 },
    Point { x: f64, y: f64 },
    Points { points: Vec<[f64; 2]> },
}

fn check_unit(v: f64, field: &str) -> Result<(), RpcError> {
    if !v.is_finite() || !(0.0..=1.0).contains(&v) {
        return Err(bad(format!("{field} must be finite and within [0, 1]")));
    }
    Ok(())
}

impl AnnotationGeometry {
    pub fn validate_for(&self, kind: AnnotationShapeKind) -> Result<(), RpcError> {
        match (kind, self) {
            (
                AnnotationShapeKind::Rectangle | AnnotationShapeKind::Ellipse,
                Self::Rect { x, y, w, h },
            ) => {
                check_unit(*x, "x")?;
                check_unit(*y, "y")?;
                if !w.is_finite() || !h.is_finite() || *w <= 0.0 || *h <= 0.0 {
                    return Err(bad("w and h must be finite and > 0"));
                }
                if x + w > 1.0 + 1e-9 || y + h > 1.0 + 1e-9 {
                    return Err(bad("rectangle/ellipse extends outside [0, 1]"));
                }
                Ok(())
            }
            (
                AnnotationShapeKind::Line
                | AnnotationShapeKind::Underline
                | AnnotationShapeKind::Arrow,
                Self::Segment { x1, y1, x2, y2 },
            ) => {
                check_unit(*x1, "x1")?;
                check_unit(*y1, "y1")?;
                check_unit(*x2, "x2")?;
                check_unit(*y2, "y2")?;
                Ok(())
            }
            (AnnotationShapeKind::Laser, Self::Point { x, y }) => {
                check_unit(*x, "x")?;
                check_unit(*y, "y")?;
                Ok(())
            }
            (AnnotationShapeKind::Freehand, Self::Points { points }) => {
                if points.len() < 2 || points.len() > MAX_FREEHAND_POINTS {
                    return Err(bad(format!(
                        "freehand points length must be in 2..={MAX_FREEHAND_POINTS}"
                    )));
                }
                for (i, [x, y]) in points.iter().enumerate() {
                    if !x.is_finite()
                        || !y.is_finite()
                        || !(0.0..=1.0).contains(x)
                        || !(0.0..=1.0).contains(y)
                    {
                        return Err(bad(format!("point[{i}] must be finite within [0, 1]")));
                    }
                }
                Ok(())
            }
            _ => Err(bad(format!(
                "geometry variant does not match shape kind `{}`",
                kind.as_str()
            ))),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationStyle {
    #[serde(default = "default_color")]
    pub color: String,
    #[serde(default = "default_stroke_pt")]
    pub stroke_pt: f64,
    #[serde(default = "default_opacity")]
    pub opacity: f64,
}

fn default_color() -> String {
    "#FF453A".into()
}
fn default_stroke_pt() -> f64 {
    4.0
}
fn default_opacity() -> f64 {
    1.0
}

impl Default for AnnotationStyle {
    fn default() -> Self {
        Self {
            color: default_color(),
            stroke_pt: default_stroke_pt(),
            opacity: default_opacity(),
        }
    }
}

fn validate_hex_color(s: &str) -> Result<(), RpcError> {
    let hex = s.strip_prefix('#').unwrap_or("");
    if !matches!(hex.len(), 6 | 8) || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(bad("color must be #RRGGBB or #RRGGBBAA"));
    }
    Ok(())
}

impl AnnotationStyle {
    pub fn validate(&self) -> Result<(), RpcError> {
        validate_hex_color(&self.color)?;
        if !self.stroke_pt.is_finite() || self.stroke_pt <= 0.0 || self.stroke_pt > MAX_STROKE_PT {
            return Err(bad(format!(
                "strokePt must be finite in (0, {MAX_STROKE_PT}]"
            )));
        }
        if !self.opacity.is_finite() || !(0.0..=1.0).contains(&self.opacity) {
            return Err(bad("opacity must be finite in [0, 1]"));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationDrawCommand {
    pub annotation_id: String,
    pub session_id: String,
    pub layer_id: String,
    pub revision: u64,
    pub shape: AnnotationShapeKind,
    pub geometry: AnnotationGeometry,
    pub style: AnnotationStyle,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub ttl_ms: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub anchor: Option<AnnotationAnchor>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AnnotationReceipt {
    pub annotation_id: String,
    pub layer_id: String,
    pub revision: u64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub expires_at_ms: Option<u64>,
    pub delivery_state: String,
    pub provider: String,
    pub simulated: bool,
}

pub trait AnnotationProvider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    fn check_ready(&self) -> Result<(), RpcError>;
    fn draw(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError>;
    fn update(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError>;
    fn remove(
        &self,
        session_id: &str,
        layer_id: &str,
        annotation_id: &str,
    ) -> Result<bool, RpcError>;
    fn clear(&self, session_id: &str, layer_id: Option<&str>) -> Result<usize, RpcError>;
    fn session_ended(&self, session_id: &str);
    fn shutdown(&self);
}

#[derive(Clone)]
struct SynthEntry {
    cmd: AnnotationDrawCommand,
    expires_at: Option<Instant>,
    updated_at: Instant,
}

#[derive(Default)]
pub struct SyntheticAnnotation {
    marks: Mutex<HashMap<(String, String, String), SynthEntry>>,
}

impl SyntheticAnnotation {
    pub fn new() -> Self {
        Self::default()
    }

    fn prune_expired(map: &mut HashMap<(String, String, String), SynthEntry>, now: Instant) {
        map.retain(|_, v| v.expires_at.is_none_or(|t| t > now));
    }

    pub fn active_count_for_session(&self, session_id: &str) -> usize {
        let mut g = self.marks.lock().unwrap();
        Self::prune_expired(&mut g, Instant::now());
        g.keys().filter(|(s, _, _)| s == session_id).count()
    }
}

impl AnnotationProvider for SyntheticAnnotation {
    fn name(&self) -> &'static str {
        "synthetic"
    }

    fn is_simulated(&self) -> bool {
        true
    }

    fn check_ready(&self) -> Result<(), RpcError> {
        Ok(())
    }

    fn draw(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let mut g = self.marks.lock().unwrap();
        let now = Instant::now();
        Self::prune_expired(&mut g, now);
        let key = (
            cmd.session_id.clone(),
            cmd.layer_id.clone(),
            cmd.annotation_id.clone(),
        );
        let expires_at = cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms));
        g.insert(
            key,
            SynthEntry {
                cmd: cmd.clone(),
                expires_at,
                updated_at: now,
            },
        );
        Ok(AnnotationReceipt {
            annotation_id: cmd.annotation_id.clone(),
            layer_id: cmd.layer_id.clone(),
            revision: cmd.revision,
            expires_at_ms: cmd.ttl_ms,
            delivery_state: "submitted".into(),
            provider: self.name().into(),
            simulated: true,
        })
    }

    fn update(&self, cmd: &AnnotationDrawCommand) -> Result<AnnotationReceipt, RpcError> {
        let mut g = self.marks.lock().unwrap();
        let now = Instant::now();
        Self::prune_expired(&mut g, now);
        let key = (
            cmd.session_id.clone(),
            cmd.layer_id.clone(),
            cmd.annotation_id.clone(),
        );
        if let Some(prev) = g.get(&key) {
            if prev.cmd.revision >= cmd.revision {
                return Err(RpcError::new(
                    ErrorCode::Conflict,
                    "annotation.update",
                    "stale annotation revision",
                )
                .reason("staleRevision"));
            }
            if cmd.shape == AnnotationShapeKind::Laser {
                let min_dt = Duration::from_micros(1_000_000 / MAX_LASER_HZ);
                if now.saturating_duration_since(prev.updated_at) < min_dt {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        "annotation.pointer",
                        format!("laser update rate exceeds {MAX_LASER_HZ} Hz"),
                    ));
                }
            }
        }
        g.insert(
            key,
            SynthEntry {
                cmd: cmd.clone(),
                expires_at: cmd.ttl_ms.map(|ms| now + Duration::from_millis(ms)),
                updated_at: now,
            },
        );
        Ok(AnnotationReceipt {
            annotation_id: cmd.annotation_id.clone(),
            layer_id: cmd.layer_id.clone(),
            revision: cmd.revision,
            expires_at_ms: cmd.ttl_ms,
            delivery_state: "submitted".into(),
            provider: self.name().into(),
            simulated: true,
        })
    }

    fn remove(
        &self,
        session_id: &str,
        layer_id: &str,
        annotation_id: &str,
    ) -> Result<bool, RpcError> {
        let mut g = self.marks.lock().unwrap();
        Self::prune_expired(&mut g, Instant::now());
        Ok(g.remove(&(
            session_id.to_string(),
            layer_id.to_string(),
            annotation_id.to_string(),
        ))
        .is_some())
    }

    fn clear(&self, session_id: &str, layer_id: Option<&str>) -> Result<usize, RpcError> {
        let mut g = self.marks.lock().unwrap();
        Self::prune_expired(&mut g, Instant::now());
        let before = g.len();
        g.retain(|(s, l, _), _| !(s == session_id && layer_id.is_none_or(|target| l == target)));
        Ok(before - g.len())
    }

    fn session_ended(&self, session_id: &str) {
        let mut g = self.marks.lock().unwrap();
        g.retain(|(s, _, _), _| s != session_id);
    }

    fn shutdown(&self) {
        self.marks.lock().unwrap().clear();
    }
}

pub fn validate_layer_id(s: &str) -> Result<(), RpcError> {
    if s.is_empty()
        || s.len() > MAX_LAYER_LEN
        || !s
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_' || b == b'.')
    {
        return Err(bad(format!(
            "layerId must be 1..={MAX_LAYER_LEN} chars of [A-Za-z0-9._-]"
        )));
    }
    Ok(())
}

fn bad(msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, "annotation", msg).reason("badParams")
}
