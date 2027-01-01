//! Group `trajectory` (design 05 section 3, slice R7): the pure part of an agent audit folder. Types, options,
//! limits, the `trajectory.json` manifest (schema `monio.trajectory` v1, tolerant decode), REDACTION and the file
//! writer. No OS code beyond plain file operations; the host decides who may start, stop, export or discard.
//!
//! Redaction rules (applied here, before any byte reaches the writer):
//! - Typed text and `set_value` values are stored as their LENGTH only (`textLength`, `valueLength`). The other
//!   design options (`sha256`, `plain`) are refused in this slice: a short secret's hash is guessable and `plain`
//!   would need a host-owner flag that does not exist yet (fail closed).
//! - A secure field: the action shows only the refusal; neither the text nor its length is kept.
//! - Single printable key presses without cmd/ctrl are typed text too: the key name is replaced by `keyRedacted`.
//! - UI trees and element results never carry `value` (only `valueLength`, and nothing for secure elements).
//! - Window titles are never stored (stricter than the design, which allows approved titles).
//! - Frame payloads of `capture.latest` are never stored; only the approved-window screenshot file is pixel data.
//! - Parameters and results are copied by an ALLOW-LIST per method: an unknown field is dropped, never copied.
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SCHEMA: &str = "monio.trajectory";
pub const VERSION: u32 = 1;
/// Host-owner ceilings (design 05 section 3 defaults).
pub const DEFAULT_MAX_TURNS: u64 = 500;
pub const DEFAULT_MAX_BYTES: u64 = 200 * 1024 * 1024;
/// Bytes always kept free so a turn that has already happened can still be written as a minimal stub.
pub const STUB_RESERVE: u64 = 1024;
/// Writer queue depth (turns). A full queue drops the turn and counts it; the act is never blocked.
pub const QUEUE_DEPTH: usize = 64;
/// Methods whose calls are turns (in call order, refused calls included).
pub const TURN_METHODS: &[&str] = &[
    "input.act",
    "ui.snapshot",
    "ui.element",
    "window.list",
    "targets.pick",
    "capture.latest",
];

