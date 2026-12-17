//! Recording manifest v1 (`manifest.json`), design 05 section 2.7.
//!
//! Tolerant decode: unknown keys are ignored, missing optional keys default, unknown enum strings
//! decode to `Other(String)` and round-trip unchanged. A higher major `version` is refused.
//! Key names are camelCase and shared with the Swift `MonioRecordManifest` library (see README).

use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SCHEMA: &str = "monio.recording";
pub const MANIFEST_VERSION: u32 = 1;

/// String enum that keeps unknown values (`Other`) and writes them back unchanged.
macro_rules! open_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:literal),+ $(,)? } default $def:ident) => {
        $(#[$m])*
        #[derive(Debug, Clone, PartialEq, Eq)]
        pub enum $name { $($var,)+ Other(String) }
        impl $name {
            pub fn as_str(&self) -> &str {
                match self { $(Self::$var => $s,)+ Self::Other(s) => s.as_str() }
            }
            pub fn from_name(s: &str) -> Self {
                match s { $($s => Self::$var,)+ other => Self::Other(other.to_string()) }
            }
            pub fn is_known(&self) -> bool { !matches!(self, Self::Other(_)) }
        }
        impl Default for $name { fn default() -> Self { Self::$def } }
        impl Serialize for $name {
            fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> { s.serialize_str(self.as_str()) }
        }
        impl<'de> Deserialize<'de> for $name {
            fn deserialize<D: Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
                let s = String::deserialize(d)?;
                Ok(Self::from_name(&s))
            }
        }
    };
}

open_enum!(
    /// Recording lifecycle state as written in the manifest.
    ManifestState { Idle => "idle", Starting => "starting", Recording => "recording", Paused => "paused",
        Finalizing => "finalizing", Done => "done", Failed => "failed" } default Idle);
open_enum!(
    /// `complete` for a finalized `.rec`, `recoveredPartial` for an adopted `.partial`.
    Completeness { Complete => "complete", RecoveredPartial => "recoveredPartial" } default RecoveredPartial);
open_enum!(TrackKind { Video => "video", Audio => "audio" } default Video);

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Clock {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub base: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_epoch: String,
    /// Decimal string (JSON-safe nanoseconds).
    #[serde(skip_serializing_if = "String::is_empty")]
    pub t0_host_ns: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub helper_offset_ns: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Segment {
    pub media_start_sec: f64,
    pub media_end_sec: f64,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_start_ns: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub host_end_ns: String,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Track {
    pub id: String,
    pub kind: TrackKind,
    pub file: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub track_index: Option<u32>,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub codec: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub width: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub height: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub fps_nominal: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames_written: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub frames_dropped: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_rate: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub channels: Option<u32>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chunks_dropped: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub first_host_ns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_host_ns: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last_host_frame: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift_ppm: Option<f64>,
    /// Free-form source description (`{"type":"window","app":"Safari"}`); never a window title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Limits {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_duration_sec: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_bytes: Option<u64>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Producer {
    #[serde(skip_serializing_if = "String::is_empty")]
    pub monio: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub helper: String,
    #[serde(skip_serializing_if = "String::is_empty")]
    pub os: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Manifest {
    pub schema: String,
    pub version: u32,
    pub recording_id: String,
    pub complete: bool,
    pub recovered: bool,
    /// Convenience duplicate of `complete`/`recovered` (task R1); validation checks they agree.
    pub completeness: Completeness,
    pub state: ManifestState,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub reason: Option<String>,
    pub created_at: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clock: Option<Clock>,
    pub duration_sec: f64,
    pub paused_sec: f64,
    pub segments: Vec<Segment>,
    pub tracks: Vec<Track>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub limits: Option<Limits>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub producer: Option<Producer>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub released_at: Option<String>,
    pub extensions: Map<String, Value>,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            schema: SCHEMA.into(),
            version: MANIFEST_VERSION,
            recording_id: String::new(),
            complete: false,
            recovered: false,
            completeness: Completeness::RecoveredPartial,
            state: ManifestState::Idle,
            reason: None,
            created_at: String::new(),
            clock: None,
            duration_sec: 0.0,
            paused_sec: 0.0,
            segments: vec![],
            tracks: vec![],
            limits: None,
            producer: None,
            released_at: None,
            extensions: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not JSON, or a field has the wrong JSON type.
    Malformed(String),
    /// `version` is higher than this decoder understands (`unsupportedManifestVersion`).
    UnsupportedManifestVersion(u32),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "malformed manifest: {m}"),
            Self::UnsupportedManifestVersion(v) => write!(f, "unsupportedManifestVersion: {v}"),
        }
    }
}
impl std::error::Error for DecodeError {}

