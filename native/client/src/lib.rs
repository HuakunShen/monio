//! Rust client for the Monio sidecar host. One `Client` = one authenticated
//! control connection = one session; dropping it releases everything it owns.
#![allow(clippy::result_large_err)]
use monio_native_core::error::RpcError;
use monio_native_core::protocol::*;
use monio_native_core::wire;
use serde_json::{Value, json};
use std::os::unix::net::UnixStream;
use std::path::Path;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

pub struct Client {
    stream: UnixStream,
    next: u64,
    pub hello: HelloResult,
}

impl Client {
    /// Connect using the token file in `runtime_dir` (readable only by the same user).
    pub fn connect(runtime_dir: &Path, name: &str) -> Result<Self, ClientError> {
        let token = std::fs::read_to_string(runtime_dir.join("host.token"))?;
        Self::connect_with(&runtime_dir.join("host.sock"), &token, name, PROTOCOL_MAJOR)
    }
    pub fn connect_with(
        sock: &Path,
        token: &str,
        name: &str,
        major: u32,
    ) -> Result<Self, ClientError> {
        let stream = UnixStream::connect(sock)?;
        let mut c = Client {
            stream,
            next: 1,
            hello: HelloResult {
                major: 0,
                minor: 0,
                host_epoch: String::new(),
                features: vec![],
                limits: Limits {
                    max_frame_bytes: 0,
                    max_subscriptions_per_session: 0,
                    max_in_flight_reads: 0,
                },
            },
        };
        let h = c.call(
            "host.hello",
            serde_json::to_value(Hello {
                token: token.into(),
                major,
                minor: PROTOCOL_MINOR,
                client_name: name.into(),
            })
            .unwrap(),
        )?;
        c.hello = serde_json::from_value(h).map_err(|e| ClientError::Protocol(e.to_string()))?;
        Ok(c)
    }
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next.to_string();
        self.next += 1;
        let body =
            serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"method":method,"params":params}))
                .unwrap();
        wire::write_frame(&mut self.stream, &body)?;
        let raw = wire::read_frame(&mut self.stream)?
            .ok_or_else(|| ClientError::Protocol("host closed".into()))?;
        let v: Value =
            serde_json::from_slice(&raw).map_err(|e| ClientError::Protocol(e.to_string()))?;
        if v["id"] != json!(id) {
            return Err(ClientError::Protocol("id mismatch".into()));
        }
        if let Some(e) = v.get("error") {
            return Err(serde_json::from_value::<RpcError>(e["data"].clone())
                .map(ClientError::Rpc)
                .unwrap_or_else(|_| ClientError::Protocol(e.to_string())));
        }
        Ok(v["result"].clone())
    }
    pub fn open_session(&mut self) -> Result<String, ClientError> {
        Ok(
            self.call("session.open", json!({"purpose":"preview"}))?["session"]
                .as_str()
                .unwrap_or_default()
                .into(),
        )
    }
    pub fn targets(&mut self) -> Result<Vec<TargetInfo>, ClientError> {
        serde_json::from_value(self.call("targets.list", json!({}))?["targets"].clone())
            .map_err(|e| ClientError::Protocol(e.to_string()))
    }
    pub fn pick(&mut self, t: &TargetRef) -> Result<TargetInfo, ClientError> {
        serde_json::from_value(self.call("targets.pick", json!({"target": t.0}))?)
            .map_err(|e| ClientError::Protocol(e.to_string()))
    }
    pub fn subscribe(&mut self, t: &TargetRef, max_fps: u32) -> Result<String, ClientError> {
        Ok(self.call(
            "capture.subscribe",
            json!({"target": t.0, "maxFps": max_fps}),
        )?["subscription"]
            .as_str()
            .unwrap_or_default()
            .into())
    }
    pub fn next_frame(
        &mut self,
        sub: &str,
        timeout_ms: u64,
    ) -> Result<(FrameMeta, Vec<u8>), ClientError> {
        let r: FrameReply = serde_json::from_value(self.call(
            "capture.next",
            json!({"subscription": sub, "timeoutMs": timeout_ms}),
        )?)
        .map_err(|e| ClientError::Protocol(e.to_string()))?;
        Ok((
            r.meta,
            unb64(&r.payload_b64).ok_or_else(|| ClientError::Protocol("bad payload".into()))?,
        ))
    }
    pub fn latest_frame(&mut self, sub: &str) -> Result<(FrameMeta, Vec<u8>), ClientError> {
        let r: FrameReply =
            serde_json::from_value(self.call("capture.latest", json!({"subscription": sub}))?)
                .map_err(|e| ClientError::Protocol(e.to_string()))?;
        Ok((
            r.meta,
            unb64(&r.payload_b64).ok_or_else(|| ClientError::Protocol("bad payload".into()))?,
        ))
    }
    pub fn stop(&mut self) -> Result<Value, ClientError> {
        self.call("session.stop", json!({}))
    }
}
