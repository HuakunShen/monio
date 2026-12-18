//! Host-side manager for group `obs` backed by `monio-native-obs` (`ObsBridge`).
//!
//! Security and lifecycle guarantees:
//! - Loopback-only HTTP + WebSocket bridge (`127.0.0.1:0`); never binds until `obs.start` or `obs.publish`.
//! - Publications are session-owned: tokens and URLs are redacted in `obs.status` for other sessions,
//!   and unpublish / push / stop cannot tamper with another session's publications.
//! - Auto-stops the listener when the last publication is unpublished or when its owning session ends.

#![forbid(unsafe_code)]

use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::protocol::unb64;
use monio_native_obs::{ObsAudioChunk, ObsBridge, ObsError, ObsVideoFrame, PublicationSpec};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard};

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn bad_params(stage: &str, msg: impl Into<String>) -> RpcError {
    RpcError::new(ErrorCode::BadRequest, stage, msg).reason("badParams")
}

fn obs_err(stage: &str, err: ObsError) -> RpcError {
    RpcError::new(
        ErrorCode::Internal,
        stage,
        format!("OBS bridge error: {err}"),
    )
    .reason("backendUnavailable")
}

fn parse_opt_nonempty_str(p: &Value, key: &str, stage: &str) -> Result<Option<String>, RpcError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(v) => {
            let s = v
                .as_str()
                .ok_or_else(|| bad_params(stage, format!("`{key}` must be a string")))?;
            if s.is_empty() || s.len() > 256 {
                return Err(bad_params(
                    stage,
                    format!("`{key}` must be a non-empty string up to 256 bytes"),
                ));
            }
            Ok(Some(s.to_string()))
        }
    }
}

fn parse_u64_default(p: &Value, key: &str, default: u64, stage: &str) -> Result<u64, RpcError> {
    match p.get(key) {
        None | Some(Value::Null) => Ok(default),
        Some(v) => v
            .as_u64()
            .ok_or_else(|| bad_params(stage, format!("`{key}` must be a non-negative integer"))),
    }
}

fn parse_u32_range(p: &Value, key: &str, min: u64, max: u64, stage: &str) -> Result<u32, RpcError> {
    let n = p
        .get(key)
        .and_then(Value::as_u64)
        .ok_or_else(|| bad_params(stage, format!("`{key}` must be an integer")))?;
    if n < min || n > max {
        return Err(bad_params(
            stage,
            format!("`{key}` must be between {min} and {max}"),
        ));
    }
    Ok(n as u32)
}

/// Host manager for the loopback OBS browser-source bridge.
pub struct ObsHost {
    enabled: bool,
    bridge: ObsBridge,
    /// `pub_id -> (owner_session_id, token)`
    owners: Mutex<HashMap<String, (String, String)>>,
}

impl ObsHost {
    /// Creates a host manager with an idle `ObsBridge` (no listening socket opened yet).
    pub fn new(enabled: bool) -> Self {
        Self {
            enabled,
            bridge: ObsBridge::new(),
            owners: Mutex::new(HashMap::new()),
        }
    }

    /// Whether the OBS bridge is enabled in this host (`server.rs` group state check).
    pub fn available(&self) -> bool {
        self.enabled
    }

    /// Whether the OBS bridge is enabled and ready for requests.
    pub fn is_ready(&self) -> bool {
        self.enabled
    }

    /// Attaches provider metadata to a `host.describe` group entry.
    pub fn describe(&self, v: &mut Value) {
        if self.enabled {
            v["provider"] = json!("rust-loopback");
            v["simulated"] = json!(false);
            v["listening"] = json!(self.bridge.is_listening());
            v["port"] = json!(self.bridge.port());
        }
        v["detail"] = json!("loopback HTTP + WebSocket OBS browser-source bridge");
    }

