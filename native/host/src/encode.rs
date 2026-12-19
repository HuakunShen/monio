//! Host-side manager and `LineHelper` bridge for group `encode` (PARITY G16).
//!
//! - [`HelperEncoder`] spawns `monio-encode-helper` via [`LineHelper`] and decodes base64 Annex-B
//!   packets produced by the helper.
//! - [`EncodeHost`] enforces host-scoped encoder ids (`<host_id>.enc.<counter>`), session
//!   ownership isolation, concurrent encoder ceilings, `hostRestarted` rejection, and cleanup on
//!   session end or host shutdown.

use crate::line_helper::LineHelper;
use monio_native_core::encode::{
    AudioCodec, EncodeProfile, EncodedPacket, EncoderCapabilities, EncoderProvider, EncoderSession,
    MAX_FPS, MAX_HEIGHT, MAX_PULL_PACKETS, MAX_WIDTH, VideoCodec,
};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::protocol::{b64, host_scope, unb64};
use serde_json::{Value, json};
use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Default ceiling on concurrent active encoders on a host.
pub const DEFAULT_MAX_ENCODERS: usize = 2;
const MAX_STOPPED_RETAINED: usize = 32;
const HELPER_MAX_BATCH: usize = 30;
const CAPABILITIES_TIMEOUT: Duration = Duration::from_secs(3);
const START_TIMEOUT: Duration = Duration::from_secs(5);
const ENCODE_TIMEOUT: Duration = Duration::from_secs(5);
const CONTROL_TIMEOUT: Duration = Duration::from_secs(3);

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

// --------------------------------------------------------------------------- HelperEncoder

struct HelperPool {
    path: PathBuf,
    idle: Option<Arc<LineHelper>>,
    spawn_failed: bool,
}

/// Real encoder provider backed by `monio-encode-helper` over [`LineHelper`] line-JSON stdio.
pub struct HelperEncoder {
    pool: Mutex<HelperPool>,
}

impl HelperEncoder {
    /// Spawn `monio-encode-helper` immediately at `path`.
    pub fn spawn(path: &Path) -> std::io::Result<Self> {
        let helper = LineHelper::spawn(path, "encode")?;
        Ok(Self {
            pool: Mutex::new(HelperPool {
                path: path.to_path_buf(),
                idle: Some(Arc::new(helper)),
                spawn_failed: false,
            }),
        })
    }

    /// Configure a helper path to spawn lazily on first encode operation.
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            pool: Mutex::new(HelperPool {
                path: path.into(),
                idle: None,
                spawn_failed: false,
            }),
        }
    }

    fn peek_or_spawn(&self, stage: &str) -> Result<Arc<LineHelper>, RpcError> {
        let mut pool = lock(&self.pool);
        if let Some(h) = &pool.idle {
            return Ok(h.clone());
        }
        if pool.spawn_failed {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "encode helper is unavailable",
            )
            .reason("backendUnavailable"));
        }
        match LineHelper::spawn(&pool.path, "encode") {
            Ok(h) => {
                let arc = Arc::new(h);
                pool.idle = Some(arc.clone());
                Ok(arc)
            }
            Err(e) => {
                pool.spawn_failed = true;
                Err(RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to spawn encode helper: {e}"),
                )
                .reason("backendUnavailable"))
            }
        }
    }

    fn take_or_spawn(&self, stage: &str) -> Result<Arc<LineHelper>, RpcError> {
        let mut pool = lock(&self.pool);
        if let Some(h) = pool.idle.take() {
            return Ok(h);
        }
        if pool.spawn_failed {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "encode helper is unavailable",
            )
            .reason("backendUnavailable"));
        }
        match LineHelper::spawn(&pool.path, "encode") {
            Ok(h) => Ok(Arc::new(h)),
            Err(e) => {
                pool.spawn_failed = true;
                Err(RpcError::new(
                    ErrorCode::Unsupported,
                    stage,
                    format!("failed to spawn encode helper: {e}"),
                )
                .reason("backendUnavailable"))
            }
        }
    }
}

impl EncoderProvider for HelperEncoder {
    fn capabilities(&self) -> EncoderCapabilities {
        let Ok(helper) = self.peek_or_spawn("encode.capabilities") else {
            return unavailable_capabilities();
        };
        let Ok(v) = helper.call("capabilities", json!({}), CAPABILITIES_TIMEOUT) else {
            return unavailable_capabilities();
        };
        parse_capabilities_reply(&v)
    }

