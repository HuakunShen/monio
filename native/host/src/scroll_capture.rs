//! Host-side manager for group `scroll-capture` (PARITY G17).
//!
//! Enforces a host-wide single-flight guard (`busy` + `alreadyActive`), validates capture ceilings,
//! and caps inline base64 PNG payloads to the JSON-RPC control frame ceiling (`max_inline_bytes`).

use crate::line_helper::LineHelper;
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::scroll_capture::{
    DEFAULT_MAX_STEPS, DEFAULT_STEP_PX, DEFAULT_STOP_ON_DUPLICATE, MAX_HEIGHT_PX_CEILING,
    MAX_STEPS_CEILING, ScrollCaptureOptions, ScrollCaptureProvider, ScrollCaptureResult,
    ScrollDirection,
};
use serde_json::{Value, json};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// Default inline PNG byte cap so base64 responses stay within the 256 KiB JSON-RPC frame limit.
pub const DEFAULT_MAX_INLINE_BYTES: usize = 192 * 1024;
const SCROLL_CAPTURE_TIMEOUT: Duration = Duration::from_secs(30);

/// REAL macOS scrolling capture provider backed lazily by `monio-scroll-helper`.
pub struct HelperScrollCapture {
    helper_path: PathBuf,
    helper: Mutex<Option<LineHelper>>,
    timeout: Duration,
}

impl HelperScrollCapture {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            helper_path: path.into(),
            helper: Mutex::new(None),
            timeout: SCROLL_CAPTURE_TIMEOUT,
        }
    }

    pub fn helper_path(&self) -> &Path {
        &self.helper_path
    }

    fn call_capture(&self, args: Value) -> Result<Value, RpcError> {
        const STAGE: &str = "scroll.capture";
        let mut guard = lock(&self.helper);
        if guard.is_none() {
            let h = LineHelper::spawn(&self.helper_path, STAGE).map_err(|e| {
                RpcError::new(
                    ErrorCode::Unsupported,
                    STAGE,
                    format!("failed to spawn scroll helper: {e}"),
                )
                .reason("backendUnavailable")
            })?;
            *guard = Some(h);
        }
        let res =
            guard
                .as_ref()
                .expect("scroll helper initialized")
                .call("capture", args, self.timeout);
        match res {
            Ok(v) => Ok(v),
            Err(err) => {
                if err.reason.as_deref() == Some("backendUnavailable") {
                    *guard = None;
                }
                Err(err)
            }
        }
    }
}

impl ScrollCaptureProvider for HelperScrollCapture {
    fn name(&self) -> &'static str {
        "sck+cgevent"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn capture(&self, opts: &ScrollCaptureOptions) -> Result<ScrollCaptureResult, RpcError> {
        const STAGE: &str = "scroll.capture";
        opts.validate_at(STAGE)?;
        let direction = match opts.direction {
            ScrollDirection::Down => "down",
            ScrollDirection::Up => "up",
        };
        let v = self.call_capture(json!({
            "window": opts.target,
            "direction": direction,
            "stepPx": opts.step_px,
            "maxSteps": opts.max_steps,
            "maxHeightPx": opts.max_height_px,
            "maxBytes": opts.max_bytes,
            "stopOnDuplicate": opts.stop_on_duplicate,
        }))?;
        let bad = || {
            RpcError::new(
                ErrorCode::Internal,
                STAGE,
                "scroll helper returned malformed capture payload",
            )
            .reason("backendUnavailable")
        };
        let width = v.get("width").and_then(Value::as_u64).ok_or_else(bad)? as u32;
        let height = v.get("height").and_then(Value::as_u64).ok_or_else(bad)? as u32;
        let steps_taken = v
            .get("stepsTaken")
            .and_then(Value::as_u64)
            .ok_or_else(bad)? as u32;
        let overlaps_px = v
            .get("overlapsPx")
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(|x| x.as_u64().map(|n| n as u32))
                    .collect()
            })
            .unwrap_or_default();
        let stop_reason = v
            .get("stopReason")
            .and_then(Value::as_str)
            .unwrap_or("done")
            .to_string();
        let format = v
            .get("format")
            .and_then(Value::as_str)
            .unwrap_or("png")
            .to_string();
        let data_b64 = v
            .get("dataB64")
            .and_then(Value::as_str)
            .ok_or_else(bad)?
            .to_string();
        let byte_len = v.get("byteLen").and_then(Value::as_u64).ok_or_else(bad)? as usize;

        Ok(ScrollCaptureResult {
            width,
            height,
            steps_taken,
            overlaps_px,
            stop_reason,
            format,
            data_b64,
            byte_len,
            simulated: false,
        })
    }
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Host manager for scrolling captures.
pub struct ScrollCaptureHost {
    provider: Option<Arc<dyn ScrollCaptureProvider>>,
    max_inline_bytes: usize,
    active: Mutex<Option<String>>,
}