    /// Dispatches an `obs.*` RPC call for `session_id`.
    pub fn dispatch(
        &self,
        session_id: &str,
        method: &str,
        params: &Value,
    ) -> Result<Value, RpcError> {
        if !self.enabled {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "OBS bridge is not enabled in this host",
            )
            .reason("backendUnavailable"));
        }
        match method {
            "obs.start" => self.start_listener(method),
            "obs.publish" => self.publish(session_id, params, method),
            "obs.unpublish" => self.unpublish(session_id, params, method),
            "obs.stop" => self.stop(session_id, method),
            "obs.status" => Ok(self.status(session_id)),
            "obs.pushFrame" => self.push_frame(session_id, params, method),
            "obs.pushAudio" => self.push_audio(session_id, params, method),
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown OBS method",
            )),
        }
    }

    fn start_listener(&self, stage: &str) -> Result<Value, RpcError> {
        self.bridge.listen().map_err(|e| obs_err(stage, e))?;
        Ok(json!({
            "listening": self.bridge.is_listening(),
            "port": self.bridge.port(),
        }))
    }

    fn publish(&self, session_id: &str, params: &Value, stage: &str) -> Result<Value, RpcError> {
        let video = parse_opt_nonempty_str(params, "video", stage)?;
        let audio = parse_opt_nonempty_str(params, "audio", stage)?;
        if video.is_none() && audio.is_none() {
            return Err(bad_params(
                stage,
                "obs.publish requires at least one of `video` or `audio`",
            ));
        }

        // Hold owners lock across start+publish+insert so concurrent unpublish/session_end
        // cannot race a listener stop between starting and inserting ownership.
        let mut owners = lock(&self.owners);
        if !self.bridge.is_listening() {
            self.bridge.listen().map_err(|e| obs_err(stage, e))?;
        }
        let info = self
            .bridge
            .publish(PublicationSpec::new(video, audio))
            .map_err(|e| obs_err(stage, e))?;
        owners.insert(
            info.id.clone(),
            (session_id.to_string(), info.token.clone()),
        );
        Ok(json!({
            "id": info.id,
            "token": info.token,
            "url": info.url,
            "port": info.port,
            "spec": {
                "video": info.spec.video,
                "audio": info.spec.audio,
            },
        }))
    }

    fn unpublish(&self, session_id: &str, params: &Value, stage: &str) -> Result<Value, RpcError> {
        let id = parse_opt_nonempty_str(params, "id", stage)?;
        let token = parse_opt_nonempty_str(params, "token", stage)?;
        let key = match (id, token) {
            (Some(v), _) => v,
            (None, Some(v)) => v,
            (None, None) => {
                return Err(bad_params(stage, "missing `id` or `token`"));
            }
        };

        let mut owners = lock(&self.owners);
        let target_id = owners
            .iter()
            .find(|(pub_id, (owner, tok))| owner == session_id && (*pub_id == &key || tok == &key))
            .map(|(pub_id, _)| pub_id.clone())
            .ok_or_else(|| {
                RpcError::new(
                    ErrorCode::NotFound,
                    stage,
                    "no matching OBS publication in this session",
                )
                .reason("unknownPublication")
            })?;

        self.bridge.unpublish(&target_id);
        owners.remove(&target_id);
        if owners.is_empty() {
            self.bridge.stop();
        }
        Ok(json!({
            "id": target_id,
            "unpublished": true,
            "listening": self.bridge.is_listening(),
        }))
    }

    fn stop(&self, session_id: &str, stage: &str) -> Result<Value, RpcError> {
        let mut owners = lock(&self.owners);
        if owners.values().any(|(owner, _)| owner != session_id) {
            return Err(RpcError::new(
                ErrorCode::Busy,
                stage,
                "OBS bridge has active publications owned by another session",
            )
            .reason("alreadyActive"));
        }
        owners.clear();
        self.bridge.stop();
        Ok(json!({
            "listening": false,
            "stopped": true,
        }))
    }

    fn status(&self, session_id: &str) -> Value {
        let owners = lock(&self.owners);
        let pubs: Vec<Value> = self
            .bridge
            .publications()
            .into_iter()
            .map(|p| {
                let owned_by_session = owners
                    .get(&p.id)
                    .is_some_and(|(owner, _)| owner == session_id);
                let viewers = self.bridge.publication_viewer_count(&p.id);
                let mut obj = json!({
                    "id": p.id,
                    "spec": {
                        "video": p.spec.video,
                        "audio": p.spec.audio,
                    },
                    "viewerCount": viewers,
                    "ownedBySession": owned_by_session,
                });
                if owned_by_session {
                    obj["token"] = json!(p.token);
                    obj["url"] = json!(p.url);
                }
                obj
            })
            .collect();
        json!({
            "listening": self.bridge.is_listening(),
            "port": self.bridge.port(),
            "viewerCount": self.bridge.viewer_count(),
            "publications": pubs,
        })
    }

    fn push_frame(&self, session_id: &str, params: &Value, stage: &str) -> Result<Value, RpcError> {
        let id = parse_opt_nonempty_str(params, "id", stage)?;
        let track = parse_opt_nonempty_str(params, "track", stage)?;
        if id.is_none() && track.is_none() {
            return Err(bad_params(stage, "requires `id` or `track`"));
        }
        let pts_ns = parse_u64_default(params, "ptsNs", 0, stage)?;
        let width = parse_u32_range(params, "width", 1, 16_384, stage)?;
        let height = parse_u32_range(params, "height", 1, 16_384, stage)?;
        let data_b64 = params
            .get("dataB64")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_params(stage, "`dataB64` must be a base64 string"))?;
        let jpeg = unb64(data_b64)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| bad_params(stage, "`dataB64` must be non-empty valid base64"))?;
        let byte_len = jpeg.len();
        let frame = ObsVideoFrame {
            pts_ns,
            width,
            height,
            jpeg,
        };

        let target_ids =
            self.owned_targets(session_id, id.as_deref(), track.as_deref(), true, stage)?;
        let mut pushed = 0usize;
        for pub_id in target_ids {
            if self.bridge.push_video_to(&pub_id, &frame) {
                pushed += 1;
            }
        }
        Ok(json!({
            "pushed": pushed,
            "bytes": byte_len,
        }))
    }

    fn push_audio(&self, session_id: &str, params: &Value, stage: &str) -> Result<Value, RpcError> {
        let id = parse_opt_nonempty_str(params, "id", stage)?;
        let track = parse_opt_nonempty_str(params, "track", stage)?;
        if id.is_none() && track.is_none() {
            return Err(bad_params(stage, "requires `id` or `track`"));
        }
        let pts_ns = parse_u64_default(params, "ptsNs", 0, stage)?;
        let sample_rate = parse_u32_range(params, "sampleRate", 1, 384_000, stage)?;
        let channels = parse_u32_range(params, "channels", 1, 8, stage)? as u16;
        let frames = parse_u32_range(params, "frames", 1, 48_000, stage)?;
        let data_b64 = params
            .get("dataB64")
            .and_then(Value::as_str)
            .ok_or_else(|| bad_params(stage, "`dataB64` must be a base64 string"))?;
        let f32le = unb64(data_b64)
            .filter(|b| !b.is_empty())
            .ok_or_else(|| bad_params(stage, "`dataB64` must be non-empty valid base64"))?;
        let expected_len = (frames as usize)
            .saturating_mul(channels as usize)
            .saturating_mul(4);
        if f32le.len() != expected_len {
            return Err(bad_params(
                stage,
                format!(
                    "decoded PCM length {} does not match frames*channels*4 ({expected_len})",
                    f32le.len()
                ),
            ));
        }
        let byte_len = f32le.len();
        let chunk = ObsAudioChunk {
            pts_ns,
            sample_rate,
            channels,
            frames,
            f32le,
        };

        let target_ids =
            self.owned_targets(session_id, id.as_deref(), track.as_deref(), false, stage)?;
        let mut pushed = 0usize;
        for pub_id in target_ids {
            if self.bridge.push_audio_to(&pub_id, &chunk) {
                pushed += 1;
            }
        }
        Ok(json!({
            "pushed": pushed,
            "bytes": byte_len,
        }))
    }

    fn owned_targets(
        &self,
        session_id: &str,
        id: Option<&str>,
        track: Option<&str>,
        is_video: bool,
        stage: &str,
    ) -> Result<Vec<String>, RpcError> {
        let owners = lock(&self.owners);
        if let Some(id_val) = id {
            let Some((owner, _)) = owners.get(id_val) else {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    stage,
                    "no matching OBS publication in this session",
                )
                .reason("unknownPublication"));
            };
            if owner != session_id {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    stage,
                    "no matching OBS publication in this session",
                )
                .reason("unknownPublication"));
            }
            if let Some(t) = track {
                let matches_track = self.bridge.publications().into_iter().any(|p| {
                    p.id == id_val
                        && if is_video {
                            p.spec.video.as_deref() == Some(t)
                        } else {
                            p.spec.audio.as_deref() == Some(t)
                        }
                });
                if !matches_track {
                    return Ok(Vec::new());
                }
            }
            return Ok(vec![id_val.to_string()]);
        }

        let Some(track_id) = track else {
            return Ok(Vec::new());
        };
        Ok(self
            .bridge
            .publications()
            .into_iter()
            .filter(|p| {
                owners
                    .get(&p.id)
                    .is_some_and(|(owner, _)| owner == session_id)
                    && if is_video {
                        p.spec.video.as_deref() == Some(track_id)
                    } else {
                        p.spec.audio.as_deref() == Some(track_id)
                    }
            })
            .map(|p| p.id)
            .collect())
    }

    /// Revokes every publication owned by `session_id` and stops the listener when none remain.
    pub fn on_session_end(&self, session_id: &str) {
        let mut owners = lock(&self.owners);
        let doomed: Vec<String> = owners
            .iter()
            .filter(|(_, (owner, _))| owner == session_id)
            .map(|(id, _)| id.clone())
            .collect();
        if doomed.is_empty() {
            return;
        }
        for id in &doomed {
            self.bridge.unpublish(id);
            owners.remove(id);
        }
        if owners.is_empty() {
            self.bridge.stop();
        }
    }

    /// Revokes all publications and stops the bridge listener on host shutdown.
    pub fn shutdown(&self) {
        lock(&self.owners).clear();
        self.bridge.stop();
    }
}

