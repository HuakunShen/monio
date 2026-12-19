//! Rust client for the Monio sidecar host. One `Client` = one authenticated
//! control connection = one session; dropping it releases everything it owns.
#![allow(clippy::result_large_err)]
pub mod handle;
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub mod inputhook;
#[cfg(feature = "mcp")]
pub mod mcp;
pub mod runtime;
pub mod snapshot;
mod transport;
use monio_native_core::error::RpcError;
use monio_native_core::protocol::*;
use monio_native_core::wire;
use serde_json::{Value, json};
pub use snapshot::{SnapshotChannel, SnapshotPayload};
use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use transport::Stream;

#[derive(Debug, thiserror::Error)]
pub enum ClientError {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("protocol: {0}")]
    Protocol(String),
    #[error(transparent)]
    Rpc(#[from] RpcError),
}

impl ClientError {
    /// True for `stopped` + reason `hostRestarted`: the host this client (or id) was bound to was replaced by a
    /// new host process. Nothing is re-bound: connect again and open a new session.
    pub fn is_host_restarted(&self) -> bool {
        matches!(self, ClientError::Rpc(e) if e.code == monio_native_core::error::ErrorCode::Stopped
            && e.reason.as_deref() == Some("hostRestarted"))
    }
    /// True for `unsupported` + reason `versionMismatch` (client-side check of `minClientVersion`, or the host's
    /// refusal at `session.open`) and for the hello-time `versionMismatch` code.
    pub fn is_version_mismatch(&self) -> bool {
        use monio_native_core::error::ErrorCode;
        matches!(self, ClientError::Rpc(e) if e.code == ErrorCode::VersionMismatch
            || (e.code == ErrorCode::Unsupported && e.reason.as_deref() == Some("versionMismatch")))
    }
}

/// The typed `stopped` + `hostRestarted` refusal, raised client side (a `HostHandle` restart, or a pinned host id
/// that no longer matches).
pub fn host_restarted_error(stage: &str) -> ClientError {
    ClientError::Rpc(
        RpcError::new(
            monio_native_core::error::ErrorCode::Stopped,
            stage,
            "the host restarted; this client's session and ids are void",
        )
        .reason("hostRestarted")
        .next("session.open"),
    )
}

pub struct Client {
    sock: std::path::PathBuf,
    stream: Stream,
    /// Per-connection key derived at `host.hello` (`proof(token, "conn", [serverNonce, clientNonce])`).
    /// The raw host token is dropped immediately after handshake (F6).
    conn_key: String,
    /// True when the host reported protocol >= 0.3 and advertised `data.attach.connKey.v1` (A6.2).
    data_conn_key_supported: bool,
    next: u64,
    pub hello: HelloResult,
    /// The host process this client is pinned to (`hostId`, or `hostEpoch` from a pre-0.2 host).
    host_id: String,
    /// Set by `HostHandle::connect`: the handle's restart counter and its value at connect time. A different value
    /// means the handle restarted the host, so every call fails `hostRestarted` (never a generic I/O error).
    bound: Option<(Arc<AtomicU64>, u64)>,
}