impl ScrollCaptureHost {
    /// Construct a [`ScrollCaptureHost`] with the default `192 KiB` inline frame ceiling.
    pub fn new(provider: Option<Arc<dyn ScrollCaptureProvider>>) -> Self {
        Self {
            provider,
            max_inline_bytes: DEFAULT_MAX_INLINE_BYTES,
            active: Mutex::new(None),
        }
    }

    /// Override the maximum inline PNG byte ceiling (minimum 1).
    pub fn with_max_inline_bytes(mut self, max_inline_bytes: usize) -> Self {
        self.max_inline_bytes = max_inline_bytes.max(1);
        self
    }

    /// Whether a scroll-capture provider is configured.
    pub fn is_ready(&self) -> bool {
        self.provider.is_some()
    }

    /// Whether a scroll-capture provider is configured (for `server.rs` group state checks).
    pub fn available(&self) -> bool {
        self.provider.is_some()
    }

    /// Populate `host.describe` metadata for group `scroll-capture`.
    pub fn describe(&self, v: &mut Value) {
        if let Some(p) = &self.provider {
            v["provider"] = json!(p.name());
            v["simulated"] = json!(p.is_simulated());
        }
        v["maxInlineBytes"] = json!(self.max_inline_bytes);
        v["detail"] = json!("vertical scrolling capture and PNG stitching");
    }

    /// Clear session-owned state if any.
    pub fn on_session_end(&self, session_id: &str) {
        let mut active = lock(&self.active);
        if active.as_deref() == Some(session_id) {
            *active = None;
        }
    }

    /// Execute a scrolling capture for `session_id` targeting `target`.
    pub fn capture(
        &self,
        session_id: &str,
        target: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        self.capture_window(session_id, target, target, params)
    }

    /// Execute a scrolling capture for `session_id` with an explicit native `window_id`.
    pub fn capture_window(
        &self,
        session_id: &str,
        target_ref: &str,
        window_id: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        const STAGE: &str = "scroll.capture";
        let prov = self.provider.as_ref().ok_or_else(|| {
            RpcError::new(
                ErrorCode::Unsupported,
                STAGE,
                "no scroll capture provider in this host",
            )
            .reason("backendUnavailable")
        })?;

        let _guard = self.acquire_single_flight(session_id, STAGE)?;

        let effective_target = if target_ref.trim().is_empty() {
            params.get("target").and_then(Value::as_str).unwrap_or("")
        } else {
            target_ref
        };
        let effective_window = if window_id.trim().is_empty() {
            effective_target
        } else {
            window_id
        };

        let (opts, effective_max_bytes) =
            parse_options(effective_window, params, self.max_inline_bytes, STAGE)?;
        opts.validate_at(STAGE)?;

        let result = match prov.capture(&opts) {
            Ok(r) => r,
            Err(e)
                if e.code == ErrorCode::ResourceLimit
                    && e.reason.as_deref() == Some("maxBytesExceeded") =>
            {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    STAGE,
                    format!("captured image exceeds inline ceiling of {effective_max_bytes} bytes"),
                )
                .reason("badMaxBytes"));
            }
            Err(e) => return Err(e),
        };

        if result.byte_len > effective_max_bytes {
            return Err(RpcError::new(
                ErrorCode::ResourceLimit,
                STAGE,
                format!(
                    "captured image ({} bytes) exceeds inline ceiling ({effective_max_bytes} bytes)",
                    result.byte_len
                ),
            )
            .reason("badMaxBytes"));
        }

        Ok(json!({
            "target": effective_target,
            "width": result.width,
            "height": result.height,
            "stepsTaken": result.steps_taken,
            "overlapsPx": result.overlaps_px,
            "stopReason": result.stop_reason,
            "format": result.format,
            "dataB64": result.data_b64,
            "byteLen": result.byte_len,
            "maxBytes": effective_max_bytes,
            "simulated": result.simulated,
        }))
    }

    fn acquire_single_flight<'a>(
        &'a self,
        session_id: &str,
        stage: &str,
    ) -> Result<ActiveGuard<'a>, RpcError> {
        let mut active = lock(&self.active);
        if active.is_some() {
            return Err(RpcError::new(
                ErrorCode::Busy,
                stage,
                "a scroll capture is already active on this host",
            )
            .reason("alreadyActive"));
        }
        *active = Some(session_id.to_string());
        Ok(ActiveGuard(&self.active))
    }
}

