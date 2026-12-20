//! Group `display` host side: `display.list`, `display.pick`, `display.capture` (legacy inline <=180k)
//! and `display.snapshot` / `display.snapshotRelease` (`display.snapshot.v1`, two-stage binary transport).
use crate::server::Approve;
use monio_native_core::display::{
    CAPABILITY, DisplayInfo, DisplayProvider, Format, HOST_SNAPSHOT_BUDGET_BYTES, INLINE_MAX_BYTES,
    MAX_SNAPSHOT_BYTES, MAX_UNCLAIMED_SNAPSHOTS_PER_SESSION, Region, SNAPSHOT_ATTACH_WITHIN_MS,
    SnapshotBuffer, SnapshotEncoding, parse_region, resolve_region,
};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{Evidence, State, Status};
use monio_native_core::permissions_guide::{GrantState, Reading};
use monio_native_core::protocol::{b64, sha256_hex};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

/// Most displays one session can have approved at once.
const MAX_APPROVED: usize = 16;

struct StagedSnapshot {
    session_id: String,
    buffer: SnapshotBuffer,
    sha256: String,
    expires_at: Instant,
}

#[derive(Default)]
struct SnapshotState {
    staged: HashMap<String, StagedSnapshot>,
    reserved_bytes: u64,
    in_flight_bytes: u64,
}

impl SnapshotState {
    fn total_bytes(&self) -> u64 {
        self.reserved_bytes.saturating_add(self.in_flight_bytes)
    }

    fn prune_expired(&mut self, now: Instant) {
        let mut freed = 0u64;
        self.staged.retain(|_, item| {
            if item.expires_at <= now {
                freed = freed.saturating_add(item.buffer.bytes.len() as u64);
                false
            } else {
                true
            }
        });
        self.reserved_bytes = self.reserved_bytes.saturating_sub(freed);
    }

    fn session_count(&self, session_id: &str) -> usize {
        self.staged
            .values()
            .filter(|s| s.session_id == session_id)
            .count()
    }
}

pub struct SnapshotTransfer {
    pub snapshot_id: String,
    pub buffer: SnapshotBuffer,
    pub sha256: String,
    state: Arc<Mutex<SnapshotState>>,
    bytes: u64,
}

impl Drop for SnapshotTransfer {
    fn drop(&mut self) {
        let mut st = self.state.lock().unwrap();
        st.in_flight_bytes = st.in_flight_bytes.saturating_sub(self.bytes);
    }
}

pub struct StagedSnapshotMeta {
    pub snapshot_id: String,
    pub display_id: String,
    pub layout_generation: u64,
    pub region: Region,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub encoding: SnapshotEncoding,
    pub color_space: String,
    pub length: usize,
    pub captured_at_monotonic_ns: u64,
    pub sha256: String,
    pub attach_within_ms: u64,
    pub provider: &'static str,
    pub simulated: bool,
}

struct ReservationGuard<'a> {
    state: &'a Mutex<SnapshotState>,
    bytes: u64,
    armed: bool,
}

impl Drop for ReservationGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let mut st = self.state.lock().unwrap();
            st.reserved_bytes = st.reserved_bytes.saturating_sub(self.bytes);
        }
    }
}

pub struct DisplayHost {
    provider: Option<Arc<dyn DisplayProvider>>,
    /// session id -> display ids approved for that session (dies with the session).
    approved: Mutex<HashMap<String, HashSet<String>>>,
    layout_generation: AtomicU64,
    snapshots: Arc<Mutex<SnapshotState>>,
    next_snapshot_seq: AtomicU64,
}

impl DisplayHost {
    pub fn new(provider: Option<Arc<dyn DisplayProvider>>) -> Self {
        Self {
            provider,
            approved: Mutex::new(HashMap::new()),
            layout_generation: AtomicU64::new(1),
            snapshots: Arc::new(Mutex::new(SnapshotState::default())),
            next_snapshot_seq: AtomicU64::new(1),
        }
    }

    pub fn available(&self) -> bool {
        self.provider.is_some()
    }