#[derive(Debug, thiserror::Error, PartialEq, Eq)]
pub enum TrajError {
    #[error("io: {0}")]
    Io(String),
    #[error("insecure directory: {0}")]
    InsecureDir(&'static str),
    #[error("not supported: {0}")]
    NotSupported(&'static str),
    #[error("typed text policy not allowed: {0}")]
    TypedTextNotAllowed(&'static str),
    #[error("bad option: {0}")]
    BadOption(&'static str),
    #[error("limit above the host ceiling")]
    LimitAboveCeiling,
    #[error("unsupported manifest version {0}")]
    UnsupportedVersion(u32),
    #[error("bad manifest: {0}")]
    BadManifest(String),
    #[error("target exists")]
    Exists,
}

impl From<std::io::Error> for TrajError {
    fn from(e: std::io::Error) -> Self {
        TrajError::Io(e.kind().to_string())
    }
}

impl TrajError {
    /// Wire error code (`ErrorCode` spelling).
    pub fn code(&self) -> &'static str {
        match self {
            TrajError::NotSupported(_) => "unsupported",
            TrajError::TypedTextNotAllowed(_) => "notAuthorized",
            TrajError::BadOption(_) | TrajError::LimitAboveCeiling => "badRequest",
            TrajError::UnsupportedVersion(_) => "unsupported",
            TrajError::Exists => "conflict",
            _ => "internal",
        }
    }
    /// Machine-readable reason (never branch on message text).
    pub fn reason(&self) -> &'static str {
        match self {
            TrajError::Io(_) => "storageUnavailable",
            TrajError::InsecureDir(_) => "storageUnavailable",
            TrajError::NotSupported(_) => "notSupported",
            TrajError::TypedTextNotAllowed(_) => "typedTextNotAllowed",
            TrajError::BadOption(_) => "badParams",
            TrajError::LimitAboveCeiling => "limitAboveCeiling",
            TrajError::UnsupportedVersion(_) => "unsupportedManifestVersion",
            TrajError::BadManifest(_) => "badManifest",
            TrajError::Exists => "exists",
        }
    }
}

// ---------------------------------------------------------------- options and limits

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Screenshots {
    None,
    After,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tree {
    /// `{"snapshotId": ...}` only (default: the stricter of the two).
    Reference,
    /// The sanitized tree in `tree.json` (still without values).
    Inline,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Options {
    pub screenshots: Screenshots,
    pub tree: Tree,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            screenshots: Screenshots::After,
            tree: Tree::Reference,
        }
    }
}

impl Options {
    /// Session options of `trajectory.start` (`{"screenshots","typedText","tree"}`). Strict: an unknown key or
    /// value is refused, never ignored.
    pub fn parse(v: Option<&Value>) -> Result<Self, TrajError> {
        let mut o = Options::default();
        let Some(v) = v.filter(|v| !v.is_null()) else {
            return Ok(o);
        };
        let m = v
            .as_object()
            .ok_or(TrajError::BadOption("options must be an object"))?;
        for (k, val) in m {
            let s = val
                .as_str()
                .ok_or(TrajError::BadOption("option values are strings"))?;
            match (k.as_str(), s) {
                ("screenshots", "none") => o.screenshots = Screenshots::None,
                ("screenshots", "after") => o.screenshots = Screenshots::After,
                ("screenshots", "beforeAfter") => {
                    return Err(TrajError::NotSupported("screenshots beforeAfter"));
                }
                ("typedText", "lengthOnly") => {}
                ("typedText", "sha256") => return Err(TrajError::TypedTextNotAllowed("sha256")),
                ("typedText", "plain") => return Err(TrajError::TypedTextNotAllowed("plain")),
                ("tree", "reference") => o.tree = Tree::Reference,
                ("tree", "inline") => o.tree = Tree::Inline,
                _ => return Err(TrajError::BadOption("unknown option or value")),
            }
        }
        Ok(o)
    }
    pub fn to_manifest(self) -> ManifestOptions {
        ManifestOptions {
            screenshots: match self.screenshots {
                Screenshots::None => "none",
                Screenshots::After => "after",
            }
            .into(),
            typed_text: "lengthOnly".into(),
            tree: match self.tree {
                Tree::Reference => "reference",
                Tree::Inline => "inline",
            }
            .into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub max_turns: u64,
    pub max_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_turns: DEFAULT_MAX_TURNS,
            max_bytes: DEFAULT_MAX_BYTES,
        }
    }
}

impl Limits {
    /// A session may ask for lower limits, never higher; zero is refused (it would mean "no limit" to a reader).
    pub fn clamp(&self, turns: Option<u64>, bytes: Option<u64>) -> Result<Limits, TrajError> {
        let one = |req: Option<u64>, ceil: u64| match req {
            None => Ok(ceil),
            Some(0) => Err(TrajError::BadOption("limits must be positive")),
            Some(n) if n > ceil => Err(TrajError::LimitAboveCeiling),
            Some(n) => Ok(n),
        };
        let l = Limits {
            max_turns: one(turns, self.max_turns)?,
            max_bytes: one(bytes, self.max_bytes)?,
        };
        if l.max_bytes <= STUB_RESERVE {
            return Err(TrajError::BadOption(
                "maxBytes must exceed the stub reserve",
            ));
        }
        Ok(l)
    }
}

// ---------------------------------------------------------------- manifest

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, Default)]
#[serde(rename_all = "camelCase", default)]
pub struct ManifestOptions {
    pub screenshots: String,
    pub typed_text: String,
    pub tree: String,
}

/// The redaction policy that was in force, written into every manifest.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", default)]
pub struct Redaction {
    pub typed_text: String,
    pub secure_fields: String,
    pub values: String,
    pub single_keys: String,
    pub titles: String,
    pub pixels: String,
}

impl Default for Redaction {
    fn default() -> Self {
        Self {
            typed_text: "lengthOnly".into(),
            secure_fields: "refusalOnly".into(),
            values: "lengthOnly".into(),
            single_keys: "redacted".into(),
            titles: "omitted".into(),
            pixels: "approvedWindowScreenshotOnly".into(),
        }
    }
}