    fn start_session(&self, profile: &EncodeProfile) -> Result<Box<dyn EncoderSession>, RpcError> {
        profile.validate()?;
        let helper = self.take_or_spawn("encode.start")?;
        let window_id = profile
            .source_window_id
            .as_deref()
            .and_then(|s| s.parse::<u32>().ok())
            .filter(|&w| w > 0);
        let mut args = json!({
            "videoCodec": profile.video_codec.as_str(),
            "audioCodec": profile.audio_codec.map(AudioCodec::as_str),
            "width": profile.width,
            "height": profile.height,
            "fps": profile.fps,
            "bitrateKbps": profile.bitrate_kbps,
            "keyframeInterval": profile.keyframe_interval,
        });
        if let Some(wid) = window_id {
            args["windowId"] = json!(wid);
        }
        let v = helper.call("start", args, START_TIMEOUT)?;
        let helper_session_id = v
            .get("sessionId")
            .or_else(|| v.get("encoderId"))
            .and_then(Value::as_str)
            .unwrap_or("default")
            .to_string();
        Ok(Box::new(HelperEncoderSession {
            helper,
            helper_session_id,
            profile: profile.clone(),
            next_seq: 1,
            video_frames: 0,
            pending: VecDeque::new(),
            live: window_id.is_some(),
            stopped: false,
        }))
    }

    fn is_simulated(&self) -> bool {
        false
    }
}

struct HelperEncoderSession {
    helper: Arc<LineHelper>,
    helper_session_id: String,
    profile: EncodeProfile,
    next_seq: u64,
    video_frames: u64,
    pending: VecDeque<EncodedPacket>,
    live: bool,
    stopped: bool,
}

impl EncoderSession for HelperEncoderSession {
    fn pull_packets(&mut self, max_packets: usize) -> Result<Vec<EncodedPacket>, RpcError> {
        if self.stopped {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                "encode.pull",
                "encoder session is stopped",
            )
            .reason("encoderStopped"));
        }
        if max_packets == 0 {
            return Ok(Vec::new());
        }
        let cmd = if self.live {
            "encode_live"
        } else {
            "encode_synthetic"
        };
        let target = max_packets.min(MAX_PULL_PACKETS);
        let mut out = Vec::with_capacity(target);
        while out.len() < target {
            if let Some(pkt) = self.pending.pop_front() {
                out.push(pkt);
                continue;
            }
            let remaining = target - out.len();
            let batch = if self.profile.audio_codec.is_some() {
                remaining.div_ceil(2).min(HELPER_MAX_BATCH)
            } else {
                remaining.min(HELPER_MAX_BATCH)
            };
            let v = self.helper.call(
                cmd,
                json!({
                    "sessionId": self.helper_session_id,
                    "count": batch,
                    "maxPackets": remaining.min(HELPER_MAX_BATCH),
                }),
                ENCODE_TIMEOUT,
            )?;
            let items: Vec<&Value> = if let Some(arr) = v.get("packets").and_then(Value::as_array) {
                arr.iter().collect()
            } else if v.get("payloadB64").is_some() || v.get("dataB64").is_some() {
                vec![&v]
            } else {
                return Err(RpcError::new(
                    ErrorCode::Internal,
                    "encode.pull",
                    "helper returned malformed encode reply",
                )
                .reason("backendUnavailable"));
            };
            if items.is_empty() {
                break;
            }
            for item in items {
                let decoded = self.decode_packet(item)?;
                if out.len() < target {
                    out.push(decoded);
                } else {
                    self.pending.push_back(decoded);
                }
            }
        }
        Ok(out)
    }

    fn request_keyframe(&mut self) -> Result<(), RpcError> {
        if self.stopped {
            return Err(RpcError::new(
                ErrorCode::Stopped,
                "encode.keyframe",
                "encoder session is stopped",
            )
            .reason("encoderStopped"));
        }
        self.helper
            .call(
                "keyframe",
                json!({"sessionId": self.helper_session_id}),
                CONTROL_TIMEOUT,
            )
            .map(|_| ())
    }

    fn stop(&mut self) -> Result<(), RpcError> {
        if self.stopped {
            return Ok(());
        }
        self.stopped = true;
        self.pending.clear();
        self.helper
            .call(
                "stop",
                json!({"sessionId": self.helper_session_id}),
                CONTROL_TIMEOUT,
            )
            .map(|_| ())
    }
}

impl Drop for HelperEncoderSession {
    fn drop(&mut self) {
        if !self.stopped {
            let _ = self.stop();
        }
    }
}