    /// Read-only permission status for `screen.display.read` derived from the actual backend.
    /// Returns `None` when the backend is simulated so the caller can defer to the configured
    /// `PermissionProbe` (preserving `Evidence::Simulated` in tests/labs).
    /// Never prompts, never alters TCC, and never fabricates `granted`.
    pub fn permission_status(&self) -> Option<Status> {
        let Some(prov) = &self.provider else {
            return Some(Status {
                capability: CAPABILITY.into(),
                supported: false,
                state: State::Unsupported,
                evidence: Evidence::Inferred,
                owner: None,
                can_request: false,
                next_actions: vec![],
            });
        };
        if prov.is_simulated() {
            return None;
        }
        Some(match prov.screen_recording() {
            Some(true) => Status {
                capability: CAPABILITY.into(),
                supported: true,
                state: State::Granted,
                evidence: Evidence::OsQuery,
                owner: None,
                can_request: false,
                next_actions: vec![],
            },
            Some(false) => Status {
                capability: CAPABILITY.into(),
                supported: true,
                // Boolean preflight (CGPreflightScreenCaptureAccess) cannot distinguish denied
                // from never-asked; keep Status.state honest as `unknown` with `evidence: osQuery`.
                state: State::Unknown,
                evidence: Evidence::OsQuery,
                owner: None,
                can_request: false,
                next_actions: vec!["openSettings".into()],
            },
            None => Status {
                capability: CAPABILITY.into(),
                supported: true,
                state: State::Unknown,
                evidence: Evidence::Unknown,
                owner: None,
                can_request: false,
                next_actions: vec![],
            },
        })
    }

    /// Read-only `permissions_guide::Reading` for the `display` group.
    /// Uses `GrantState::NotGranted` when a boolean OS preflight returns `false`
    /// (since `CGPreflightScreenCaptureAccess` cannot distinguish denied from notDetermined).
    pub fn permission_reading(&self) -> Option<Reading> {
        let Some(prov) = &self.provider else {
            return Some(Reading {
                state: GrantState::Unsupported,
                evidence: Evidence::Inferred,
                source: "monio-host display backendUnavailable".into(),
            });
        };
        if prov.is_simulated() {
            return None;
        }
        let source = format!(
            "monio-host permissions.check({CAPABILITY}) [{}]",
            prov.name()
        );
        Some(match prov.screen_recording() {
            Some(true) => Reading {
                state: GrantState::Granted,
                evidence: Evidence::OsQuery,
                source,
            },
            Some(false) => Reading {
                state: GrantState::NotGranted,
                evidence: Evidence::OsQuery,
                source,
            },
            None => Reading {
                state: GrantState::Unknown,
                evidence: Evidence::Unknown,
                source,
            },
        })
    }

    pub fn forget_session(&self, id: &str) {
        self.approved.lock().unwrap().remove(id);
        let mut st = self.snapshots.lock().unwrap();
        let mut freed = 0u64;
        st.staged.retain(|_, item| {
            if item.session_id == id {
                freed = freed.saturating_add(item.buffer.bytes.len() as u64);
                false
            } else {
                true
            }
        });
        st.reserved_bytes = st.reserved_bytes.saturating_sub(freed);
    }

    pub fn describe(&self, v: &mut Value) {
        if let Some(p) = &self.provider {
            v["provider"] = json!(p.name());
            v["simulated"] = json!(p.is_simulated());
            v["screenRecording"] = json!(p.screen_recording());
        }
        v["detail"] = json!(
            "screenshot of a whole display or a region (`display.capture` inline, `display.snapshot` binary-v1); needs per-session display approval (`display.pick`)"
        );
    }