/// `trajectory.json` at the folder root. `complete` is true only after the host finalized the folder (stop or
/// export); a crashed host leaves `false`. Decoders ignore unknown fields and default missing optional ones; a higher
/// major `version` is refused.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Manifest {
    pub schema: String,
    pub version: u32,
    pub traj_id: String,
    #[serde(default)]
    pub started_at: String,
    #[serde(default)]
    pub host_epoch: String,
    #[serde(default)]
    pub options: ManifestOptions,
    #[serde(default)]
    pub redaction: Redaction,
    #[serde(default)]
    pub limits: Option<Limits>,
    #[serde(default)]
    pub turns: u64,
    #[serde(default)]
    pub bytes: u64,
    #[serde(default)]
    pub complete: bool,
    #[serde(default)]
    pub reason: Option<String>,
    #[serde(default)]
    pub dropped_turns: u64,
    #[serde(default)]
    pub refused_at_limit: u64,
    #[serde(default)]
    pub write_errors: u64,
    #[serde(default)]
    pub screenshots_dropped_from: Option<u64>,
    #[serde(default)]
    pub simulated: bool,
    #[serde(default)]
    pub extensions: Map<String, Value>,
}

impl Manifest {
    pub fn new(traj_id: &str, host_epoch: &str, options: Options, limits: Limits) -> Self {
        Self {
            schema: SCHEMA.into(),
            version: VERSION,
            traj_id: traj_id.into(),
            started_at: utc_now(),
            host_epoch: host_epoch.into(),
            options: options.to_manifest(),
            redaction: Redaction::default(),
            limits: Some(limits),
            turns: 0,
            bytes: 0,
            complete: false,
            reason: None,
            dropped_turns: 0,
            refused_at_limit: 0,
            write_errors: 0,
            screenshots_dropped_from: None,
            simulated: false,
            extensions: Map::new(),
        }
    }

    pub fn decode(s: &str) -> Result<Self, TrajError> {
        let v: Value =
            serde_json::from_str(s).map_err(|e| TrajError::BadManifest(e.to_string()))?;
        if v.get("schema").and_then(Value::as_str) != Some(SCHEMA) {
            return Err(TrajError::BadManifest("schema".into()));
        }
        let ver = v
            .get("version")
            .and_then(Value::as_u64)
            .ok_or_else(|| TrajError::BadManifest("version".into()))?;
        if ver > VERSION as u64 {
            return Err(TrajError::UnsupportedVersion(
                ver.min(u32::MAX as u64) as u32
            ));
        }
        serde_json::from_value(v).map_err(|e| TrajError::BadManifest(e.to_string()))
    }

    pub fn encode(&self) -> Vec<u8> {
        serde_json::to_vec_pretty(self).unwrap_or_default()
    }
}

/// RFC 3339 UTC timestamp without a date library.
pub fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

// ---------------------------------------------------------------- redaction

/// What the host knows about an element token at the time of the turn.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ElementInfo {
    pub role: String,
    pub label: Option<String>,
    pub secure: bool,
}

fn copy(src: &Value, dst: &mut Map<String, Value>, keys: &[&str]) {
    for k in keys {
        if let Some(v) = src.get(*k).filter(|v| !v.is_null()) {
            dst.insert((*k).into(), v.clone());
        }
    }
}

fn char_len(v: &Value) -> Option<usize> {
    v.as_str().map(|s| s.chars().count())
}

