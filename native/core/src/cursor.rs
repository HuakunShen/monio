//! Group `cursor` (G8 Agent Cursor Overlay): click-through visual cursor overlay state and
//! provider contract. Platform providers implement [`CursorProvider`]; [`SyntheticCursor`] is SIMULATED.
use crate::error::{ErrorCode, RpcError};
use serde::{Deserialize, Serialize};
use std::sync::Mutex;

pub const MAX_LABEL_LEN: usize = 256;
pub const MAX_TOKEN_LEN: usize = 64;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub enum CursorStyle {
    #[default]
    Arc,
    Spring,
    Straight,
}

impl CursorStyle {
    pub fn parse(s: &str) -> Result<Self, RpcError> {
        match s {
            "arc" => Ok(Self::Arc),
            "spring" => Ok(Self::Spring),
            "straight" => Ok(Self::Straight),
            _ => Err(bad_params(
                "cursor",
                format!("cursor style must be arc|spring|straight, got `{s}`"),
            )),
        }
    }

    pub fn as_str(self) -> &'static str {
        match self {
            Self::Arc => "arc",
            Self::Spring => "spring",
            Self::Straight => "straight",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct CursorAppearance {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub color: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub label: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub glyph: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub animation: Option<String>,
}

impl CursorAppearance {
    pub fn validate(&self) -> Result<(), RpcError> {
        if let Some(c) = &self.color {
            validate_hex_color(c)?;
        }
        if let Some(l) = &self.label
            && l.chars().count() > MAX_LABEL_LEN
        {
            return Err(bad_params(
                "cursor",
                format!("label exceeds {MAX_LABEL_LEN} characters"),
            ));
        }
        if let Some(g) = &self.glyph
            && g.chars().count() > MAX_TOKEN_LEN
        {
            return Err(bad_params(
                "cursor",
                format!("glyph exceeds {MAX_TOKEN_LEN} characters"),
            ));
        }
        if let Some(a) = &self.animation
            && a.chars().count() > MAX_TOKEN_LEN
        {
            return Err(bad_params(
                "cursor",
                format!("animation exceeds {MAX_TOKEN_LEN} characters"),
            ));
        }
        Ok(())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct CursorState {
    pub visible: bool,
    pub x: f64,
    pub y: f64,
    pub style: CursorStyle,
    #[serde(default)]
    pub appearance: CursorAppearance,
    pub click_count: u64,
    #[serde(default)]
    pub owner_session: Option<String>,
    pub simulated: bool,
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}

/// Validate a coordinate value (`x` or `y`): must be finite (negative values are valid for
/// secondary displays left/above the primary origin).
pub fn validate_coord(v: f64, name: &str, stage: &str) -> Result<f64, RpcError> {
    if !v.is_finite() {
        return Err(bad_params(stage, format!("{name} must be a finite number")));
    }
    Ok(v)
}

/// Validate a 6-character RGB hex color string (e.g. `"FF7246"`).
pub fn validate_hex_color(color: &str) -> Result<(), RpcError> {
    if color.len() == 6 && color.bytes().all(|b| b.is_ascii_hexdigit()) {
        Ok(())
    } else {
        Err(bad_params(
            "cursor",
            "color must be exactly 6 hex characters (RRGGBB)",
        ))
    }
}

pub trait CursorProvider: Send + Sync {
    fn show(
        &self,
        x: f64,
        y: f64,
        style: Option<CursorStyle>,
        appearance: Option<CursorAppearance>,
    ) -> Result<CursorState, RpcError>;
    fn move_to(
        &self,
        x: f64,
        y: f64,
        duration_ms: Option<u64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError>;
    fn click(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError>;
    fn hide(&self) -> Result<CursorState, RpcError>;
    fn state(&self) -> Result<CursorState, RpcError>;
    fn set_appearance(&self, _appearance: CursorAppearance) -> Result<(), RpcError> {
        Ok(())
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn name(&self) -> &'static str {
        if self.is_simulated() {
            "synthetic"
        } else {
            "native"
        }
    }
}

/// SIMULATED in-memory cursor overlay state machine.
pub struct SyntheticCursor {
    state: Mutex<CursorState>,
}

impl Default for SyntheticCursor {
    fn default() -> Self {
        Self::new()
    }
}

impl SyntheticCursor {
    pub fn new() -> Self {
        Self::lab()
    }

    pub fn lab() -> Self {
        Self {
            state: Mutex::new(CursorState {
                visible: false,
                x: 0.0,
                y: 0.0,
                style: CursorStyle::default(),
                appearance: CursorAppearance::default(),
                click_count: 0,
                owner_session: None,
                simulated: true,
            }),
        }
    }
}

impl CursorProvider for SyntheticCursor {
    fn is_simulated(&self) -> bool {
        true
    }

    fn show(
        &self,
        x: f64,
        y: f64,
        style: Option<CursorStyle>,
        appearance: Option<CursorAppearance>,
    ) -> Result<CursorState, RpcError> {
        validate_coord(x, "x", "cursor.show")?;
        validate_coord(y, "y", "cursor.show")?;
        if let Some(ref app) = appearance {
            app.validate().map_err(|mut e| {
                e.stage = "cursor.show".into();
                e
            })?;
        }
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.visible = true;
        st.x = x;
        st.y = y;
        if let Some(s) = style {
            st.style = s;
        }
        if let Some(a) = appearance {
            st.appearance = a;
        }
        Ok(st.clone())
    }

    fn move_to(
        &self,
        x: f64,
        y: f64,
        _duration_ms: Option<u64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        validate_coord(x, "x", "cursor.move")?;
        validate_coord(y, "y", "cursor.move")?;
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.visible = true;
        st.x = x;
        st.y = y;
        if let Some(s) = style {
            st.style = s;
        }
        Ok(st.clone())
    }

    fn click(
        &self,
        x: Option<f64>,
        y: Option<f64>,
        style: Option<CursorStyle>,
    ) -> Result<CursorState, RpcError> {
        let coords = match (x, y) {
            (Some(nx), Some(ny)) => {
                validate_coord(nx, "x", "cursor.click")?;
                validate_coord(ny, "y", "cursor.click")?;
                Some((nx, ny))
            }
            (None, None) => None,
            _ => {
                return Err(bad_params(
                    "cursor.click",
                    "x and y must both be provided or both omitted",
                ));
            }
        };
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.visible = true;
        if let Some((nx, ny)) = coords {
            st.x = nx;
            st.y = ny;
        }
        if let Some(s) = style {
            st.style = s;
        }
        st.click_count += 1;
        Ok(st.clone())
    }

    fn hide(&self) -> Result<CursorState, RpcError> {
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.visible = false;
        Ok(st.clone())
    }

    fn state(&self) -> Result<CursorState, RpcError> {
        Ok(self.state.lock().unwrap_or_else(|p| p.into_inner()).clone())
    }

    fn set_appearance(&self, appearance: CursorAppearance) -> Result<(), RpcError> {
        appearance.validate().map_err(|mut e| {
            e.stage = "cursor.appearance".into();
            e
        })?;
        let mut st = self.state.lock().unwrap_or_else(|p| p.into_inner());
        st.appearance = appearance;
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validates_finite_coordinates() {
        let c = SyntheticCursor::new();
        // Negative coordinates are valid for displays left/above primary.
        let st = c.show(-320.5, -10.0, None, None).unwrap();
        assert_eq!((st.x, st.y), (-320.5, -10.0));

        for bad in [f64::NAN, f64::INFINITY, f64::NEG_INFINITY] {
            let e = c.show(bad, 10.0, None, None).unwrap_err();
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
            let e = c.show(10.0, bad, None, None).unwrap_err();
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
            let e = c.move_to(bad, 0.0, None, None).unwrap_err();
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
            let e = c.click(Some(0.0), Some(bad), None).unwrap_err();
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::BadRequest, Some("badParams"))
            );
        }

        let half = c.click(Some(10.0), None, None).unwrap_err();
        assert_eq!(half.code, ErrorCode::BadRequest);
        assert_eq!(half.reason.as_deref(), Some("badParams"));
    }

    #[test]
    fn validates_hex_color() {
        assert!(validate_hex_color("FF7246").is_ok());
        assert!(validate_hex_color("00aabb").is_ok());
        for bad in ["", "FFF", "#FF7246", "FF724600", "GGGGGG", "12345z"] {
            let e = validate_hex_color(bad).unwrap_err();
            assert_eq!(e.code, ErrorCode::BadRequest, "{bad}");
            assert_eq!(e.reason.as_deref(), Some("badParams"), "{bad}");
        }

        let c = SyntheticCursor::new();
        let e = c
            .show(
                10.0,
                20.0,
                None,
                Some(CursorAppearance {
                    color: Some("nothex".into()),
                    ..Default::default()
                }),
            )
            .unwrap_err();
        assert_eq!(
            (e.code, e.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );
        assert!(!c.state().unwrap().visible);
    }

    #[test]
    fn synthetic_cursor_transitions_and_serialization() {
        let c = SyntheticCursor::new();
        assert!(c.is_simulated());
        let init = c.state().unwrap();
        assert!(!init.visible);
        assert_eq!(init.style, CursorStyle::Arc);
        assert_eq!(init.click_count, 0);
        assert!(init.simulated);

        let shown = c
            .show(
                100.0,
                200.0,
                Some(CursorStyle::Spring),
                Some(CursorAppearance {
                    color: Some("FF7246".into()),
                    label: Some("Working".into()),
                    glyph: Some("dot".into()),
                    animation: Some("pulse".into()),
                }),
            )
            .unwrap();
        assert!(shown.visible);
        assert_eq!((shown.x, shown.y), (100.0, 200.0));
        assert_eq!(shown.style, CursorStyle::Spring);
        assert_eq!(shown.appearance.color.as_deref(), Some("FF7246"));

        let moved = c
            .move_to(350.0, 420.0, Some(250), Some(CursorStyle::Straight))
            .unwrap();
        assert!(moved.visible);
        assert_eq!((moved.x, moved.y), (350.0, 420.0));
        assert_eq!(moved.style, CursorStyle::Straight);

        let c1 = c.click(None, None, None).unwrap();
        assert_eq!((c1.x, c1.y), (350.0, 420.0));
        assert_eq!(c1.click_count, 1);

        let c2 = c
            .click(Some(500.0), Some(600.0), Some(CursorStyle::Arc))
            .unwrap();
        assert_eq!((c2.x, c2.y), (500.0, 600.0));
        assert_eq!(c2.style, CursorStyle::Arc);
        assert_eq!(c2.click_count, 2);

        let hidden = c.hide().unwrap();
        assert!(!hidden.visible);
        assert_eq!(hidden.click_count, 2);

        let wire = serde_json::to_value(&c2).unwrap();
        assert_eq!(wire["style"], "arc");
        assert_eq!(wire["clickCount"], 2);
        assert_eq!(wire["simulated"], true);
        assert_eq!(wire["appearance"]["label"], "Working");
    }
}