struct ActiveGuard<'a>(&'a Mutex<Option<String>>);

impl Drop for ActiveGuard<'_> {
    fn drop(&mut self) {
        *lock(self.0) = None;
    }
}

fn parse_u32_opt(params: &Value, key: &str, default: u32, stage: &str) -> Result<u32, RpcError> {
    match params.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    format!("`{key}` must be a positive integer"),
                )
                .reason("badParams"));
            };
            if n == 0 {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    format!("`{key}` must be at least 1"),
                )
                .reason("badParams"));
            }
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

fn parse_options(
    target: &str,
    params: &Value,
    max_inline_bytes: usize,
    stage: &str,
) -> Result<(ScrollCaptureOptions, usize), RpcError> {
    let direction = match params.get("direction") {
        None | Some(Value::Null) => ScrollDirection::Down,
        Some(v) => v.as_str().and_then(ScrollDirection::parse).ok_or_else(|| {
            RpcError::new(
                ErrorCode::BadRequest,
                stage,
                "`direction` must be `down` or `up`",
            )
            .reason("badParams")
        })?,
    };
    let step_px = parse_u32_opt(params, "stepPx", DEFAULT_STEP_PX, stage)?;
    let max_steps = parse_u32_opt(params, "maxSteps", DEFAULT_MAX_STEPS, stage)?;
    let max_height_px = parse_u32_opt(params, "maxHeightPx", MAX_HEIGHT_PX_CEILING, stage)?;
    let stop_on_duplicate =
        parse_u32_opt(params, "stopOnDuplicate", DEFAULT_STOP_ON_DUPLICATE, stage)?;

    if max_steps > MAX_STEPS_CEILING {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            stage,
            format!("maxSteps ({max_steps}) exceeds ceiling of {MAX_STEPS_CEILING}"),
        )
        .reason("limitAboveCeiling"));
    }
    if max_height_px > MAX_HEIGHT_PX_CEILING {
        return Err(RpcError::new(
            ErrorCode::ResourceLimit,
            stage,
            format!("maxHeightPx ({max_height_px}) exceeds ceiling of {MAX_HEIGHT_PX_CEILING}"),
        )
        .reason("limitAboveCeiling"));
    }

    let max_bytes = match params.get("maxBytes") {
        None | Some(Value::Null) => max_inline_bytes,
        Some(v) => {
            let Some(n) = v.as_u64() else {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "`maxBytes` must be a positive integer",
                )
                .reason("badMaxBytes"));
            };
            if n == 0 {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    stage,
                    "`maxBytes` must be at least 1",
                )
                .reason("badMaxBytes"));
            }
            if n > max_inline_bytes as u64 {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    stage,
                    format!("`maxBytes` ({n}) exceeds inline ceiling of {max_inline_bytes} bytes"),
                )
                .reason("badMaxBytes"));
            }
            n as usize
        }
    };

    Ok((
        ScrollCaptureOptions {
            target: target.to_string(),
            direction,
            step_px,
            max_steps,
            max_height_px,
            max_bytes,
            stop_on_duplicate,
        },
        max_bytes,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::protocol::unb64;
    use monio_native_core::scroll_capture::{
        ScrollCaptureResult, SyntheticScrollCapture, decode_rgba_png,
    };
    use std::sync::Barrier;

    #[test]
    fn unconfigured_host_reports_backend_unavailable() {
        let host = ScrollCaptureHost::new(None);
        assert!(!host.is_ready());
        let err = host.capture("s1", "t1", &json!({})).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Unsupported, Some("backendUnavailable"))
        );
    }

    #[test]
    fn scroll_capture_host_runs_within_inline_ceiling() {
        let prov = Arc::new(SyntheticScrollCapture::with_dimensions(120, 240, 120));
        let host = ScrollCaptureHost::new(Some(prov));
        assert!(host.is_ready());

        let res = host
            .capture("s1", "t1", &json!({"stepPx": 80, "maxSteps": 10}))
            .unwrap();
        assert_eq!(res["width"], 120);
        assert_eq!(res["height"], 240);
        assert_eq!(res["stopReason"], "duplicate");
        assert_eq!(res["simulated"], true);

        let png = unb64(res["dataB64"].as_str().unwrap()).unwrap();
        let (w, h, _) = decode_rgba_png(&png).unwrap();
        assert_eq!((w, h), (120, 240));
    }

    #[test]
    fn refuses_inline_ceiling_and_param_ceilings() {
        // Default 160x480 stored PNG is ~308 KiB > 192 KiB inline ceiling.
        let prov = Arc::new(SyntheticScrollCapture::new());
        let host = ScrollCaptureHost::new(Some(prov));

        let err = host.capture("s1", "t1", &json!({})).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("badMaxBytes"))
        );

        let err = host
            .capture(
                "s1",
                "t1",
                &json!({"maxBytes": DEFAULT_MAX_INLINE_BYTES + 1}),
            )
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("badMaxBytes"))
        );

        let err = host
            .capture("s1", "t1", &json!({"maxBytes": 0}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badMaxBytes"))
        );

        let err = host
            .capture("s1", "t1", &json!({"maxSteps": MAX_STEPS_CEILING + 1}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("limitAboveCeiling"))
        );
    }

    #[test]
    fn single_flight_guard_refuses_concurrent_capture() {
        struct BlockingProvider {
            entered: Arc<Barrier>,
            release: Arc<Barrier>,
        }
        impl ScrollCaptureProvider for BlockingProvider {
            fn capture(
                &self,
                _opts: &ScrollCaptureOptions,
            ) -> Result<ScrollCaptureResult, RpcError> {
                self.entered.wait();
                self.release.wait();
                Ok(ScrollCaptureResult {
                    width: 1,
                    height: 1,
                    steps_taken: 0,
                    overlaps_px: vec![],
                    stop_reason: "done".into(),
                    format: "png".into(),
                    data_b64: "AA==".into(),
                    byte_len: 1,
                    simulated: true,
                })
            }
        }

        let entered = Arc::new(Barrier::new(2));
        let release = Arc::new(Barrier::new(2));
        let host = Arc::new(ScrollCaptureHost::new(Some(Arc::new(BlockingProvider {
            entered: entered.clone(),
            release: release.clone(),
        }))));

        let host2 = host.clone();
        let handle = std::thread::spawn(move || host2.capture("s1", "t1", &json!({})));
        entered.wait();

        let err = host.capture("s2", "t2", &json!({})).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Busy, Some("alreadyActive"))
        );

        release.wait();
        assert!(handle.join().unwrap().is_ok());

        // Guard released after completion.
        // Calling again should re-enter (wait on barriers with another thread).
        let host3 = host.clone();
        let h3 = std::thread::spawn(move || host3.capture("s2", "t2", &json!({})));
        entered.wait();
        release.wait();
        assert!(h3.join().unwrap().is_ok());
    }
}