/// Parameters of one turn, by allow-list. `secure`: the turn targets a secure element (text and length dropped).
pub fn redact_params(method: &str, p: &Value, secure: bool) -> Value {
    let mut o = Map::new();
    match method {
        "input.act" => {
            copy(
                p,
                &mut o,
                &[
                    "op",
                    "target",
                    "elementToken",
                    "x",
                    "y",
                    "toX",
                    "toY",
                    "button",
                    "count",
                    "modifiers",
                    "dx",
                    "dy",
                    "allowForeground",
                    "cursorMode",
                ],
            );
            if !secure {
                if let Some(n) = p.get("text").and_then(char_len) {
                    o.insert("textLength".into(), json!(n));
                }
                if let Some(n) = p.get("value").and_then(char_len) {
                    o.insert("valueLength".into(), json!(n));
                }
            }
            if let Some(k) = p.get("key").and_then(Value::as_str) {
                let shortcut = p
                    .get("modifiers")
                    .and_then(Value::as_array)
                    .is_some_and(|m| m.iter().any(|x| x == "cmd" || x == "ctrl"));
                // A single printable key is typed text; a named key (return, tab, f1) or a shortcut is not.
                if (k.chars().count() > 1 && k.chars().all(|c| c.is_ascii_alphanumeric()))
                    || shortcut
                {
                    o.insert("key".into(), json!(k));
                } else {
                    o.insert("keyRedacted".into(), json!(true));
                }
            }
        }
        "ui.snapshot" => copy(p, &mut o, &["target", "maxDepth", "maxElements"]),
        "ui.element" => copy(p, &mut o, &["elementToken"]),
        "targets.pick" => copy(p, &mut o, &["target"]),
        "capture.latest" => copy(p, &mut o, &["subscription", "maxAgeMs"]),
        _ => {}
    }
    Value::Object(o)
}

fn is_element_protected(e: &Value) -> bool {
    let by_state = match e.get("secureState").and_then(Value::as_str) {
        Some("secure") => Some(true),
        Some("notSecure") => Some(false),
        Some(_) => return true,
        None => None,
    };
    let by_bool = e.get("secure").and_then(Value::as_bool);
    match (by_state, by_bool) {
        (Some(true), _) | (_, Some(true)) => true,
        (Some(false), _) | (None, Some(false)) => false,
        (None, None) => true,
    }
}

fn redact_element(e: &Value) -> Value {
    let mut o = Map::new();
    copy(
        e,
        &mut o,
        &[
            "elementToken",
            "index",
            "parent",
            "depth",
            "role",
            "subrole",
            "label",
            "frame",
            "actionable",
            "actions",
            "settable",
            "focused",
            "selected",
            "secure",
            "secureState",
        ],
    );
    let protected = is_element_protected(e);
    if protected {
        o.remove("settable");
    } else if let Some(n) = e.get("value").and_then(char_len) {
        o.insert("valueLength".into(), json!(n));
    }
    Value::Object(o)
}

/// Result of a successful turn, by allow-list. Returns `(summary for action.json, inline tree if any)`.
pub fn redact_result(method: &str, r: &Value, inline_tree: bool) -> (Value, Option<Value>) {
    let mut o = Map::new();
    let mut tree = None;
    match method {
        "input.act" => copy(
            r,
            &mut o,
            &[
                "op",
                "target",
                "delivery",
                "simulated",
                "cursorMode",
                "track",
            ],
        ),
        "ui.snapshot" => {
            copy(
                r,
                &mut o,
                &[
                    "snapshot",
                    "target",
                    "windowId",
                    "app",
                    "truncated",
                    "simulated",
                ],
            );
            let els = r.get("elements").and_then(Value::as_array);
            o.insert("elementCount".into(), json!(els.map_or(0, |e| e.len())));
            if inline_tree {
                let els: Vec<Value> = els
                    .map(|e| e.iter().map(redact_element).collect())
                    .unwrap_or_default();
                tree = Some(json!({"snapshot": r.get("snapshot"), "elements": els}));
            }
        }
        "ui.element" => {
            if let Value::Object(m) = redact_element(r) {
                o = m;
            }
            copy(r, &mut o, &["target"]);
        }
        "window.list" => {
            let wins: Vec<Value> = r
                .get("windows")
                .and_then(Value::as_array)
                .map(|w| {
                    w.iter()
                        .map(|w| {
                            let mut x = Map::new();
                            copy(
                                w,
                                &mut x,
                                &["windowId", "pid", "app", "onScreen", "target", "approved"],
                            );
                            Value::Object(x)
                        })
                        .collect()
                })
                .unwrap_or_default();
            o.insert("windows".into(), Value::Array(wins));
            copy(r, &mut o, &["simulated"]);
        }
        "targets.pick" => copy(r, &mut o, &["target", "app", "kind"]),
        "capture.latest" => {
            if let Some(m) = r.get("meta") {
                let mut x = Map::new();
                copy(
                    m,
                    &mut x,
                    &["seq", "format", "pixelSize", "status", "target"],
                );
                o.insert("meta".into(), Value::Object(x));
            }
        }
        _ => {}
    }
    (Value::Object(o), tree)
}