impl HelperEncoderSession {
    fn decode_packet(&mut self, pkt: &Value) -> Result<EncodedPacket, RpcError> {
        let bad = || {
            RpcError::new(
                ErrorCode::Internal,
                "encode.pull",
                "helper returned invalid packet payload",
            )
            .reason("backendUnavailable")
        };
        let payload_str = pkt
            .get("payloadB64")
            .or_else(|| pkt.get("dataB64"))
            .and_then(Value::as_str)
            .ok_or_else(bad)?;
        let raw = unb64(payload_str).ok_or_else(bad)?;
        if let Some(declared) = pkt.get("byteLen").and_then(Value::as_u64)
            && usize::try_from(declared) != Ok(raw.len())
        {
            return Err(bad());
        }

        let seq = match pkt.get("seq").and_then(Value::as_u64) {
            Some(s) => {
                if s >= self.next_seq {
                    self.next_seq = s.saturating_add(1);
                }
                s
            }
            None => {
                let s = self.next_seq;
                self.next_seq += 1;
                s
            }
        };

        let track = pkt
            .get("track")
            .and_then(Value::as_str)
            .unwrap_or("video")
            .to_string();
        let codec = pkt
            .get("codec")
            .and_then(Value::as_str)
            .unwrap_or_else(|| {
                if track == "audio" {
                    self.profile.audio_codec.map_or("opus", AudioCodec::as_str)
                } else {
                    self.profile.video_codec.as_str()
                }
            })
            .to_string();

        let default_pts = self.video_frames * (1_000_000_000u64 / self.profile.fps as u64);
        if track == "video" {
            self.video_frames += 1;
        }
        let pts_ns =
            value_to_ns_string(pkt.get("ptsNs")).unwrap_or_else(|| default_pts.to_string());
        let dts_ns = value_to_ns_string(pkt.get("dtsNs")).unwrap_or_else(|| pts_ns.clone());
        let keyframe = pkt
            .get("keyframe")
            .and_then(Value::as_bool)
            .unwrap_or_else(|| track == "video" && has_annex_b_idr(&raw));

        Ok(EncodedPacket {
            seq,
            pts_ns,
            dts_ns,
            keyframe,
            codec,
            track,
            payload_b64: b64(&raw),
            byte_len: raw.len(),
        })
    }
}

fn value_to_ns_string(v: Option<&Value>) -> Option<String> {
    let v = v?;
    if let Some(s) = v.as_str() {
        return Some(s.to_string());
    }
    v.as_u64().map(|n| n.to_string())
}

fn has_annex_b_idr(bytes: &[u8]) -> bool {
    let mut i = 0;
    while i + 4 < bytes.len() {
        let sc = if bytes[i..].starts_with(&[0x00, 0x00, 0x00, 0x01]) {
            4
        } else if bytes[i..].starts_with(&[0x00, 0x00, 0x01]) {
            3
        } else {
            i += 1;
            continue;
        };
        let nal = bytes[i + sc];
        let h264_type = nal & 0x1F;
        let hevc_type = (nal >> 1) & 0x3F;
        if h264_type == 5 || (19..=21).contains(&hevc_type) {
            return true;
        }
        i += sc + 1;
    }
    false
}

fn unavailable_capabilities() -> EncoderCapabilities {
    EncoderCapabilities {
        video_codecs: Vec::new(),
        audio_codecs: Vec::new(),
        hardware_accelerated: false,
        max_width: 0,
        max_height: 0,
        max_fps: 0,
        simulated: false,
    }
}

fn parse_capabilities_reply(v: &Value) -> EncoderCapabilities {
    let video_codecs = v
        .get("videoCodecs")
        .or_else(|| v.get("codecs"))
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().and_then(VideoCodec::parse))
                .collect::<Vec<_>>()
        })
        .filter(|list| !list.is_empty())
        .unwrap_or_else(|| vec![VideoCodec::H264]);
    let audio_codecs = v
        .get("audioCodecs")
        .and_then(Value::as_array)
        .map(|arr| {
            arr.iter()
                .filter_map(|x| x.as_str().and_then(AudioCodec::parse))
                .collect::<Vec<_>>()
        })
        .unwrap_or_default();
    EncoderCapabilities {
        video_codecs,
        audio_codecs,
        hardware_accelerated: v
            .get("hardwareAccelerated")
            .or_else(|| v.get("hardware"))
            .and_then(Value::as_bool)
            .unwrap_or(true),
        max_width: v
            .get("maxWidth")
            .and_then(Value::as_u64)
            .map_or(MAX_WIDTH, |n| n.min(u32::MAX as u64) as u32),
        max_height: v
            .get("maxHeight")
            .and_then(Value::as_u64)
            .map_or(MAX_HEIGHT, |n| n.min(u32::MAX as u64) as u32),
        max_fps: v
            .get("maxFps")
            .and_then(Value::as_u64)
            .map_or(MAX_FPS, |n| n.min(u32::MAX as u64) as u32),
        simulated: v.get("simulated").and_then(Value::as_bool).unwrap_or(false),
    }
}

// --------------------------------------------------------------------------- EncodeHost

struct EncoderEntry {
    id: String,
    owner: String,
    profile: EncodeProfile,
    simulated: bool,
    stopped: AtomicBool,
    packets_pulled: AtomicU64,
    keyframes_requested: AtomicU64,
    session: Mutex<Box<dyn EncoderSession>>,
}

