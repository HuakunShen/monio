//! Recording manifest v1 (`manifest.json`), design 05 section 2.7.
//!
//! Tolerant decode: unknown keys are ignored, missing optional keys default, unknown enum strings
//! decode to `Other(String)` and round-trip unchanged. A document whose `schema` is not
//! `monio.recording` is refused (`NotAManifest`); a higher major `version` is refused
//! (`UnsupportedManifestVersion`). Key names are camelCase and shared with the Swift
//! `MonioRecordManifest` library; `shared-fixtures/` holds the vectors both sides test against.

use serde::de::Deserializer;
use serde::ser::Serializer;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

pub const SCHEMA: &str = "monio.recording";
pub const MANIFEST_VERSION: u32 = 1;

/// String enum that keeps unknown values (`Other`) and writes them back unchanged.
macro_rules! open_enum {
    ($(#[$m:meta])* $name:ident { $($var:ident => $s:literal),+ $(,)? }) => {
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
        Finalizing => "finalizing", Done => "done", Failed => "failed" });
open_enum!(TrackKind { Video => "video", Audio => "audio", Pointer => "pointer", Annotation => "annotation" });

impl Default for TrackKind {
    /// A missing kind is unknown, never a guessed kind.
    fn default() -> Self {
        Self::Other(String::new())
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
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

impl Default for Clock {
    fn default() -> Self {
        Self {
            base: "hostMonotonicNs".into(),
            host_epoch: String::new(),
            t0_host_ns: String::new(),
            helper_offset_ns: String::new(),
        }
    }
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
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift_corrected_frames: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub drift_correction_applied: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_count: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub coordinate_space: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_clicks: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub include_keys: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub annotation_compositing: Option<String>,
    /// Free-form source description (`{"type":"window","app":"Safari"}`); never a window title.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub source: Option<Value>,
    /// Whether the cursor is burned into the video pixels. Missing means treated as `true`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub cursor_in_video: Option<bool>,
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

/// `complete` is true only for a finalized `.rec`; `recovered` marks an adopted `.partial`.
/// Both false is a manifest still being written, and is never read as complete.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Manifest {
    pub schema: String,
    pub version: u32,
    pub recording_id: String,
    pub complete: bool,
    pub recovered: bool,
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
    pub drift_warning: bool,
    pub non_monotonic: u64,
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
            drift_warning: false,
            non_monotonic: 0,
            released_at: None,
            extensions: Map::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum DecodeError {
    /// Not JSON, or a field has the wrong JSON type.
    Malformed(String),
    /// `schema` is missing or is not `monio.recording` (Swift `ManifestError.notAManifest`).
    NotAManifest,
    /// `version` is higher than this decoder understands (`unsupportedManifestVersion`).
    UnsupportedManifestVersion(u32),
}

impl std::fmt::Display for DecodeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Malformed(m) => write!(f, "malformed manifest: {m}"),
            Self::NotAManifest => write!(f, "notAManifest"),
            Self::UnsupportedManifestVersion(v) => write!(f, "unsupportedManifestVersion: {v}"),
        }
    }
}
impl std::error::Error for DecodeError {}

/// One validation finding: a stable `code` (shared with Swift) and a human message.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Problem {
    pub code: &'static str,
    pub message: String,
}

impl Manifest {
    /// Tolerant decode (unknown keys ignored, missing optionals default). Refuses a non-monio schema
    /// and a higher major version. The order matches the Swift decoder: shape, then schema, then version.
    pub fn decode(json: &str) -> Result<Manifest, DecodeError> {
        let v: Value =
            serde_json::from_str(json).map_err(|e| DecodeError::Malformed(e.to_string()))?;
        Self::from_value(v)
    }
    pub fn from_value(v: Value) -> Result<Manifest, DecodeError> {
        let schema_ok = v.get("schema").and_then(Value::as_str) == Some(SCHEMA);
        let m: Manifest =
            serde_json::from_value(v).map_err(|e| DecodeError::Malformed(e.to_string()))?;
        if !schema_ok {
            return Err(DecodeError::NotAManifest);
        }
        if m.version > MANIFEST_VERSION {
            return Err(DecodeError::UnsupportedManifestVersion(m.version));
        }
        Ok(m)
    }
    pub fn encode(&self) -> String {
        serde_json::to_string_pretty(self).expect("manifest serializes")
    }

    /// Returns a list of problems; empty means valid.
    pub fn validate(&self) -> Vec<String> {
        self.problems().into_iter().map(|p| p.message).collect()
    }

    /// Sorted problem codes (what the shared `.expect.json` files list).
    pub fn problem_codes(&self) -> Vec<String> {
        let mut codes: Vec<String> = self.problems().iter().map(|p| p.code.to_string()).collect();
        codes.sort();
        codes
    }