/// A refused turn: code and reason only (never the message text).
pub fn redact_error(code: &Value, reason: Option<&str>) -> Value {
    json!({"code": code, "reason": reason})
}

/// File extension for a screenshot payload format, or None when the format is not stored.
pub fn screenshot_ext(format: &str) -> Option<&'static str> {
    match format {
        "image/png" => Some("png"),
        "image/jpeg" => Some("jpg"),
        // SIMULATED provider: a small marker naming the source window, not pixels.
        "synthetic-bgra-marker" => Some("synthetic"),
        _ => None,
    }
}

// ---------------------------------------------------------------- turns and the writer

/// One turn, already redacted and serialized: the writer only copies these bytes to disk.
#[derive(Debug, Clone)]
pub struct TurnRecord {
    pub n: u64,
    pub action: Vec<u8>,
    pub tree: Option<Vec<u8>>,
    pub shot: Option<(&'static str, Arc<[u8]>)>,
}

impl TurnRecord {
    pub fn bytes(&self) -> u64 {
        (self.action.len()
            + self.tree.as_ref().map_or(0, Vec::len)
            + self.shot.as_ref().map_or(0, |s| s.1.len())) as u64
    }
}

pub fn safe_id(s: &str) -> bool {
    !s.is_empty() && s.len() <= 64 && s.bytes().all(|b| b.is_ascii_alphanumeric())
}

pub fn partial_dir(parent: &Path, id: &str) -> PathBuf {
    parent.join(format!("{id}.partial"))
}

pub fn export_dir(parent: &Path, id: &str) -> PathBuf {
    parent.join(format!("{id}.traj"))
}

pub fn turn_dir_name(n: u64) -> String {
    format!("turn-{n:04}")
}

#[cfg(unix)]
unsafe extern "C" {
    fn geteuid() -> u32;
}

/// Plain directory (not a symlink), owned by the current uid, mode 0700. Never changes anything.
#[cfg(unix)]
pub fn secure_dir_check(dir: &Path) -> Result<(), TrajError> {
    use std::os::unix::fs::MetadataExt;
    let md = std::fs::symlink_metadata(dir)?;
    if md.file_type().is_symlink() {
        return Err(TrajError::InsecureDir("symlink"));
    }
    if !md.is_dir() {
        return Err(TrajError::InsecureDir("notDirectory"));
    }
    // SAFETY: geteuid has no preconditions and cannot fail.
    if md.uid() != unsafe { geteuid() } {
        return Err(TrajError::InsecureDir("notOwner"));
    }
    if md.mode() & 0o077 != 0 {
        return Err(TrajError::InsecureDir("mode"));
    }
    Ok(())
}

#[cfg(not(unix))]
pub fn secure_dir_check(_dir: &Path) -> Result<(), TrajError> {
    Err(TrajError::NotSupported("secure directories need unix"))
}

/// Ids of leftover `<id>.partial` directories, sorted. NEVER deletes or renames anything.
pub fn list_partials(dir: &Path) -> Vec<String> {
    let mut out: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.filter_map(|e| e.ok())
                .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
                .filter_map(|e| {
                    let n = e.file_name().to_string_lossy().to_string();
                    n.strip_suffix(".partial")
                        .filter(|id| safe_id(id))
                        .map(String::from)
                })
                .collect()
        })
        .unwrap_or_default();
    out.sort();
    out
}

fn mkdir_private(p: &Path) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new().mode(0o700).create(p)
    }
    #[cfg(not(unix))]
    {
        std::fs::create_dir(p)
    }
}

fn write_new(p: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut o = std::fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    o.open(p)?.write_all(bytes)
}