impl Client {
    /// Connect using the token file in `runtime_dir` (readable only by the same user).
    pub fn connect(runtime_dir: &Path, name: &str) -> Result<Self, ClientError> {
        let token = std::fs::read_to_string(runtime_dir.join("host.token"))?;
        Self::connect_with(&runtime_dir.join("host.sock"), &token, name, PROTOCOL_MAJOR)
    }
    /// Connect with a token the embedder holds (it passed the token over `--token-fd`, so no token file exists).
    /// The same endpoint checks as `connect` apply; a wrong token is refused by the host.
    pub fn connect_with_token(
        runtime_dir: &Path,
        name: &str,
        token: &str,
    ) -> Result<Self, ClientError> {
        Self::connect_with(
            &runtime_dir.join("host.sock"),
            token.trim(),
            name,
            PROTOCOL_MAJOR,
        )
    }
    pub fn connect_with(
        sock: &Path,
        token: &str,
        name: &str,
        major: u32,
    ) -> Result<Self, ClientError> {
        let stream = transport::connect(sock)?;
        let mut c = Client {
            sock: sock.to_path_buf(),
            stream,
            conn_key: String::new(),
            data_conn_key_supported: false,
            next: 1,
            hello: HelloResult {
                major: 0,
                minor: 0,
                host_epoch: String::new(),
                host_proof: None,
                features: vec![],
                limits: Limits {
                    max_frame_bytes: 0,
                    max_subscriptions_per_session: 0,
                    max_in_flight_reads: 0,
                },
                host_id: None,
                protocol_version: None,
                min_client_version: None,
            },
            host_id: String::new(),
            bound: None,
        };
        // Challenge handshake: the token never crosses the socket, and the host must prove it has it too.
        let sn = c.call("host.challenge", json!({}))?["serverNonce"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("no serverNonce".into()))?
            .to_string();
        let cn = random_hex(32);
        let h = c.call(
            "host.hello",
            serde_json::to_value(Hello {
                token: String::new(),
                client_nonce: Some(cn.clone()),
                proof: Some(monio_native_core::protocol::proof(
                    token,
                    "client",
                    &[&sn, &cn, name],
                )),
                major,
                minor: PROTOCOL_MINOR,
                client_name: name.into(),
            })
            .unwrap(),
        )?;
        c.hello = serde_json::from_value(h).map_err(|e| ClientError::Protocol(e.to_string()))?;
        let want =
            monio_native_core::protocol::proof(token, "host", &[&cn, &sn, &c.hello.host_epoch]);
        if !c
            .hello
            .host_proof
            .as_deref()
            .is_some_and(|p| ct_eq(p, &want))
        {
            return Err(ClientError::Protocol(
                "host failed to prove it holds the token".into(),
            ));
        }
        c.host_id = c
            .hello
            .host_id
            .clone()
            .unwrap_or_else(|| c.hello.host_epoch.clone());
        // The host says which clients it still serves; refuse here (before any session) when we are too old.
        if let Some(min) = c.hello.min_client_version.as_deref() {
            let min = parse_version(min).ok_or_else(|| {
                ClientError::Protocol("host sent a malformed minClientVersion".into())
            })?;
            if (major, PROTOCOL_MINOR) < min || min.0 != major {
                return Err(ClientError::Rpc(
                    RpcError::new(
                        monio_native_core::error::ErrorCode::Unsupported,
                        "client",
                        format!(
                            "host needs client protocol {} or newer",
                            version_string(min)
                        ),
                    )
                    .reason("versionMismatch")
                    .next("upgrade"),
                ));
            }
        }
        // A6.2: check host version/feature support for connKey-bound data channels BEFORE dropping raw token.
        c.data_conn_key_supported = c.host_version() >= (0, 3)
            && c.hello.features.iter().any(|f| f == DATA_CONN_KEY_FEATURE);
        c.conn_key = monio_native_core::protocol::proof(token, "conn", &[&sn, &cn]);
        Ok(c)
    }

    /// Connect and require the host to be the process `expected_host_id` names. A different host id (the host
    /// restarted) is `stopped` + `hostRestarted`, and the new connection is closed before any session exists.
    pub fn connect_pinned(
        runtime_dir: &Path,
        name: &str,
        expected_host_id: &str,
    ) -> Result<Self, ClientError> {
        let c = Self::connect(runtime_dir, name)?;
        if c.host_id != expected_host_id {
            return Err(host_restarted_error("connect"));
        }
        Ok(c)
    }

    /// Connect with an in-memory token and require the host to be `expected_host_id` (for `--token-fd` hosts).
    pub fn connect_pinned_with_token(
        runtime_dir: &Path,
        name: &str,
        token: &str,
        expected_host_id: &str,
    ) -> Result<Self, ClientError> {
        let c = Self::connect_with_token(runtime_dir, name, token)?;
        if c.host_id != expected_host_id {
            return Err(host_restarted_error("connect"));
        }
        Ok(c)
    }

    /// The host process this client is pinned to (random per host start).
    pub fn host_id(&self) -> &str {
        &self.host_id
    }

    /// Per-connection key derived at `host.hello` for HMAC-bound data-channel proofs.
    /// The raw host token is never retained after handshake. Secret credential: MUST NOT be logged.
    pub fn conn_key(&self) -> &str {
        &self.conn_key
    }

    /// True when the connected host supports protocol 0.3 `connKey`-bound data channels.
    pub fn supports_conn_key_data_channels(&self) -> bool {
        self.data_conn_key_supported
    }