struct Table {
    host_id: Option<String>,
    next_id: u64,
    starting: usize,
    entries: HashMap<String, Arc<EncoderEntry>>,
    stopped_order: Vec<String>,
}

/// Host manager for group `encode` (G16): session-owned active encoders, ceilings, and lifecycle cleanup.
pub struct EncodeHost {
    provider: Option<Arc<dyn EncoderProvider>>,
    max_encoders: usize,
    closed: AtomicBool,
    table: Mutex<Table>,
}

impl EncodeHost {
    /// Construct an [`EncodeHost`] with the default concurrent encoder ceiling (`2`).
    pub fn new(provider: Option<Arc<dyn EncoderProvider>>) -> Self {
        Self {
            provider,
            max_encoders: DEFAULT_MAX_ENCODERS,
            closed: AtomicBool::new(false),
            table: Mutex::new(Table {
                host_id: None,
                next_id: 1,
                starting: 0,
                entries: HashMap::new(),
                stopped_order: Vec::new(),
            }),
        }
    }

    /// Construct an [`EncodeHost`] pinned to `host_id` so cross-process `hostRestarted` checks work
    /// even before the first encoder session is started.
    pub fn with_host_id(
        host_id: impl Into<String>,
        provider: Option<Arc<dyn EncoderProvider>>,
    ) -> Self {
        let host = Self::new(provider);
        lock(&host.table).host_id = Some(host_id.into());
        host
    }

    /// Override the maximum concurrent active encoders ceiling (minimum 1).
    pub fn with_max_encoders(mut self, max_encoders: usize) -> Self {
        self.max_encoders = max_encoders.max(1);
        self
    }

    /// Whether an encoder provider is configured and the host has not shut down.
    pub fn is_ready(&self) -> bool {
        self.provider.is_some() && !self.closed.load(Ordering::SeqCst)
    }

    /// Whether an encoder provider is configured (for `server.rs` group state checks).
    pub fn available(&self) -> bool {
        self.provider.is_some()
    }

    /// Populate `host.describe` metadata for group `encode`.
    pub fn describe(&self, v: &mut Value) {
        if let Some(p) = &self.provider {
            let caps = p.capabilities();
            v["provider"] = json!(if p.is_simulated() {
                "synthetic"
            } else {
                "helper"
            });
            v["simulated"] = json!(p.is_simulated());
            v["capabilities"] = json!(caps);
        }
        v["maxEncoders"] = json!(self.max_encoders);
        v["detail"] = json!("streaming video/audio encoder sessions");
    }