/// Writes ONE trajectory folder. Created only by `TrajectoryWriter::open`, whose single caller is the host's
/// `trajectory.start` path (test `trajectory_one_call_site.rs`).
#[derive(Debug)]
pub struct TrajectoryWriter {
    root: PathBuf,
    pub manifest: Manifest,
}

impl TrajectoryWriter {
    /// Create `<parent>/<id>.partial/` (0700, must not exist) and its first manifest (`complete: false`).
    pub fn open(parent: &Path, manifest: Manifest) -> Result<Self, TrajError> {
        if !safe_id(&manifest.traj_id) {
            return Err(TrajError::BadOption("trajectory id"));
        }
        let root = partial_dir(parent, &manifest.traj_id);
        mkdir_private(&root).map_err(|e| {
            if e.kind() == std::io::ErrorKind::AlreadyExists {
                TrajError::Exists
            } else {
                e.into()
            }
        })?;
        let w = Self { root, manifest };
        w.write_manifest()?;
        Ok(w)
    }

    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `trajectory.json` via tmp + rename (a reader never sees half a manifest).
    pub fn write_manifest(&self) -> Result<(), TrajError> {
        let tmp = self.root.join("trajectory.json.tmp");
        let _ = std::fs::remove_file(&tmp);
        write_new(&tmp, &self.manifest.encode())?;
        std::fs::rename(&tmp, self.root.join("trajectory.json"))?;
        Ok(())
    }

    /// `turn-NNNN/action.json`, optional `tree.json` and `after.<ext>`. Counts the turn in the manifest.
    pub fn write_turn(&mut self, t: &TurnRecord) -> Result<(), TrajError> {
        let d = self.root.join(turn_dir_name(t.n));
        mkdir_private(&d)?;
        write_new(&d.join("action.json"), &t.action)?;
        if let Some(tree) = &t.tree {
            write_new(&d.join("tree.json"), tree)?;
        }
        if let Some((ext, b)) = &t.shot {
            write_new(&d.join(format!("after.{ext}")), b)?;
        }
        self.manifest.turns += 1;
        self.manifest.bytes += t.bytes();
        self.write_manifest()
    }
}