impl Drop for ObsHost {
    fn drop(&mut self) {
        self.shutdown();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::protocol::b64;

    #[test]
    fn disabled_host_fails_closed_without_binding_port() {
        let h = ObsHost::new(false);
        assert!(!h.available());
        assert!(!h.is_ready());
        let err = h.dispatch("s1", "obs.status", &json!({})).unwrap_err();
        assert_eq!(err.code, ErrorCode::Unsupported);
        assert_eq!(err.reason.as_deref(), Some("backendUnavailable"));
        let mut desc = json!({});
        h.describe(&mut desc);
        assert!(desc.get("provider").is_none());
    }

    #[test]
    fn idle_until_publish_cross_session_redaction_and_auto_stop() {
        let h = ObsHost::new(true);
        assert!(h.available());

        // Idle before publish/start: no port open.
        let st = h.dispatch("s1", "obs.status", &json!({})).unwrap();
        assert_eq!(st["listening"], false);
        assert_eq!(st["port"], 0);
        assert_eq!(st["publications"], json!([]));

        // Publish requires video or audio.
        let err = h.dispatch("s1", "obs.publish", &json!({})).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::BadRequest, Some("badParams"))
        );

        let p1 = h
            .dispatch(
                "s1",
                "obs.publish",
                &json!({"video": "cam-1", "audio": "mic-1"}),
            )
            .unwrap();
        let id1 = p1["id"].as_str().unwrap().to_string();
        assert!(p1["port"].as_u64().unwrap() > 0);
        assert!(
            p1["url"]
                .as_str()
                .unwrap()
                .contains(&format!("/#{}", p1["token"].as_str().unwrap()))
        );