    fn provider(&self, stage: &str) -> Result<&Arc<dyn EncoderProvider>, RpcError> {
        self.provider.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::Unsupported,
                stage,
                "no encoder provider in this host",
            )
            .reason("backendUnavailable")
        })
    }

    fn check_host_scope(
        &self,
        stage: &str,
        session_id: &str,
        encoder_id: Option<&str>,
        params: &Value,
    ) -> Result<(), RpcError> {
        let t = lock(&self.table);
        let me = t.host_id.as_deref().or_else(|| host_scope(session_id));
        if let Some(me) = me {
            if let Some(pin) = params.get("hostId")
                && pin.as_str() != Some(me)
            {
                return Err(host_restarted(stage));
            }
            if let Some(id) = encoder_id
                && host_scope(id).is_some_and(|h| h != me)
            {
                return Err(host_restarted(stage));
            }
        }
        Ok(())
    }

    fn lookup(
        &self,
        stage: &str,
        session_id: &str,
        encoder_id: &str,
    ) -> Result<Arc<EncoderEntry>, RpcError> {
        let t = lock(&self.table);
        match t.entries.get(encoder_id) {
            Some(entry) if entry.owner == session_id => Ok(entry.clone()),
            _ => Err(unknown_encoder(stage)),
        }
    }

    /// Return backend capabilities as JSON.
    pub fn capabilities(&self) -> Result<Value, RpcError> {
        let prov = self.provider("encode.capabilities")?;
        let caps = prov.capabilities();
        serde_json::to_value(caps).map_err(|e| {
            RpcError::new(
                ErrorCode::Internal,
                "encode.capabilities",
                format!("failed to serialize encoder capabilities: {e}"),
            )
        })
    }

    /// Start a new encoder session owned by `session_id` under `host_id`.
    pub fn start_encoder(
        &self,
        session_id: &str,
        host_id: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        self.start_encoder_for_window(session_id, host_id, params, None)
    }

    /// Start a new encoder session, optionally bound to a live native `source_window_id`.
    pub fn start_encoder_for_window(
        &self,
        session_id: &str,
        host_id: &str,
        params: &Value,
        source_window_id: Option<String>,
    ) -> Result<Value, RpcError> {
        const STAGE: &str = "encode.start";
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, STAGE, "host is shutting down")
                    .reason("hostExit"),
            );
        }
        if let Some(pin) = params.get("hostId")
            && pin.as_str() != Some(host_id)
        {
            return Err(host_restarted(STAGE));
        }
        if host_scope(session_id).is_some_and(|h| h != host_id) {
            return Err(host_restarted(STAGE));
        }
        {
            let t = lock(&self.table);
            if let Some(me) = t.host_id.as_deref()
                && me != host_id
            {
                return Err(host_restarted(STAGE));
            }
        }

        let prov = self.provider(STAGE)?.clone();
        let mut profile = parse_profile(params, STAGE)?;
        profile.source_window_id = source_window_id;
        profile.validate_at(STAGE)?;

        // Reserve a concurrency slot before calling the provider without holding the mutex across I/O.
        {
            let mut t = lock(&self.table);
            if self.closed.load(Ordering::SeqCst) {
                return Err(
                    RpcError::new(ErrorCode::Stopped, STAGE, "host is shutting down")
                        .reason("hostExit"),
                );
            }
            let active = t
                .entries
                .values()
                .filter(|e| !e.stopped.load(Ordering::SeqCst))
                .count();
            if active + t.starting >= self.max_encoders {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    STAGE,
                    format!(
                        "maximum concurrent encoders ({}) reached",
                        self.max_encoders
                    ),
                )
                .reason("limitReached"));
            }
            t.starting += 1;
        }
        let _guard = StartGuard(&self.table);

        let mut session = prov.start_session(&profile)?;
        let simulated = prov.is_simulated();

        let mut t = lock(&self.table);
        if self.closed.load(Ordering::SeqCst) {
            drop(t);
            let _ = session.stop();
            return Err(
                RpcError::new(ErrorCode::Stopped, STAGE, "host is shutting down")
                    .reason("hostExit"),
            );
        }
        if t.host_id.is_none() {
            t.host_id = Some(host_id.to_string());
        }
        let counter = t.next_id;
        t.next_id += 1;
        let encoder_id = format!("{host_id}.enc.{counter}");
        let entry = Arc::new(EncoderEntry {
            id: encoder_id.clone(),
            owner: session_id.to_string(),
            profile: profile.clone(),
            simulated,
            stopped: AtomicBool::new(false),
            packets_pulled: AtomicU64::new(0),
            keyframes_requested: AtomicU64::new(0),
            session: Mutex::new(session),
        });
        t.entries.insert(encoder_id.clone(), entry);

        Ok(json!({
            "encoderId": encoder_id,
            "state": "running",
            "profile": profile,
            "simulated": simulated,
        }))
    }

    /// Pull encoded packets from an encoder owned by `session_id`.
    pub fn pull(&self, session_id: &str, params: &Value) -> Result<Value, RpcError> {
        const STAGE: &str = "encode.pull";
        let encoder_id = required_str(params, "encoderId", STAGE)?;
        self.check_host_scope(STAGE, session_id, Some(encoder_id), params)?;
        let prov = self.provider(STAGE)?;
        let max_packets = parse_max_packets(params, STAGE)?;
        let entry = self.lookup(STAGE, session_id, encoder_id)?;

        let mut sess = lock(&entry.session);
        if entry.stopped.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, STAGE, "encoder session is stopped")
                    .reason("encoderStopped"),
            );
        }
        let packets = sess.pull_packets(max_packets)?;
        entry
            .packets_pulled
            .fetch_add(packets.len() as u64, Ordering::SeqCst);
        Ok(json!({
            "encoderId": entry.id,
            "packets": packets,
            "count": packets.len(),
            "simulated": prov.is_simulated() || entry.simulated,
        }))
    }

    /// Request an immediate keyframe on an encoder owned by `session_id`.
    pub fn request_keyframe(&self, session_id: &str, params: &Value) -> Result<Value, RpcError> {
        const STAGE: &str = "encode.keyframe";
        let encoder_id = required_str(params, "encoderId", STAGE)?;
        self.check_host_scope(STAGE, session_id, Some(encoder_id), params)?;
        let _ = self.provider(STAGE)?;
        let entry = self.lookup(STAGE, session_id, encoder_id)?;

        let mut sess = lock(&entry.session);
        if entry.stopped.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, STAGE, "encoder session is stopped")
                    .reason("encoderStopped"),
            );
        }
        sess.request_keyframe()?;
        entry.keyframes_requested.fetch_add(1, Ordering::SeqCst);
        Ok(json!({
            "encoderId": entry.id,
            "keyframeRequested": true,
        }))
    }

    /// Stop an encoder owned by `session_id`. Idempotent once stopped.
    pub fn stop(&self, session_id: &str, params: &Value) -> Result<Value, RpcError> {
        const STAGE: &str = "encode.stop";
        let encoder_id = required_str(params, "encoderId", STAGE)?;
        self.check_host_scope(STAGE, session_id, Some(encoder_id), params)?;
        let _ = self.provider(STAGE)?;
        let entry = self.lookup(STAGE, session_id, encoder_id)?;

        let stop_res = {
            let mut sess = lock(&entry.session);
            if entry.stopped.swap(true, Ordering::SeqCst) {
                Ok(())
            } else {
                sess.stop()
            }
        };
        {
            let mut t = lock(&self.table);
            if !t.stopped_order.iter().any(|id| id == &entry.id) {
                t.stopped_order.push(entry.id.clone());
                while t.stopped_order.len() > MAX_STOPPED_RETAINED {
                    let old = t.stopped_order.remove(0);
                    if t.entries
                        .get(&old)
                        .is_some_and(|e| e.stopped.load(Ordering::SeqCst))
                    {
                        t.entries.remove(&old);
                    }
                }
            }
        }
        stop_res?;
        Ok(json!({
            "encoderId": entry.id,
            "state": "stopped",
            "stopped": true,
        }))
    }

    /// Inspect state of one encoder (`encoderId`) or all encoders owned by `session_id`.
    pub fn state(&self, session_id: &str, params: &Value) -> Result<Value, RpcError> {
        const STAGE: &str = "encode.state";
        let maybe_id = match params.get("encoderId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) => Some(s.as_str()),
            Some(_) => {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    STAGE,
                    "`encoderId` must be a string",
                )
                .reason("badParams"));
            }
        };
        self.check_host_scope(STAGE, session_id, maybe_id, params)?;
        let prov = self.provider(STAGE)?;

        if let Some(id) = maybe_id {
            let entry = self.lookup(STAGE, session_id, id)?;
            return Ok(entry_state_json(&entry));
        }

        let t = lock(&self.table);
        let mut encoders: Vec<Value> = t
            .entries
            .values()
            .filter(|e| e.owner == session_id)
            .map(|e| entry_state_json(e.as_ref()))
            .collect();
        encoders.sort_by(|a, b| a["encoderId"].as_str().cmp(&b["encoderId"].as_str()));
        let active_count = t
            .entries
            .values()
            .filter(|e| !e.stopped.load(Ordering::SeqCst))
            .count();
        Ok(json!({
            "activeCount": active_count,
            "maxEncoders": self.max_encoders,
            "encoders": encoders,
            "simulated": prov.is_simulated(),
        }))
    }

    /// Stop and remove all encoders belonging to `session_id`.
    pub fn on_session_end(&self, session_id: &str) {
        let removed = {
            let mut t = lock(&self.table);
            let ids: Vec<String> = t
                .entries
                .iter()
                .filter(|(_, e)| e.owner == session_id)
                .map(|(id, _)| id.clone())
                .collect();
            let mut out = Vec::with_capacity(ids.len());
            for id in ids {
                if let Some(e) = t.entries.remove(&id) {
                    out.push(e);
                }
            }
            let t_mut = &mut *t;
            t_mut
                .stopped_order
                .retain(|id| t_mut.entries.contains_key(id));
            out
        };
        stop_entries(removed);
    }

    /// Stop all active encoders on host shutdown and prevent new starts.
    pub fn shutdown(&self) {
        self.closed.store(true, Ordering::SeqCst);
        let removed = {
            let mut t = lock(&self.table);
            t.stopped_order.clear();
            t.entries.drain().map(|(_, e)| e).collect::<Vec<_>>()
        };
        stop_entries(removed);
    }
}