    fn require_data_conn_key(&self, stage: &str) -> Result<(), ClientError> {
        if !self.data_conn_key_supported {
            return Err(ClientError::Rpc(
                RpcError::new(
                    monio_native_core::error::ErrorCode::Unsupported,
                    stage,
                    "host does not support protocol 0.3 connKey data-channel proofs",
                )
                .reason("versionMismatch")
                .next("upgrade"),
            ));
        }
        Ok(())
    }

    /// The host's own protocol version (major, minor); a pre-0.2 host reports only the negotiated one.
    pub fn host_version(&self) -> (u32, u32) {
        self.hello
            .protocol_version
            .as_deref()
            .and_then(parse_version)
            .unwrap_or((self.hello.major, self.hello.minor))
    }

    /// Ties this client to a `HostHandle` restart counter (see `bound`).
    pub(crate) fn bind_generation(&mut self, counter: Arc<AtomicU64>) {
        let now = counter.load(Ordering::SeqCst);
        self.bound = Some((counter, now));
    }

    fn handle_restarted(&self) -> bool {
        self.bound
            .as_ref()
            .is_some_and(|(c, at)| c.load(Ordering::SeqCst) != *at)
    }
    pub fn call(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        if self.handle_restarted() {
            return Err(host_restarted_error(method));
        }
        match self.call_raw(method, params) {
            // The connection broke because our handle restarted the host: say so, typed.
            Err(ClientError::Io(_) | ClientError::Protocol(_)) if self.handle_restarted() => {
                Err(host_restarted_error(method))
            }
            r => r,
        }
    }
    fn call_raw(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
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
    /// Opens a read-only preview session (list, select, read pixels). Ask for `ui.act` explicitly.
    pub fn open_session(&mut self) -> Result<String, ClientError> {
        self.open_session_with(&["metadata.list", "target.select", "screen.read"])
    }
    pub fn open_session_with(&mut self, request: &[&str]) -> Result<String, ClientError> {
        // Pins the host (a replaced host refuses with `hostRestarted`) and declares our protocol version.
        let r = self.call(
            "session.open",
            json!({"purpose":"preview","request":request, "hostId": self.host_id,
                "protocolVersion": version_string((PROTOCOL_MAJOR, PROTOCOL_MINOR))}),
        )?;
        Ok(r["session"].as_str().unwrap_or_default().into())
    }
    /// What this exact host build serves: groups, capabilities, methods (`host.describe`).
    pub fn describe(&mut self) -> Result<Value, ClientError> {
        self.call("host.describe", json!({}))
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
    /// Open the large-frame data channel for a subscription (raw bytes, no base64, no 256 KiB limit).
    /// Frames are pulled: one request, one header plus exactly `len` bytes. Closing the control
    /// connection or stopping the session closes this channel too.
    pub fn data_channel(&mut self, sub: &str) -> Result<DataChannel, ClientError> {
        self.require_data_conn_key("capture.dataChannel")?;
        let t = self.call("capture.dataChannel", json!({"subscription": sub}))?;
        let ticket = t["ticket"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("no ticket".into()))?
            .to_string();
        let max = t["maxFrameBytes"].as_u64().unwrap_or(0) as usize;
        let holder_proof =
            monio_native_core::protocol::proof(&self.conn_key, "capture", &[sub, &ticket]);
        DataChannel::attach_with_proof(&self.sock, "capture", sub, &ticket, &holder_proof, max)
    }
    /// Open a FIFO audio data channel for an audio subscription (`audio.dataChannel`).
    pub fn audio_channel(&mut self, sub: &str) -> Result<DataChannel, ClientError> {
        self.require_data_conn_key("audio.dataChannel")?;
        let t = self.call("audio.dataChannel", json!({"subscription": sub}))?;
        let ticket = t["ticket"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("no ticket".into()))?
            .to_string();
        let max = t["maxFrameBytes"].as_u64().unwrap_or(0) as usize;
        let holder_proof =
            monio_native_core::protocol::proof(&self.conn_key, "audio", &[sub, &ticket]);
        DataChannel::attach_with_proof(&self.sock, "audio", sub, &ticket, &holder_proof, max)
    }
    /// Two-stage high-resolution snapshot (`display.snapshot` -> bound binary channel).
    pub fn snapshot(&mut self, params: Value) -> Result<SnapshotPayload, ClientError> {
        self.require_data_conn_key("display.snapshot")?;
        let meta = self.call("display.snapshot", params)?;
        let snapshot_id = meta["snapshotId"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing snapshotId".into()))?;
        let ticket = meta["ticket"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing snapshot ticket".into()))?;
        let attach_ms = meta["attachWithinMs"].as_u64().unwrap_or(5_000);
        let ch = self.attach_snapshot(snapshot_id, ticket)?;
        ch.read(attach_ms.max(5_000))
    }

    /// Attach to a staged snapshot ticket using this client's `connKey`-bound proof.
    pub fn attach_snapshot(
        &self,
        snapshot_id: &str,
        ticket: &str,
    ) -> Result<SnapshotChannel, ClientError> {
        self.require_data_conn_key("display.snapshot")?;
        let holder_proof =
            monio_native_core::protocol::proof(&self.conn_key, "snapshot", &[snapshot_id, ticket]);
        SnapshotChannel::attach_with_proof(&self.sock, snapshot_id, ticket, &holder_proof)
    }

    /// Attach to a staged snapshot ticket with an explicit proof (for security tests).
    pub fn attach_snapshot_with_proof(
        &self,
        snapshot_id: &str,
        ticket: &str,
        holder_proof: &str,
    ) -> Result<SnapshotChannel, ClientError> {
        SnapshotChannel::attach_with_proof(&self.sock, snapshot_id, ticket, holder_proof)
    }

    pub fn stop(&mut self) -> Result<Value, ClientError> {
        self.call("session.stop", json!({}))
    }
}

/// A data connection bound to one session and one subscription by a single-use ticket.
pub struct DataChannel {
    stream: Stream,
    next: u64,
    max: usize,
}
impl DataChannel {
    /// Attach with a raw ticket (no proof; rejected with `invalidProof` on 0.3 hosts, kept for
    /// socket-permission, stale-host, and negative tests).
    pub fn attach(sock: &Path, ticket: &str, max: usize) -> Result<Self, ClientError> {
        let stream = transport::connect(sock)?;
        let mut d = DataChannel {
            stream,
            next: 1,
            max,
        };
        d.roundtrip("data.attach", json!({"ticket": ticket}))?;
        Ok(d)
    }
    /// Attach with an explicit kind, subscription id, ticket, and `connKey`-keyed HMAC holder proof.
    pub fn attach_with_proof(
        sock: &Path,
        kind: &str,
        subscription: &str,
        ticket: &str,
        holder_proof: &str,
        max: usize,
    ) -> Result<Self, ClientError> {
        let stream = transport::connect(sock)?;
        let mut d = DataChannel {
            stream,
            next: 1,
            max,
        };
        d.roundtrip(
            "data.attach",
            json!({
                "kind": kind,
                "subscription": subscription,
                "ticket": ticket,
                "proof": holder_proof,
            }),
        )?;
        Ok(d)
    }
    fn roundtrip(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next.to_string();
        self.next += 1;
        let mut req = json!({"jsonrpc":"2.0","id":id,"method":method});
        req["params"] = params;
        wire::write_frame(&mut self.stream, &serde_json::to_vec(&req).unwrap())?;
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
    /// Next frame (waits up to `timeout_ms`); `latest` returns the newest without waiting.
    pub fn next(
        &mut self,
        timeout_ms: u64,
        max_age_ms: Option<u64>,
        latest: bool,
    ) -> Result<(FrameMeta, Vec<u8>), ClientError> {
        let mut p = json!({"timeoutMs": timeout_ms, "latest": latest});
        if let Some(m) = max_age_ms {
            p["maxAgeMs"] = json!(m);
        }
        let r = self.roundtrip("data.read", p)?;
        let meta: FrameMeta = serde_json::from_value(r["meta"].clone())
            .map_err(|e| ClientError::Protocol(e.to_string()))?;
        let len = r["len"].as_u64().unwrap_or(u64::MAX) as usize;
        if len > self.max.max(1) {
            return Err(ClientError::Protocol(
                "frame larger than advertised cap".into(),
            ));
        }
        let mut buf = vec![0u8; len];
        std::io::Read::read_exact(&mut self.stream, &mut buf)?;
        Ok((meta, buf))
    }
}