    fn provider(&self, stage: &str) -> Result<&Arc<dyn DisplayProvider>, RpcError> {
        self.provider.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "no display provider in this host",
            )
            .reason("backendUnavailable")
        })
    }

    fn find(&self, stage: &str, id: &str) -> Result<DisplayInfo, RpcError> {
        self.provider(stage)?
            .displays()?
            .into_iter()
            .find(|d| d.id == id)
            .ok_or_else(|| {
                RpcError::new(ErrorCode::NotFound, stage, "no display with this id")
                    .reason("unknownDisplay")
                    .next("display.list")
            })
    }

    pub(crate) fn find_with_gen(
        &self,
        stage: &str,
        id: &str,
    ) -> Result<(DisplayInfo, u64), RpcError> {
        let layout_gen = self.layout_generation.load(Ordering::SeqCst);
        let d = self.find(stage, id)?;
        Ok((d, layout_gen))
    }

    pub(crate) fn record_approved(
        &self,
        session: &str,
        method: &str,
        display_id: &str,
    ) -> Result<Value, RpcError> {
        let mut m = self.approved.lock().unwrap();
        let set = m.entry(session.to_string()).or_default();
        if set.len() >= MAX_APPROVED && !set.contains(display_id) {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                method,
                "too many approved displays",
            ));
        }
        set.insert(display_id.to_string());
        Ok(json!({"displayId": display_id, "approved": true}))
    }

    pub fn is_approved_display(&self, session: &str, id: &str) -> bool {
        self.is_approved(session, id)
    }

    fn is_approved(&self, session: &str, id: &str) -> bool {
        self.approved
            .lock()
            .unwrap()
            .get(session)
            .is_some_and(|s| s.contains(id))
    }

    /// `method` is `display.list`, `display.pick`, or `display.capture`.
    pub fn call(
        &self,
        method: &str,
        session: &str,
        approve: &Approve,
        p: &Value,
    ) -> Result<Value, RpcError> {
        match method {
            "display.list" => {
                let prov = self.provider(method)?;
                let layout_gen = self.layout_generation.load(Ordering::SeqCst);
                let v: Vec<Value> = prov
                    .displays()?
                    .iter()
                    .map(|d| {
                        json!({
                            "displayId": d.id, "primary": d.primary, "scale": d.scale,
                            "frame": {"x": d.frame[0], "y": d.frame[1], "w": d.frame[2], "h": d.frame[3]},
                            "pixelSize": {"w": d.pixel_size[0], "h": d.pixel_size[1]},
                            "approved": self.is_approved(session, &d.id),
                        })
                    })
                    .collect();
                Ok(json!({
                    "displays": v,
                    "layoutGeneration": layout_gen,
                    "provider": prov.name(),
                    "simulated": prov.is_simulated(),
                    "regionConvention": "display-local pixels, top-left origin"
                }))
            }
            "display.pick" => {
                let d = self.find(method, str_param(p, "displayId", method)?)?;
                // A whole display shows everything on it: only an explicit allow-all policy approves one.
                if !matches!(approve, Approve::All) {
                    return Err(RpcError::new(
                        ErrorCode::ConsentNeeded,
                        method,
                        "user has not approved this display",
                    )
                    .next("showHostConsent"));
                }
                let mut m = self.approved.lock().unwrap();
                let set = m.entry(session.to_string()).or_default();
                if set.len() >= MAX_APPROVED && !set.contains(&d.id) {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        method,
                        "too many approved displays",
                    ));
                }
                set.insert(d.id.clone());
                Ok(json!({"displayId": d.id, "approved": true}))
            }
            "display.capture" => self.capture(session, p),
            "display.snapshotRelease" => {
                let sid = str_param(p, "snapshotId", method)?;
                let released = self.release_snapshot(session, sid);
                Ok(json!({ "released": released, "snapshotId": sid }))
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown display method",
            )),
        }
    }

    fn capture(&self, session: &str, p: &Value) -> Result<Value, RpcError> {
        const M: &str = "display.capture";
        let prov = self.provider(M)?;
        let id = str_param(p, "displayId", M)?;
        let format = match p.get("format").and_then(Value::as_str) {
            None => Format::Png,
            Some(f) => Format::parse(f).ok_or_else(|| {
                RpcError::new(ErrorCode::BadRequest, M, "format must be png or jpeg")
                    .reason("badFormat")
            })?,
        };
        let max_bytes = match p.get("maxBytes") {
            None => INLINE_MAX_BYTES,
            Some(v) => match v.as_u64() {
                Some(n) if n > 0 => n.min(INLINE_MAX_BYTES),
                _ => {
                    return Err(RpcError::new(
                        ErrorCode::BadRequest,
                        M,
                        "maxBytes must be a positive integer",
                    )
                    .reason("badMaxBytes"));
                }
            },
        };
        let region = parse_region(p.get("region"))?;
        let d = self.find(M, id)?;
        if !self.is_approved(session, &d.id) {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                M,
                "display not approved for this session",
            )
            .reason("displayNotApproved")
            .next("display.pick"));
        }
        let r = resolve_region(&d, region)?;
        let shot = prov.capture(&d, r, format, max_bytes)?;
        if (shot.width, shot.height) != (r.w, r.h) {
            return Err(RpcError::new(
                ErrorCode::Internal,
                M,
                "provider returned an image of another size than the region",
            )
            .reason("backendUnavailable"));
        }
        if shot.bytes.len() as u64 > max_bytes {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                M,
                "image is larger than maxBytes; ask for a smaller region or jpeg",
            )
            .reason("maxBytesExceeded")
            .next("display.capture"));
        }
        Ok(json!({
            "displayId": d.id,
            "region": {"x": r.x, "y": r.y, "w": r.w, "h": r.h},
            "pixelSize": {"w": shot.width, "h": shot.height},
            "format": shot.format.name(), "mime": shot.format.mime(),
            "bytes": shot.bytes.len(), "maxBytes": max_bytes,
            "dataB64": b64(&shot.bytes),
            "provider": prov.name(), "simulated": prov.is_simulated(),
        }))
    }

    pub fn stage_snapshot(
        &self,
        host_epoch: &str,
        session: &str,
        p: &Value,
    ) -> Result<StagedSnapshotMeta, RpcError> {
        const M: &str = "display.snapshot";
        let prov = self.provider(M)?;
        let id = str_param(p, "displayId", M)?;
        if let Some(delivery) = p.get("delivery")
            && delivery.as_str() != Some("binary-v1")
        {
            return Err(
                RpcError::new(ErrorCode::BadRequest, M, "delivery must be `binary-v1`")
                    .reason("badParams"),
            );
        }
        let encoding = match p.get("encoding") {
            None => SnapshotEncoding::Png,
            Some(v) => v
                .as_str()
                .and_then(SnapshotEncoding::parse)
                .ok_or_else(|| {
                    RpcError::new(
                        ErrorCode::BadRequest,
                        M,
                        "encoding must be png or bgra8-premul",
                    )
                    .reason("badFormat")
                })?,
        };
        let max_bytes = match p.get("maxBytes") {
            None => MAX_SNAPSHOT_BYTES,
            Some(v) => match v.as_u64() {
                Some(n) if n > 0 && n <= MAX_SNAPSHOT_BYTES => n,
                Some(n) if n > MAX_SNAPSHOT_BYTES => {
                    return Err(RpcError::new(
                        ErrorCode::ResourceLimit,
                        M,
                        "maxBytes exceeds host snapshot limit",
                    )
                    .reason("maxBytesExceeded"));
                }
                _ => {
                    return Err(RpcError::new(
                        ErrorCode::BadRequest,
                        M,
                        "maxBytes must be a positive integer",
                    )
                    .reason("badMaxBytes"));
                }
            },
        };
        let current_gen = self.layout_generation.load(Ordering::SeqCst);
        if let Some(gen_val) = p.get("layoutGeneration") {
            let Some(req_gen) = gen_val.as_u64() else {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    M,
                    "layoutGeneration must be a non-negative integer",
                )
                .reason("badParams"));
            };
            if req_gen != current_gen {
                return Err(RpcError::new(
                    ErrorCode::StaleTarget,
                    M,
                    "display layout generation changed; call display.list again",
                )
                .reason("staleTarget")
                .next("display.list"));
            }
        }
        let region = parse_region(p.get("region")).map_err(|mut e| {
            e.stage = M.into();
            e
        })?;
        let d = self.find(M, id)?;
        if !self.is_approved(session, &d.id) {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                M,
                "display not approved for this session",
            )
            .reason("displayNotApproved")
            .next("display.pick"));
        }
        let r = resolve_region(&d, region).map_err(|mut e| {
            e.stage = M.into();
            e
        })?;

        // Conservative pre-reservation before allocating full frame buffers.
        let est_raw = (r.w as u64)
            .checked_mul(r.h as u64)
            .and_then(|px| px.checked_mul(4))
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::ResourceLimit,
                    M,
                    "snapshot dimensions overflow size limit",
                )
                .reason("maxBytesExceeded")
            })?;
        if est_raw > MAX_SNAPSHOT_BYTES {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                M,
                "snapshot dimensions exceed 160 MiB single-object ceiling",
            )
            .reason("maxBytesExceeded")
            .retryable());
        }

        let now = Instant::now();
        {
            let mut st = self.snapshots.lock().unwrap();
            st.prune_expired(now);
            if st.session_count(session) >= MAX_UNCLAIMED_SNAPSHOTS_PER_SESSION {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    M,
                    "too many unclaimed snapshots for this session",
                )
                .reason("tooManySnapshots")
                .retryable());
            }
            if st.total_bytes().saturating_add(est_raw) > HOST_SNAPSHOT_BUDGET_BYTES {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    M,
                    "host snapshot staging budget exceeded",
                )
                .reason("snapshotBudgetExceeded")
                .retryable());
            }
            st.reserved_bytes = st.reserved_bytes.saturating_add(est_raw);
        }
        let mut guard = ReservationGuard {
            state: &self.snapshots,
            bytes: est_raw,
            armed: true,
        };

        let buf = prov.snapshot(&d, r, encoding)?;
        if (buf.width, buf.height) != (r.w, r.h) {
            return Err(RpcError::new(
                ErrorCode::Internal,
                M,
                "provider returned an image of another size than requested",
            )
            .reason("backendUnavailable"));
        }
        if encoding == SnapshotEncoding::Bgra8Premul {
            let expected_row = (buf.width as u64).saturating_mul(4);
            let expected_len = (buf.stride as u64).checked_mul(buf.height as u64);
            if (buf.stride as u64) < expected_row || expected_len != Some(buf.bytes.len() as u64) {
                return Err(RpcError::new(
                    ErrorCode::Internal,
                    M,
                    "provider returned inconsistent BGRA stride/length",
                )
                .reason("backendUnavailable"));
            }
        }
        let actual_bytes = buf.bytes.len() as u64;
        if actual_bytes == 0 || actual_bytes > max_bytes || actual_bytes > MAX_SNAPSHOT_BYTES {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                M,
                "snapshot exceeds maxBytes ceiling",
            )
            .reason("maxBytesExceeded")
            .retryable());
        }

        let seq = self.next_snapshot_seq.fetch_add(1, Ordering::Relaxed);
        let snapshot_id = format!("{host_epoch}.snap-{seq}");
        let sha256 = sha256_hex(&buf.bytes);
        let meta = StagedSnapshotMeta {
            snapshot_id: snapshot_id.clone(),
            display_id: d.id,
            layout_generation: current_gen,
            region: r,
            width: buf.width,
            height: buf.height,
            stride: buf.stride,
            encoding: buf.encoding,
            color_space: buf.color_space.clone(),
            length: buf.bytes.len(),
            captured_at_monotonic_ns: buf.captured_at_monotonic_ns,
            sha256: sha256.clone(),
            attach_within_ms: SNAPSHOT_ATTACH_WITHIN_MS,
            provider: prov.name(),
            simulated: prov.is_simulated(),
        };

        let store_now = Instant::now();
        {
            let mut st = self.snapshots.lock().unwrap();
            st.reserved_bytes = st.reserved_bytes.saturating_sub(est_raw);
            if st.total_bytes().saturating_add(actual_bytes) > HOST_SNAPSHOT_BUDGET_BYTES {
                guard.armed = false;
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    M,
                    "host snapshot staging budget exceeded",
                )
                .reason("snapshotBudgetExceeded")
                .retryable());
            }
            st.reserved_bytes = st.reserved_bytes.saturating_add(actual_bytes);
            st.staged.insert(
                snapshot_id,
                StagedSnapshot {
                    session_id: session.to_string(),
                    buffer: buf,
                    sha256,
                    expires_at: store_now + Duration::from_millis(SNAPSHOT_ATTACH_WITHIN_MS),
                },
            );
            guard.armed = false;
        }
        Ok(meta)
    }

    pub fn take_snapshot(&self, session_id: &str, snapshot_id: &str) -> Option<SnapshotTransfer> {
        let mut st = self.snapshots.lock().unwrap();
        let now = Instant::now();
        st.prune_expired(now);
        let item = st.staged.get(snapshot_id)?;
        if item.session_id != session_id {
            return None;
        }
        let item = st.staged.remove(snapshot_id)?;
        let bytes = item.buffer.bytes.len() as u64;
        st.reserved_bytes = st.reserved_bytes.saturating_sub(bytes);
        st.in_flight_bytes = st.in_flight_bytes.saturating_add(bytes);
        Some(SnapshotTransfer {
            snapshot_id: snapshot_id.to_string(),
            buffer: item.buffer,
            sha256: item.sha256,
            state: self.snapshots.clone(),
            bytes,
        })
    }

    pub fn release_snapshot(&self, session_id: &str, snapshot_id: &str) -> bool {
        let mut st = self.snapshots.lock().unwrap();
        st.prune_expired(Instant::now());
        let Some(item) = st.staged.get(snapshot_id) else {
            return false;
        };
        if item.session_id != session_id {
            return false;
        }
        if let Some(removed) = st.staged.remove(snapshot_id) {
            st.reserved_bytes = st
                .reserved_bytes
                .saturating_sub(removed.buffer.bytes.len() as u64);
            return true;
        }
        false
    }
}