impl Manifest {
    /// Tolerant decode (unknown keys ignored, missing optionals default). Refuses a higher major version.
    pub fn decode(json: &str) -> Result<Manifest, DecodeError> {
        let v: Value =
            serde_json::from_str(json).map_err(|e| DecodeError::Malformed(e.to_string()))?;
        Self::from_value(v)
    }
    pub fn from_value(v: Value) -> Result<Manifest, DecodeError> {
        if let Some(ver) = v.get("version").and_then(Value::as_u64)
            && ver > MANIFEST_VERSION as u64
        {
            return Err(DecodeError::UnsupportedManifestVersion(
                ver.min(u32::MAX as u64) as u32,
            ));
        }
        serde_json::from_value(v).map_err(|e| DecodeError::Malformed(e.to_string()))
    }
    pub fn encode(&self) -> String {
        serde_json::to_string_pretty(self).expect("manifest serializes")
    }

    /// Returns a list of problems; empty means valid.
    pub fn validate(&self) -> Vec<String> {
        let mut p = Vec::new();
        if self.schema != SCHEMA {
            p.push(format!("schema must be {SCHEMA}, got {:?}", self.schema));
        }
        if self.version == 0 || self.version > MANIFEST_VERSION {
            p.push(format!("version {} unsupported", self.version));
        }
        if self.recording_id.is_empty() {
            p.push("recordingId is empty".into());
        } else if !self
            .recording_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            p.push("recordingId has characters outside [A-Za-z0-9_-]".into());
        }
        if self.created_at.is_empty() {
            p.push("createdAt is empty".into());
        }
        if !self.duration_sec.is_finite() || self.duration_sec < 0.0 {
            p.push("durationSec must be finite and >= 0".into());
        }
        if !self.paused_sec.is_finite() || self.paused_sec < 0.0 {
            p.push("pausedSec must be finite and >= 0".into());
        }
        if !self.state.is_known() {
            p.push(format!("unknown state {:?}", self.state.as_str()));
        }
        if !self.completeness.is_known() {
            p.push(format!(
                "unknown completeness {:?}",
                self.completeness.as_str()
            ));
        }
        // The `.rec` name is the real completeness signal; these flags must agree with each other.
        if self.complete {
            if self.completeness != Completeness::Complete {
                p.push("complete is true but completeness is not complete".into());
            }
            if self.state != ManifestState::Done {
                p.push("complete is true but state is not done".into());
            }
            if self.recovered {
                p.push("complete and recovered cannot both be true".into());
            }
        } else if self.completeness == Completeness::Complete {
            p.push("completeness is complete but complete is false".into());
        }
        if self.recovered && self.completeness != Completeness::RecoveredPartial {
            p.push("recovered is true but completeness is not recoveredPartial".into());
        }
        for (i, s) in self.segments.iter().enumerate() {
            if !(s.media_start_sec.is_finite() && s.media_end_sec.is_finite())
                || s.media_end_sec < s.media_start_sec
            {
                p.push(format!("segments[{i}] has end before start"));
            }
            for (k, v) in [
                ("hostStartNs", &s.host_start_ns),
                ("hostEndNs", &s.host_end_ns),
            ] {
                if !v.is_empty() && !is_ns(v) {
                    p.push(format!("segments[{i}].{k} is not a decimal string"));
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for (i, t) in self.tracks.iter().enumerate() {
            if t.id.is_empty() {
                p.push(format!("tracks[{i}].id is empty"));
            } else if !seen.insert(t.id.clone()) {
                p.push(format!("tracks[{i}].id {:?} is duplicated", t.id));
            }
            if !t.kind.is_known() {
                p.push(format!("tracks[{i}].kind {:?} unknown", t.kind.as_str()));
            }
            if t.file.is_empty()
                || t.file.contains('/')
                || t.file.contains('\\')
                || t.file.contains("..")
            {
                p.push(format!("tracks[{i}].file must be a plain file name"));
            }
            for (k, v) in [
                ("firstHostNs", &t.first_host_ns),
                ("lastHostNs", &t.last_host_ns),
            ] {
                if let Some(v) = v
                    && !is_ns(v)
                {
                    p.push(format!("tracks[{i}].{k} is not a decimal string"));
                }
            }
        }
        if let Some(c) = &self.clock {
            for (k, v) in [
                ("t0HostNs", &c.t0_host_ns),
                ("helperOffsetNs", &c.helper_offset_ns),
            ] {
                if !v.is_empty() && !is_ns(v) {
                    p.push(format!("clock.{k} is not a decimal string"));
                }
            }
        }
        p
    }
}

/// Decimal integer string, optional leading '-'.
fn is_ns(s: &str) -> bool {
    let d = s.strip_prefix('-').unwrap_or(s);
    !d.is_empty() && d.chars().all(|c| c.is_ascii_digit())
}
