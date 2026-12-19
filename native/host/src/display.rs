//! Group `display` host side: `display.list`, `display.pick`, `display.capture` (legacy inline <=180k)
//! and `display.snapshot` / `display.snapshotRelease` (`display.snapshot.v1`, two-stage binary transport).
use crate::server::Approve;
use monio_native_core::display::{
    CAPABILITY, DisplayInfo, DisplayProvider, Format, HOST_SNAPSHOT_BUDGET_BYTES, INLINE_MAX_BYTES,
    MAX_SNAPSHOT_BYTES, MAX_UNCLAIMED_SNAPSHOTS_PER_SESSION, Region, SNAPSHOT_ATTACH_WITHIN_MS,
    SnapshotBuffer, SnapshotEncoding, parse_region, resolve_region,
};
use monio_native_core::error::{ErrorCode, RpcError};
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

/// The capability every display method needs (re-exported so the server does not repeat the string).
pub const NEEDS: &str = CAPABILITY;