fn str_param<'a>(p: &'a Value, k: &str, stage: &str) -> Result<&'a str, RpcError> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| {
        RpcError::new(
            ErrorCode::BadRequest,
            stage,
            format!("missing string `{k}`"),
        )
    })
}

/// Maximum number of displays accepted from a helper `displays` reply.
const MAX_HELPER_DISPLAYS: usize = 32;

/// Strict parser for the `monio-display-helper` `displays` JSON reply:
/// `{"displays": [{"id", "x", "y", "w", "h", "pixelWidth", "pixelHeight", "scale", "primary"}]}`.
///
/// Mirrors `swift/Sources/MonioDisplayHelper/DisplayCore.swift` `json(_:)`.
/// Negative global `x` / `y` origins are valid for multi-display layouts;
/// missing, non-finite, or non-positive sizes/scales fail explicitly instead of
/// silently defaulting to `0.0` or `1.0`.
pub fn parse_helper_displays(v: &Value) -> Result<Vec<DisplayInfo>, RpcError> {
    let bad = |msg: String| {
        RpcError::new(
            ErrorCode::Internal,
            "display.list",
            format!("helper returned invalid display list: {msg}"),
        )
        .reason("backendUnavailable")
    };
    let arr = v
        .get("displays")
        .and_then(Value::as_array)
        .ok_or_else(|| bad("missing `displays` array".into()))?;
    let mut out = Vec::with_capacity(arr.len().min(MAX_HELPER_DISPLAYS));
    for (idx, d) in arr.iter().take(MAX_HELPER_DISPLAYS).enumerate() {
        let obj = d
            .as_object()
            .ok_or_else(|| bad(format!("displays[{idx}] is not an object")))?;
        let raw_id = obj
            .get("id")
            .and_then(Value::as_str)
            .ok_or_else(|| bad(format!("displays[{idx}] missing string `id`")))?;
        if raw_id.is_empty() || raw_id.chars().count() > 32 {
            return Err(bad(format!(
                "displays[{idx}] `id` must be 1..=32 characters"
            )));
        }
        let finite_f64 = |k: &str| -> Result<f64, RpcError> {
            let n = obj
                .get(k)
                .and_then(Value::as_f64)
                .ok_or_else(|| bad(format!("displays[{idx}] missing finite number `{k}`")))?;
            if !n.is_finite() {
                return Err(bad(format!("displays[{idx}] `{k}` is not finite")));
            }
            Ok(n)
        };
        let x = finite_f64("x")?;
        let y = finite_f64("y")?;
        let w = finite_f64("w")?;
        let h = finite_f64("h")?;
        if w <= 0.0 || h <= 0.0 {
            return Err(bad(format!(
                "displays[{idx}] dimensions must be positive (got w={w}, h={h})"
            )));
        }
        let pixel_dim = |k: &str| -> Result<u32, RpcError> {
            let n = obj
                .get(k)
                .and_then(Value::as_u64)
                .ok_or_else(|| bad(format!("displays[{idx}] missing integer `{k}`")))?;
            if n == 0 || n > u32::MAX as u64 {
                return Err(bad(format!(
                    "displays[{idx}] `{k}` must be in 1..={} (got {n})",
                    u32::MAX
                )));
            }
            Ok(n as u32)
        };
        let pixel_width = pixel_dim("pixelWidth")?;
        let pixel_height = pixel_dim("pixelHeight")?;
        let scale = finite_f64("scale")?;
        if scale <= 0.0 {
            return Err(bad(format!(
                "displays[{idx}] `scale` must be positive (got {scale})"
            )));
        }
        let primary = obj
            .get("primary")
            .and_then(Value::as_bool)
            .ok_or_else(|| bad(format!("displays[{idx}] missing boolean `primary`")))?;
        out.push(DisplayInfo {
            id: raw_id.to_string(),
            frame: [x, y, w, h],
            pixel_size: [pixel_width, pixel_height],
            scale,
            primary,
        });
    }
    Ok(out)
}