impl Drop for EncodeHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

struct StartGuard<'a>(&'a Mutex<Table>);
impl Drop for StartGuard<'_> {
    fn drop(&mut self) {
        let mut t = lock(self.0);
        t.starting = t.starting.saturating_sub(1);
    }
}

fn stop_entries(entries: Vec<Arc<EncoderEntry>>) {
    for entry in entries {
        let mut sess = lock(&entry.session);
        if !entry.stopped.swap(true, Ordering::SeqCst) {
            let _ = sess.stop();
        }
    }
}

fn entry_state_json(entry: &EncoderEntry) -> Value {
    let stopped = entry.stopped.load(Ordering::SeqCst);
    json!({
        "encoderId": entry.id,
        "state": if stopped { "stopped" } else { "running" },
        "profile": entry.profile,
        "packetsPulled": entry.packets_pulled.load(Ordering::SeqCst),
        "keyframesRequested": entry.keyframes_requested.load(Ordering::SeqCst),
        "simulated": entry.simulated,
    })
}

fn host_restarted(stage: &str) -> RpcError {
    RpcError::new(
        ErrorCode::Stopped,
        stage,
        "the host restarted; encoder ids from an earlier host process are void",
    )
    .reason("hostRestarted")
    .next("session.open")
}

fn unknown_encoder(stage: &str) -> RpcError {
    RpcError::new(
        ErrorCode::NotFound,
        stage,
        "no such encoder in this session",
    )
    .reason("unknownEncoder")
}