        // Owner sees token & url; other session sees id & spec only.
        let st_s1 = h.dispatch("s1", "obs.status", &json!({})).unwrap();
        assert_eq!(st_s1["publications"][0]["ownedBySession"], true);
        assert_eq!(st_s1["publications"][0]["token"], p1["token"]);

        let st_s2 = h.dispatch("s2", "obs.status", &json!({})).unwrap();
        assert_eq!(st_s2["publications"][0]["ownedBySession"], false);
        assert!(st_s2["publications"][0].get("token").is_none());
        assert!(st_s2["publications"][0].get("url").is_none());

        // Other session cannot unpublish, push to id1, or stop while s1 holds a publication.
        let err = h
            .dispatch("s2", "obs.unpublish", &json!({"id": id1}))
            .unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::NotFound, Some("unknownPublication"))
        );

        let err = h.dispatch("s2", "obs.stop", &json!({})).unwrap_err();
        assert_eq!(
            (err.code, err.reason.as_deref()),
            (ErrorCode::Busy, Some("alreadyActive"))
        );

        // Owning session pushes video + audio.
        let f_res = h
            .dispatch(
                "s1",
                "obs.pushFrame",
                &json!({
                    "track": "cam-1",
                    "ptsNs": 1000,
                    "width": 64,
                    "height": 64,
                    "dataB64": b64(&[0xFF, 0xD8, 0xFF, 0xD9]),
                }),
            )
            .unwrap();
        assert_eq!(f_res["pushed"], 1);
        assert_eq!(f_res["bytes"], 4);

        let pcm = vec![0u8; 480 * 2 * 4];
        let a_res = h
            .dispatch(
                "s1",
                "obs.pushAudio",
                &json!({
                    "id": id1,
                    "ptsNs": 2000,
                    "sampleRate": 48_000,
                    "channels": 2,
                    "frames": 480,
                    "dataB64": b64(&pcm),
                }),
            )
            .unwrap();
        assert_eq!(a_res["pushed"], 1);

        // Unpublishing the last publication stops the loopback listener.
        let u = h
            .dispatch("s1", "obs.unpublish", &json!({"id": id1}))
            .unwrap();
        assert_eq!(u["unpublished"], true);
        assert_eq!(u["listening"], false);

        let st_after = h.dispatch("s1", "obs.status", &json!({})).unwrap();
        assert_eq!(st_after["listening"], false);
        assert_eq!(st_after["port"], 0);

        // Session end cleanup also auto-stops the listener.
        h.dispatch("s2", "obs.publish", &json!({"video": "v2"}))
            .unwrap();
        assert!(h.bridge.is_listening());
        h.on_session_end("s2");
        assert!(!h.bridge.is_listening());
    }
}