    /// Validation findings with stable codes. Both languages emit the same codes for the same document.
    pub fn problems(&self) -> Vec<Problem> {
        let mut p: Vec<Problem> = Vec::new();
        let mut add = |code: &'static str, message: String| p.push(Problem { code, message });
        if self.schema != SCHEMA {
            add(
                "schema_mismatch",
                format!("schema must be {SCHEMA}, got {:?}", self.schema),
            );
        }
        if self.version == 0 || self.version > MANIFEST_VERSION {
            add(
                "version_unsupported",
                format!("version {} unsupported", self.version),
            );
        }
        if self.recording_id.is_empty() {
            add("recording_id_empty", "recordingId is empty".into());
        } else if !self
            .recording_id
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
        {
            add(
                "recording_id_invalid",
                "recordingId has characters outside [A-Za-z0-9_-]".into(),
            );
        }
        if self.created_at.is_empty() {
            add("created_at_empty", "createdAt is empty".into());
        }
        if !self.duration_sec.is_finite() || self.duration_sec < 0.0 {
            add(
                "duration_invalid",
                "durationSec must be finite and >= 0".into(),
            );
        }
        if !self.paused_sec.is_finite() || self.paused_sec < 0.0 {
            add("paused_invalid", "pausedSec must be finite and >= 0".into());
        }
        if !self.state.is_known() {
            add(
                "state_unknown",
                format!("unknown state {:?}", self.state.as_str()),
            );
        }
        // The `.rec` name is the real completeness signal; the flags must not contradict each other.
        if self.complete && self.recovered {
            add(
                "complete_and_recovered",
                "complete and recovered cannot both be true".into(),
            );
        }
        if self.complete && self.state != ManifestState::Done {
            add(
                "complete_state_not_done",
                "complete is true but state is not done".into(),
            );
        }
        for (i, s) in self.segments.iter().enumerate() {
            if !(s.media_start_sec.is_finite() && s.media_end_sec.is_finite())
                || s.media_end_sec < s.media_start_sec
            {
                add(
                    "segment_range",
                    format!("segments[{i}] has end before start"),
                );
            }
            for (k, v) in [
                ("hostStartNs", &s.host_start_ns),
                ("hostEndNs", &s.host_end_ns),
            ] {
                if !v.is_empty() && !is_ns(v) {
                    add(
                        "segment_ns_invalid",
                        format!("segments[{i}].{k} is not a decimal string"),
                    );
                }
            }
        }
        let mut seen = std::collections::HashSet::new();
        for (i, t) in self.tracks.iter().enumerate() {
            if t.id.is_empty() {
                add("track_id_empty", format!("tracks[{i}].id is empty"));
            } else if !seen.insert(t.id.clone()) {
                add(
                    "track_id_duplicate",
                    format!("tracks[{i}].id {:?} is duplicated", t.id),
                );
            }
            if !t.kind.is_known() {
                add(
                    "track_kind_unknown",
                    format!("tracks[{i}].kind {:?} unknown", t.kind.as_str()),
                );
            }
            if t.file.is_empty()
                || t.file.contains('/')
                || t.file.contains('\\')
                || t.file.contains("..")
            {
                add(
                    "track_file_invalid",
                    format!("tracks[{i}].file must be a plain file name"),
                );
            }
            for (k, v) in [
                ("firstHostNs", &t.first_host_ns),
                ("lastHostNs", &t.last_host_ns),
            ] {
                if let Some(v) = v
                    && !is_ns(v)
                {
                    add(
                        "track_ns_invalid",
                        format!("tracks[{i}].{k} is not a decimal string"),
                    );
                }
            }
        }
        if let Some(c) = &self.clock {
            for (k, v) in [
                ("t0HostNs", &c.t0_host_ns),
                ("helperOffsetNs", &c.helper_offset_ns),
            ] {
                if !v.is_empty() && !is_ns(v) {
                    add(
                        "clock_ns_invalid",
                        format!("clock.{k} is not a decimal string"),
                    );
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

pub const POINTER_SCHEMA: &str = "monio.pointer";
pub const POINTER_VERSION: u32 = 1;

open_enum!(
    /// Pointer sample event kind; unknown values round-trip verbatim in `Other`.
    PointerEventKind {
        Move => "move",
        Down => "down",
        Up => "up",
        Drag => "drag",
        Scroll => "scroll",
    }
);

impl Default for PointerEventKind {
    /// A missing event kind is unknown, never guessed.
    fn default() -> Self {
        Self::Other(String::new())
    }
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PointerSpace {
    pub kind: String,
    pub width_pt: f64,
    pub height_pt: f64,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PointerClick {
    pub t_ns: String,
    pub x: f64,
    pub y: f64,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PointerSample {
    pub t_ns: String,
    pub x: f64,
    pub y: f64,
    pub event: PointerEventKind,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub button: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub display_id: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub visible: Option<bool>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub kind: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct PointerTrackSidecar {
    pub schema: String,
    pub version: u32,
    pub coordinate_space: String,
    pub include_clicks: bool,
    pub include_keys: bool,
    pub samples: Vec<PointerSample>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub space: Option<PointerSpace>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub sample_hz: Option<f64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub clicks: Option<Vec<PointerClick>>,
}

impl Default for PointerTrackSidecar {
    fn default() -> Self {
        Self {
            schema: Self::SCHEMA.into(),
            version: Self::VERSION,
            coordinate_space: String::new(),
            include_clicks: false,
            include_keys: false,
            samples: vec![],
            space: None,
            sample_hz: None,
            clicks: None,
        }
    }
}

impl PointerTrackSidecar {
    pub const SCHEMA: &'static str = POINTER_SCHEMA;
    pub const VERSION: u32 = POINTER_VERSION;

    pub fn new(coordinate_space: impl Into<String>) -> Self {
        Self {
            coordinate_space: coordinate_space.into(),
            ..Self::default()
        }
    }

    /// Tolerant decode (unknown keys ignored, missing optionals default). Refuses a non-pointer
    /// schema and a higher major version (`version > 1`).
    pub fn from_json_slice(bytes: &[u8]) -> Result<Self, DecodeError> {
        let v: Value =
            serde_json::from_slice(bytes).map_err(|e| DecodeError::Malformed(e.to_string()))?;
        Self::from_value(v)
    }

    pub fn decode(json: &str) -> Result<Self, DecodeError> {
        Self::from_json_slice(json.as_bytes())
    }

    pub fn from_value(v: Value) -> Result<Self, DecodeError> {
        let schema_ok = v.get("schema").and_then(Value::as_str) == Some(Self::SCHEMA);
        let s: Self =
            serde_json::from_value(v).map_err(|e| DecodeError::Malformed(e.to_string()))?;
        if !schema_ok {
            return Err(DecodeError::NotAManifest);
        }
        if s.version > Self::VERSION {
            return Err(DecodeError::UnsupportedManifestVersion(s.version));
        }
        Ok(s)
    }

    pub fn to_json_vec(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).expect("pointer track sidecar serializes")
    }

    pub fn encode(&self) -> String {
        serde_json::to_string_pretty(self).expect("pointer track sidecar serializes")
    }

    pub fn problems(&self) -> Vec<Problem> {
        let mut p: Vec<Problem> = Vec::new();
        let mut add = |code: &'static str, message: String| p.push(Problem { code, message });
        if self.schema != Self::SCHEMA {
            add(
                "schema_mismatch",
                format!("schema must be {}, got {:?}", Self::SCHEMA, self.schema),
            );
        }
        if self.version == 0 || self.version > Self::VERSION {
            add(
                "version_unsupported",
                format!("version {} unsupported", self.version),
            );
        }
        if self.coordinate_space.is_empty() {
            add("coordinate_space_empty", "coordinateSpace is empty".into());
        }
        if let Some(space) = &self.space
            && !(space.width_pt.is_finite()
                && space.width_pt > 0.0
                && space.height_pt.is_finite()
                && space.height_pt > 0.0)
        {
            add(
                "space_invalid",
                "space must have finite positive widthPt and heightPt".into(),
            );
        }
        for (i, s) in self.samples.iter().enumerate() {
            if !is_ns(&s.t_ns) {
                add(
                    "sample_ns_invalid",
                    format!("samples[{i}].tNs is not a decimal string"),
                );
            }
            if !s.x.is_finite() || !s.y.is_finite() {
                add(
                    "sample_coord_invalid",
                    format!("samples[{i}] has non-finite coordinates"),
                );
            }
            if !s.event.is_known() {
                add(
                    "sample_event_unknown",
                    format!("samples[{i}].event {:?} unknown", s.event.as_str()),
                );
            }
        }
        if let Some(clicks) = &self.clicks {
            for (i, c) in clicks.iter().enumerate() {
                if !is_ns(&c.t_ns) {
                    add(
                        "click_ns_invalid",
                        format!("clicks[{i}].tNs is not a decimal string"),
                    );
                }
                if !c.x.is_finite() || !c.y.is_finite() {
                    add(
                        "click_coord_invalid",
                        format!("clicks[{i}] has non-finite coordinates"),
                    );
                }
            }
        }
        p
    }

    pub fn validate(&self) -> Vec<String> {
        self.problems().into_iter().map(|p| p.message).collect()
    }

    pub fn problem_codes(&self) -> Vec<String> {
        let mut codes: Vec<String> = self.problems().iter().map(|p| p.code.to_string()).collect();
        codes.sort();
        codes
    }
}