fn required_str<'a>(p: &'a Value, key: &str, stage: &str) -> Result<&'a str, RpcError> {
    p.get(key)
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                stage,
                format!("missing string `{key}`"),
            )
            .reason("badParams")
        })
}

fn parse_max_packets(params: &Value, stage: &str) -> Result<usize, RpcError> {
    match params.get("maxPackets") {
        None | Some(Value::Null) => Ok(1),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "`maxPackets` must be a positive integer",
                )
                .reason("badParams"));
            };
            if n == 0 {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "`maxPackets` must be at least 1",
                )
                .reason("badParams"));
            }
            if n > MAX_PULL_PACKETS as u64 {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    stage,
                    format!("`maxPackets` ({n}) exceeds ceiling of {MAX_PULL_PACKETS}"),
                )
                .reason("limitAboveCeiling"));
            }
            Ok(n as usize)
        }
    }
}

fn parse_u32_field(obj: &Value, key: &str, default: u32, stage: &str) -> Result<u32, RpcError> {
    match obj.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    format!("`{key}` must be a non-negative integer"),
                )
                .reason("badParams"));
            };
            if n > u32::MAX as u64 {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    stage,
                    format!("`{key}` exceeds ceiling"),
                )
                .reason("limitAboveCeiling"));
            }
            Ok(n as u32)
        }
    }
}