/// One atomic `rename(2)` of a finished folder; refuses to replace an existing one.
pub fn export_rename(partial: &Path, final_: &Path) -> Result<(), TrajError> {
    if std::fs::symlink_metadata(final_).is_ok() {
        return Err(TrajError::Exists);
    }
    std::fs::rename(partial, final_)?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn tmp(tag: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("traj-core-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn options_default_and_strict_parse() {
        let o = Options::parse(None).unwrap();
        assert_eq!(o.screenshots, Screenshots::After);
        assert_eq!(o.tree, Tree::Reference);
        let o = Options::parse(Some(
            &json!({"screenshots":"none","tree":"inline","typedText":"lengthOnly"}),
        ))
        .unwrap();
        assert_eq!((o.screenshots, o.tree), (Screenshots::None, Tree::Inline));
        assert_eq!(
            Options::parse(Some(&json!({"typedText":"plain"})))
                .unwrap_err()
                .reason(),
            "typedTextNotAllowed"
        );
        assert_eq!(
            Options::parse(Some(&json!({"typedText":"sha256"})))
                .unwrap_err()
                .reason(),
            "typedTextNotAllowed"
        );
        assert_eq!(
            Options::parse(Some(&json!({"screenshots":"beforeAfter"})))
                .unwrap_err()
                .reason(),
            "notSupported"
        );
        assert_eq!(
            Options::parse(Some(&json!({"bogus":"x"})))
                .unwrap_err()
                .reason(),
            "badParams"
        );
        assert!(Options::parse(Some(&json!("after"))).is_err());
    }

    #[test]
    fn limits_only_narrow() {
        let c = Limits {
            max_turns: 10,
            max_bytes: 10_000,
        };
        assert_eq!(c.clamp(None, None).unwrap(), c);
        assert_eq!(
            c.clamp(Some(3), Some(5000)).unwrap(),
            Limits {
                max_turns: 3,
                max_bytes: 5000
            }
        );
        assert_eq!(
            c.clamp(Some(11), None).unwrap_err(),
            TrajError::LimitAboveCeiling
        );
        assert_eq!(
            c.clamp(None, Some(10_001)).unwrap_err(),
            TrajError::LimitAboveCeiling
        );
        assert_eq!(c.clamp(Some(0), None).unwrap_err().reason(), "badParams");
        assert_eq!(
            c.clamp(None, Some(STUB_RESERVE)).unwrap_err().reason(),
            "badParams"
        );
    }

    #[test]
    fn manifest_round_trip_and_tolerant_decode() {
        let m = Manifest::new("abc123", "ep", Options::default(), Limits::default());
        let back = Manifest::decode(std::str::from_utf8(&m.encode()).unwrap()).unwrap();
        assert_eq!(back, m);
        // Unknown fields ignored, missing optional fields defaulted.
        let min = r#"{"schema":"monio.trajectory","version":1,"trajId":"x","future":{"a":1}}"#;
        let d = Manifest::decode(min).unwrap();
        assert_eq!((d.turns, d.complete, d.reason.clone()), (0, false, None));
        assert_eq!(d.redaction, Redaction::default());
        // Higher major refused; wrong schema refused.
        let v2 = r#"{"schema":"monio.trajectory","version":2,"trajId":"x"}"#;
        assert_eq!(
            Manifest::decode(v2).unwrap_err(),
            TrajError::UnsupportedVersion(2)
        );
        let other = r#"{"schema":"monio.recording","version":1,"trajId":"x"}"#;
        assert_eq!(Manifest::decode(other).unwrap_err().reason(), "badManifest");
    }

    #[test]
    fn typed_text_is_length_only_and_secure_has_nothing() {
        let p = json!({"op":"type","target":"t","text":"SECRET-ABC","elementToken":"s:1","extra":"LEAK"});
        let r = redact_params("input.act", &p, false);
        assert_eq!(r["textLength"], 10);
        let s = r.to_string();
        assert!(!s.contains("SECRET") && !s.contains("LEAK"), "{s}");
        let r = redact_params("input.act", &p, true);
        assert!(r.get("textLength").is_none());
        assert!(!r.to_string().contains("SECRET"));
        let r = redact_params(
            "input.act",
            &json!({"op":"set_value","value":"hunter2"}),
            false,
        );
        assert_eq!(r["valueLength"], 7);
        assert!(!r.to_string().contains("hunter2"));
    }

    #[test]
    fn single_printable_keys_are_redacted_named_keys_and_shortcuts_kept() {
        let k = |key: &str, m: Value| {
            redact_params(
                "input.act",
                &json!({"op":"key","key":key,"modifiers":m}),
                false,
            )
        };
        assert_eq!(k("a", json!([]))["keyRedacted"], true);
        assert!(k("a", json!([])).get("key").is_none());
        assert_eq!(k("A", json!(["shift"]))["keyRedacted"], true);
        assert_eq!(k("return", json!([]))["key"], "return");
        assert_eq!(k("c", json!(["cmd"]))["key"], "c");
        assert_eq!(k("é", json!([]))["keyRedacted"], true);
    }

    #[test]
    fn trees_and_elements_never_carry_values_or_titles() {
        let snap = json!({"snapshot":"s1","target":"t","windowId":"A","app":"App","title":"Secret Title",
            "elements":[{"elementToken":"s1:0","role":"AXTextField","label":"Name","value":"MARKER-1","secure":false,"secureState":"notSecure"},
                        {"elementToken":"s1:1","role":"AXTextField","label":"Password","value":"hunter2","secure":true,"secureState":"secure"},
                        {"elementToken":"s1:2","role":"AXTextField","label":"UnknownSec","value":"MAYBE","url":"https://secret.example/tok","settable":true,"secure":false,"secureState":"unknown"},
                        {"elementToken":"s1:3","role":"AXTextField","label":"MissingSec","value":"LEGACY","url":"https://secret.example/leg","settable":true}]});
        let (sum, tree) = redact_result("ui.snapshot", &snap, true);
        let all = format!("{sum}{}", tree.clone().unwrap());
        assert!(
            !all.contains("MARKER-1")
                && !all.contains("hunter2")
                && !all.contains("MAYBE")
                && !all.contains("LEGACY")
                && !all.contains("secret.example")
                && !all.contains("Secret Title"),
            "{all}"
        );
        let t_els = tree.unwrap()["elements"].as_array().unwrap().clone();
        assert_eq!(t_els[0]["valueLength"], 8);
        assert!(t_els[1].get("valueLength").is_none());
        assert!(t_els[2].get("valueLength").is_none());
        assert!(t_els[2].get("url").is_none());
        assert!(t_els[2].get("settable").is_none());
        assert_eq!(t_els[2]["secureState"], "unknown");
        assert!(t_els[3].get("valueLength").is_none());
        assert!(t_els[3].get("url").is_none());
        assert!(t_els[3].get("settable").is_none());
        assert_eq!(sum["elementCount"], 4);
        let (_, none) = redact_result("ui.snapshot", &snap, false);
        assert!(none.is_none());
        let wl = json!({"windows":[{"windowId":"A","app":"X","title":"T-SECRET","approved":true}]});
        assert!(
            !redact_result("window.list", &wl, false)
                .0
                .to_string()
                .contains("T-SECRET")
        );
        let cl = json!({"meta":{"seq":3,"format":"image/png"},"payloadB64":"UElYRUxT"});
        assert!(
            !redact_result("capture.latest", &cl, false)
                .0
                .to_string()
                .contains("UElYRUxT")
        );
    }

    #[test]
    fn writer_creates_private_folder_and_counts_turns() {
        let d = tmp("writer");
        let m = Manifest::new("aa11", "ep", Options::default(), Limits::default());
        let mut w = TrajectoryWriter::open(&d, m.clone()).unwrap();
        assert_eq!(
            TrajectoryWriter::open(&d, m).unwrap_err(),
            TrajError::Exists
        );
        w.write_turn(&TurnRecord {
            n: 1,
            action: b"{}".to_vec(),
            tree: Some(b"[]".to_vec()),
            shot: Some(("png", Arc::from(&b"PNG"[..]))),
        })
        .unwrap();
        let root = partial_dir(&d, "aa11");
        assert!(root.join("turn-0001/action.json").is_file());
        assert!(root.join("turn-0001/after.png").is_file());
        let m = Manifest::decode(&std::fs::read_to_string(root.join("trajectory.json")).unwrap())
            .unwrap();
        assert_eq!((m.turns, m.bytes), (1, 7));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(&root).unwrap().permissions().mode() & 0o777;
            assert_eq!(mode, 0o700);
        }
        assert_eq!(list_partials(&d), vec!["aa11".to_string()]);
        export_rename(&root, &export_dir(&d, "aa11")).unwrap();
        assert!(list_partials(&d).is_empty());
        let _ = std::fs::remove_dir_all(d);
    }

    #[test]
    fn writer_refuses_unsafe_ids() {
        let d = tmp("ids");
        for bad in ["../x", "a/b", "", "a.b"] {
            let m = Manifest::new(bad, "ep", Options::default(), Limits::default());
            assert!(TrajectoryWriter::open(&d, m).is_err(), "{bad}");
        }
        let _ = std::fs::remove_dir_all(d);
    }

    #[cfg(unix)]
    #[test]
    fn secure_dir_check_refuses_open_mode_and_symlink() {
        use std::os::unix::fs::PermissionsExt;
        let d = tmp("sec");
        let p = d.join("p");
        std::fs::create_dir(&p).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
        assert_eq!(
            secure_dir_check(&p).unwrap_err(),
            TrajError::InsecureDir("mode")
        );
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o700)).unwrap();
        secure_dir_check(&p).unwrap();
        std::os::unix::fs::symlink(&p, d.join("l")).unwrap();
        assert_eq!(
            secure_dir_check(&d.join("l")).unwrap_err(),
            TrajError::InsecureDir("symlink")
        );
        let _ = std::fs::remove_dir_all(d);
    }
}