/// The capability every display method needs (re-exported so the server does not repeat the string).
pub const NEEDS: &str = CAPABILITY;

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::display::{Format, Shot, SyntheticDisplays};

    struct MockDisplayProvider {
        simulated: bool,
        screen_recording: Option<bool>,
    }

    impl DisplayProvider for MockDisplayProvider {
        fn name(&self) -> &'static str {
            if self.simulated {
                "synthetic"
            } else {
                "mock-sck"
            }
        }
        fn is_simulated(&self) -> bool {
            self.simulated
        }
        fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
            Ok(vec![])
        }
        fn capture(
            &self,
            _display: &DisplayInfo,
            _region: Region,
            _format: Format,
            _max_bytes: u64,
        ) -> Result<Shot, RpcError> {
            unreachable!()
        }
        fn screen_recording(&self) -> Option<bool> {
            self.screen_recording
        }
    }

    #[test]
    fn parse_helper_displays_matches_swift_display_core_output() {
        // Exact wire shape from Item 666 run2/display-helper-raw.txt
        let raw = json!({
            "id": 1,
            "displays": [
                {"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}
            ]
        });
        let ds = parse_helper_displays(&raw).unwrap();
        assert_eq!(ds.len(), 1);
        assert_eq!(ds[0].id, "1");
        assert_eq!(ds[0].frame, [0.0, 0.0, 1024.0, 768.0]);
        assert_eq!(ds[0].pixel_size, [2048, 1536]);
        assert_eq!(ds[0].scale, 2.0);
        assert!(ds[0].primary);
    }

    #[test]
    fn parse_helper_displays_supports_fractional_scale_and_negative_origin() {
        let raw = json!({
            "id": 2,
            "displays": [
                {"id": "1", "x": 0, "y": 0, "w": 1440, "h": 900, "pixelWidth": 2880, "pixelHeight": 1800, "scale": 2.0, "primary": true},
                {"id": "2", "x": -1920, "y": -120, "w": 1920, "h": 1080, "pixelWidth": 2880, "pixelHeight": 1620, "scale": 1.5, "primary": false},
                {"id": "3", "x": 1440.5, "y": -60.25, "w": 100.0, "h": 60.0, "pixelWidth": 150, "pixelHeight": 90, "scale": 1.5, "primary": false}
            ]
        });
        let ds = parse_helper_displays(&raw).unwrap();
        assert_eq!(ds.len(), 3);
        assert_eq!(ds[1].frame, [-1920.0, -120.0, 1920.0, 1080.0]);
        assert_eq!(ds[1].pixel_size, [2880, 1620]);
        assert_eq!(ds[1].scale, 1.5);
        assert!(!ds[1].primary);
        assert_eq!(ds[2].frame, [1440.5, -60.25, 100.0, 60.0]);
        assert_eq!(ds[2].scale, 1.5);
    }

    #[test]
    fn parse_helper_displays_rejects_missing_or_invalid_geometry_without_zeroing() {
        let cases = [
            ("missing displays", json!({"id": 1})),
            ("displays not array", json!({"displays": {}})),
            ("entry not object", json!({"displays": ["1"]})),
            (
                "nested frame without flat coords",
                json!({"displays": [{"id": "1", "frame": {"x": 0, "y": 0, "w": 1024, "h": 768}, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "missing x",
                json!({"displays": [{"id": "1", "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "missing y",
                json!({"displays": [{"id": "1", "x": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "missing w",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "missing h",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "zero w",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 0, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "negative h",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": -1, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "zero pixelWidth",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 0, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "zero pixelHeight",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 0, "scale": 2, "primary": true}]}),
            ),
            (
                "zero scale",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 0, "primary": true}]}),
            ),
            (
                "negative scale",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": -2.0, "primary": true}]}),
            ),
            (
                "missing scale",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "primary": true}]}),
            ),
            (
                "missing primary",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2}]}),
            ),
            (
                "empty id",
                json!({"displays": [{"id": "", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "pixelWidth overflow u32",
                json!({"displays": [{"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 4294967296u64, "pixelHeight": 1536, "scale": 2, "primary": true}]}),
            ),
            (
                "valid then invalid entry",
                json!({"displays": [
                    {"id": "1", "x": 0, "y": 0, "w": 1024, "h": 768, "pixelWidth": 2048, "pixelHeight": 1536, "scale": 2, "primary": true},
                    {"id": "2", "x": 1024, "y": 0, "w": 0, "h": 768, "pixelWidth": 1024, "pixelHeight": 768, "scale": 1, "primary": false}
                ]}),
            ),
        ];
        for (name, val) in cases {
            let err = parse_helper_displays(&val)
                .unwrap_err_or_else(|| panic!("expected parse error for case: {name}"));
            assert_eq!(err.code, ErrorCode::Internal, "{name}");
            assert_eq!(err.reason.as_deref(), Some("backendUnavailable"), "{name}");
        }
    }

    #[test]
    fn permission_status_and_reading_cover_all_backend_branches() {
        // No backend at runtime -> unsupported / inferred.
        let none_host = DisplayHost::new(None);
        let st = none_host.permission_status().unwrap();
        assert!(!st.supported);
        assert_eq!(st.state, State::Unsupported);
        assert_eq!(st.evidence, Evidence::Inferred);
        assert!(!st.can_request);
        let rd = none_host.permission_reading().unwrap();
        assert_eq!(rd.state, GrantState::Unsupported);
        assert_eq!(rd.evidence, Evidence::Inferred);

        // Simulated backend -> defers to caller probe (None).
        let sim_host = DisplayHost::new(Some(Arc::new(SyntheticDisplays::lab())));
        assert!(sim_host.permission_status().is_none());
        assert!(sim_host.permission_reading().is_none());

        // Real backend, OS preflight true -> granted / osQuery.
        let granted_host = DisplayHost::new(Some(Arc::new(MockDisplayProvider {
            simulated: false,
            screen_recording: Some(true),
        })));
        let st = granted_host.permission_status().unwrap();
        assert!(st.supported);
        assert_eq!(st.state, State::Granted);
        assert_eq!(st.evidence, Evidence::OsQuery);
        assert!(st.owner.is_none());
        assert!(!st.can_request);
        assert!(st.next_actions.is_empty());
        let rd = granted_host.permission_reading().unwrap();
        assert_eq!(rd.state, GrantState::Granted);
        assert_eq!(rd.evidence, Evidence::OsQuery);

        // Real backend, OS preflight false -> unknown / osQuery (status) & notGranted / osQuery (reading).
        let denied_host = DisplayHost::new(Some(Arc::new(MockDisplayProvider {
            simulated: false,
            screen_recording: Some(false),
        })));
        let st = denied_host.permission_status().unwrap();
        assert!(st.supported);
        assert_eq!(st.state, State::Unknown);
        assert_eq!(st.evidence, Evidence::OsQuery);
        assert!(!st.can_request);
        assert_eq!(st.next_actions, vec!["openSettings"]);
        let rd = denied_host.permission_reading().unwrap();
        assert_eq!(rd.state, GrantState::NotGranted);
        assert_eq!(rd.evidence, Evidence::OsQuery);

        // Real backend, OS query unavailable (None) -> unknown / unknown.
        let unknown_host = DisplayHost::new(Some(Arc::new(MockDisplayProvider {
            simulated: false,
            screen_recording: None,
        })));
        let st = unknown_host.permission_status().unwrap();
        assert!(st.supported);
        assert_eq!(st.state, State::Unknown);
        assert_eq!(st.evidence, Evidence::Unknown);
        assert!(st.next_actions.is_empty());
        let rd = unknown_host.permission_reading().unwrap();
        assert_eq!(rd.state, GrantState::Unknown);
        assert_eq!(rd.evidence, Evidence::Unknown);
    }

    trait ResultExt<T, E> {
        fn unwrap_err_or_else<F: FnOnce() -> E>(self, f: F) -> E;
    }
    impl<T: std::fmt::Debug, E> ResultExt<T, E> for Result<T, E> {
        fn unwrap_err_or_else<F: FnOnce() -> E>(self, f: F) -> E {
            match self {
                Err(e) => e,
                Ok(v) => {
                    let _ = f();
                    panic!("expected Err, got Ok({v:?})");
                }
            }
        }
    }
}
