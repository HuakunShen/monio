//! Group `display` host side: `display.list`, `display.pick`, `display.capture` (design 19 `capture.display`, G7).
//! The host never writes the screenshot anywhere: it is returned inline (base64) to the calling session and dropped.
//! Refusals, in order: unknown display id, display not approved for this session, bad or outside or oversized region,
//! Screen Recording missing (`consentNeeded`, never requested), result over `maxBytes`.
use crate::server::Approve;
use monio_native_core::display::{
    CAPABILITY, DisplayInfo, DisplayProvider, Format, INLINE_MAX_BYTES, parse_region,
    resolve_region,
};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::protocol::b64;
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::sync::{Arc, Mutex};

/// Most displays one session can have approved at once.
const MAX_APPROVED: usize = 16;

pub struct DisplayHost {
    provider: Option<Arc<dyn DisplayProvider>>,
    /// session id -> display ids approved for that session (dies with the session).
    approved: Mutex<HashMap<String, HashSet<String>>>,
}

impl DisplayHost {
    pub fn new(provider: Option<Arc<dyn DisplayProvider>>) -> Self {
        Self {
            provider,
            approved: Mutex::new(HashMap::new()),
        }
    }
    pub fn available(&self) -> bool {
        self.provider.is_some()
    }
    pub fn forget_session(&self, id: &str) {
        self.approved.lock().unwrap().remove(id);
    }
    pub fn describe(&self, v: &mut Value) {
        if let Some(p) = &self.provider {
            v["provider"] = json!(p.name());
            v["simulated"] = json!(p.is_simulated());
            v["screenRecording"] = json!(p.screen_recording());
        }
        v["detail"] = json!(
            "screenshot of a whole display or a region; needs a per-session display approval (display.pick)"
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

    fn is_approved(&self, session: &str, id: &str) -> bool {
        self.approved
            .lock()
            .unwrap()
            .get(session)
            .is_some_and(|s| s.contains(id))
    }

    /// `method` is one of the group's RPCs; the caller (server) already checked the capability and the write gate.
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
                Ok(
                    json!({"displays": v, "provider": prov.name(), "simulated": prov.is_simulated(),
                    "regionConvention": "display-local pixels, top-left origin"}),
                )
            }
            "display.pick" => {
                let d = self.find(method, str_param(p, "displayId", method)?)?;
                // A whole display shows everything on it: only an explicit allow-all policy approves one. An
                // app-name policy (`--approve App`) says nothing about displays and stays denied.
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
            // Nothing of the image is returned.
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