fn parse_profile(params: &Value, stage: &str) -> Result<EncodeProfile, RpcError> {
    let src = match params.get("profile") {
        Some(v) if !v.is_null() => {
            if !v.is_object() {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "`profile` must be an object",
                )
                .reason("badParams"));
            }
            v
        }
        _ => params,
    };
    let video_codec = match src.get("videoCodec") {
        None | Some(Value::Null) => VideoCodec::H264,
        Some(v) => v.as_str().and_then(VideoCodec::parse).ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "`videoCodec` must be `h264` or `hevc`",
            )
            .reason("badParams")
        })?,
    };
    let audio_codec = match src.get("audioCodec") {
        None | Some(Value::Null) => None,
        Some(v) => Some(v.as_str().and_then(AudioCodec::parse).ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "`audioCodec` must be `opus` or `aac`",
            )
            .reason("badParams")
        })?),
    };
    let d = EncodeProfile::default();
    Ok(EncodeProfile {
        video_codec,
        audio_codec,
        width: parse_u32_field(src, "width", d.width, stage)?,
        height: parse_u32_field(src, "height", d.height, stage)?,
        fps: parse_u32_field(src, "fps", d.fps, stage)?,
        bitrate_kbps: parse_u32_field(src, "bitrateKbps", d.bitrate_kbps, stage)?,
        keyframe_interval: parse_u32_field(src, "keyframeInterval", d.keyframe_interval, stage)?,
        source_window_id: None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::encode::SyntheticEncoder;

    fn synthetic_host(host_id: &str) -> EncodeHost {
        EncodeHost::with_host_id(host_id, Some(Arc::new(SyntheticEncoder::new())))
    }

    #[test]
    fn unconfigured_host_reports_backend_unavailable() {
        let host = EncodeHost::new(None);
        assert!(!host.is_ready());
        let err = host.capabilities().unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Unsupported, Some("backendUnavailable"))
        );
        let err = host
            .start_encoder("s1", "0123456789abcdef", &json!({}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Unsupported, Some("backendUnavailable"))
        );
    }

    #[test]
    fn encode_host_full_lifecycle() {
        let host_id = "0123456789abcdef";
        let session = "0123456789abcdef.sess1";
        let host = synthetic_host(host_id);
        assert!(host.is_ready());

        let caps = host.capabilities().unwrap();
        assert_eq!(caps["simulated"], true);

        let started = host
            .start_encoder(
                session,
                host_id,
                &json!({
                    "videoCodec": "h264",
                    "audioCodec": "opus",
                    "width": 640,
                    "height": 480,
                    "fps": 30,
                    "bitrateKbps": 1200,
                    "keyframeInterval": 60
                }),
            )
            .unwrap();
        let enc_id = started["encoderId"].as_str().unwrap().to_string();
        assert_eq!(enc_id, "0123456789abcdef.enc.1");
        assert_eq!(started["state"], "running");

        let pulled = host
            .pull(session, &json!({"encoderId": enc_id, "maxPackets": 2}))
            .unwrap();
        assert_eq!(pulled["count"], 2);
        assert_eq!(pulled["packets"][0]["track"], "video");
        assert_eq!(pulled["packets"][1]["track"], "audio");

        let kf = host
            .request_keyframe(session, &json!({"encoderId": enc_id}))
            .unwrap();
        assert_eq!(kf["keyframeRequested"], true);

        let next = host
            .pull(session, &json!({"encoderId": enc_id, "maxPackets": 1}))
            .unwrap();
        assert_eq!(next["packets"][0]["keyframe"], true);

        let st = host.state(session, &json!({"encoderId": enc_id})).unwrap();
        assert_eq!(st["state"], "running");
        assert_eq!(st["packetsPulled"], 3);
        assert_eq!(st["keyframesRequested"], 1);

        let stopped = host.stop(session, &json!({"encoderId": enc_id})).unwrap();
        assert_eq!(stopped["stopped"], true);
        assert_eq!(stopped["state"], "stopped");

        // Idempotent stop.
        assert!(host.stop(session, &json!({"encoderId": enc_id})).is_ok());

        let after_stop = host
            .pull(session, &json!({"encoderId": enc_id, "maxPackets": 1}))
            .unwrap_err();
        assert_eq!(after_stop.code, ErrorCode::Stopped);
    }

    #[test]
    fn enforces_max_encoders_ceiling_and_reclaims_on_stop() {
        let host_id = "0123456789abcdef";
        let host = synthetic_host(host_id);

        let e1 = host
            .start_encoder("0123456789abcdef.s1", host_id, &json!({}))
            .unwrap()["encoderId"]
            .as_str()
            .unwrap()
            .to_string();
        let _e2 = host
            .start_encoder("0123456789abcdef.s2", host_id, &json!({}))
            .unwrap()["encoderId"]
            .as_str()
            .unwrap()
            .to_string();

        let err = host
            .start_encoder("0123456789abcdef.s3", host_id, &json!({}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("limitReached"))
        );

        host.stop("0123456789abcdef.s1", &json!({"encoderId": e1}))
            .unwrap();
        assert!(
            host.start_encoder("0123456789abcdef.s3", host_id, &json!({}))
                .is_ok()
        );
    }

    #[test]
    fn enforces_session_isolation_and_host_restarted() {
        let host_id = "0123456789abcdef";
        let host = synthetic_host(host_id);
        let s1 = "0123456789abcdef.s1";
        let s2 = "0123456789abcdef.s2";

        let e1 = host.start_encoder(s1, host_id, &json!({})).unwrap()["encoderId"]
            .as_str()
            .unwrap()
            .to_string();

        // Another session gets NotFound on every encoder operation.
        for res in [
            host.pull(s2, &json!({"encoderId": e1})),
            host.request_keyframe(s2, &json!({"encoderId": e1})),
            host.stop(s2, &json!({"encoderId": e1})),
            host.state(s2, &json!({"encoderId": e1})),
        ] {
            assert_eq!(res.unwrap_err().code, ErrorCode::NotFound);
        }

        // Foreign host-scoped encoderId triggers Stopped + hostRestarted.
        let err = host
            .pull(s1, &json!({"encoderId": "fedcba9876543210.enc.1"}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Stopped, Some("hostRestarted"))
        );

        // Explicit mismatched hostId triggers Stopped + hostRestarted.
        let err = host
            .state(s1, &json!({"hostId": "fedcba9876543210"}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Stopped, Some("hostRestarted"))
        );
    }

    #[test]
    fn on_session_end_and_shutdown_cleanup_encoders() {
        let host_id = "0123456789abcdef";
        let host = synthetic_host(host_id);
        let s1 = "0123456789abcdef.s1";
        let s2 = "0123456789abcdef.s2";

        let e1 = host.start_encoder(s1, host_id, &json!({})).unwrap()["encoderId"]
            .as_str()
            .unwrap()
            .to_string();
        let e2 = host.start_encoder(s2, host_id, &json!({})).unwrap()["encoderId"]
            .as_str()
            .unwrap()
            .to_string();

        host.on_session_end(s1);
        assert_eq!(
            host.state(s1, &json!({"encoderId": e1})).unwrap_err().code,
            ErrorCode::NotFound
        );
        // Session 2's encoder stays alive and slot from s1 is now free.
        assert!(host.pull(s2, &json!({"encoderId": e2})).is_ok());
        assert!(host.start_encoder(s2, host_id, &json!({})).is_ok());

        host.shutdown();
        assert!(!host.is_ready());
        assert_eq!(
            host.start_encoder(s2, host_id, &json!({}))
                .unwrap_err()
                .code,
            ErrorCode::Stopped
        );
    }
}
