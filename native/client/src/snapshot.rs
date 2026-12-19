//! One-shot high-resolution `SnapshotReader` / `SnapshotChannel` (`display.snapshot.v2`, `connKey`-bound).
//! Reads chunked binary packets (`offset:u64 | count:u32 | bytes[count]`, <= 1 MiB) up to `MAX_SNAPSHOT_BYTES`
//! without inheriting streaming capture's 64 MiB frame cap, verifying strict continuity, terminal empty frame,
//! and SHA-256 digest before returning pixels.

use crate::ClientError;
use crate::transport::{self, Stream};
use monio_native_core::error::RpcError;
use monio_native_core::protocol::{proof, sha256_hex};
use monio_native_core::wire;
use serde_json::{Value, json};
use std::io::Read;
use std::path::Path;
#[cfg(unix)]
use std::time::Duration;

const MAX_SNAPSHOT_BYTES: u64 = 160 * 1024 * 1024;
const SNAPSHOT_CHUNK_BYTES: usize = 1024 * 1024;

#[derive(Debug, Clone)]
pub struct SnapshotPayload {
    pub snapshot_id: String,
    pub width: u32,
    pub height: u32,
    pub stride: u32,
    pub encoding: String,
    pub color_space: String,
    pub captured_at_monotonic_ns: u64,
    pub sha256: String,
    pub bytes: Vec<u8>,
}

/// One-shot data channel bound to a staged snapshot ticket (`display.snapshot`).
pub struct SnapshotChannel {
    stream: Stream,
    next: u64,
}

impl SnapshotChannel {
    /// Attach using a runtime directory (`host.sock`) + session `connKey` holder proof.
    pub fn attach(
        runtime_dir: &Path,
        conn_key: &str,
        snapshot_id: &str,
        ticket: &str,
    ) -> Result<Self, ClientError> {
        let holder_proof = proof(conn_key, "snapshot", &[snapshot_id, ticket]);
        Self::attach_with_proof(
            &runtime_dir.join("host.sock"),
            snapshot_id,
            ticket,
            &holder_proof,
        )
    }

    /// Attach to a host socket with an explicit holder proof (exposed for security tests).
    pub fn attach_with_proof(
        sock: &Path,
        snapshot_id: &str,
        ticket: &str,
        holder_proof: &str,
    ) -> Result<Self, ClientError> {
        let stream = transport::connect(sock)?;
        let mut ch = Self { stream, next: 1 };
        ch.raw_rpc(
            "data.attach",
            json!({
                "kind": "snapshot",
                "snapshotId": snapshot_id,
                "ticket": ticket,
                "proof": holder_proof,
            }),
        )?;
        Ok(ch)
    }

    pub fn raw_rpc(&mut self, method: &str, params: Value) -> Result<Value, ClientError> {
        let id = self.next.to_string();
        self.next += 1;
        let req = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        wire::write_frame(&mut self.stream, &serde_json::to_vec(&req).unwrap())?;
        let raw = wire::read_frame(&mut self.stream)?
            .ok_or_else(|| ClientError::Protocol("host closed snapshot channel".into()))?;
        let v: Value =
            serde_json::from_slice(&raw).map_err(|e| ClientError::Protocol(e.to_string()))?;
        if v["id"] != json!(id) {
            return Err(ClientError::Protocol(
                "snapshot response id mismatch".into(),
            ));
        }
        if let Some(e) = v.get("error") {
            return Err(serde_json::from_value::<RpcError>(e["data"].clone())
                .map(ClientError::Rpc)
                .unwrap_or_else(|_| ClientError::Protocol(e.to_string())));
        }
        Ok(v["result"].clone())
    }

    /// Read the complete chunked snapshot payload, verifying contiguity, bounds, end marker, and SHA-256.
    pub fn read(mut self, timeout_ms: u64) -> Result<SnapshotPayload, ClientError> {
        #[cfg(unix)]
        let _ = self
            .stream
            .set_read_timeout(Some(Duration::from_millis(timeout_ms.max(100))));
        let meta = self.raw_rpc("data.readSnapshot", json!({ "timeoutMs": timeout_ms }))?;
        let length = meta["length"]
            .as_u64()
            .ok_or_else(|| ClientError::Protocol("missing snapshot length".into()))?;
        if length == 0 || length > MAX_SNAPSHOT_BYTES {
            return Err(ClientError::Protocol(format!(
                "snapshot length {length} outside valid range (1..={MAX_SNAPSHOT_BYTES})"
            )));
        }
        let length_usize = length as usize;
        let chunk_max = meta["chunkSize"]
            .as_u64()
            .unwrap_or(SNAPSHOT_CHUNK_BYTES as u64)
            .min(SNAPSHOT_CHUNK_BYTES as u64) as usize;
        let snapshot_id = meta["snapshotId"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing snapshotId".into()))?
            .to_string();
        let width = meta["width"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| ClientError::Protocol("invalid snapshot width".into()))?;
        let height = meta["height"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| ClientError::Protocol("invalid snapshot height".into()))?;
        let stride = meta["stride"]
            .as_u64()
            .and_then(|v| u32::try_from(v).ok())
            .ok_or_else(|| ClientError::Protocol("invalid snapshot stride".into()))?;
        let encoding = meta["encoding"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing snapshot encoding".into()))?
            .to_string();
        let color_space = meta["colorSpace"].as_str().unwrap_or("sRGB").to_string();
        let captured_at_monotonic_ns = meta["capturedAtMonotonicNs"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| meta["capturedAtMonotonicNs"].as_u64())
            .unwrap_or(0);
        let expected_sha = meta["sha256"]
            .as_str()
            .ok_or_else(|| ClientError::Protocol("missing snapshot sha256".into()))?
            .to_string();

        let mut out = Vec::with_capacity(length_usize);
        let mut received = 0u64;
        let mut hdr = [0u8; 12];
        loop {
            self.stream.read_exact(&mut hdr)?;
            let offset = u64::from_be_bytes(hdr[0..8].try_into().unwrap());
            let count = u32::from_be_bytes(hdr[8..12].try_into().unwrap());
            if offset != received {
                return Err(ClientError::Protocol(format!(
                    "non-contiguous snapshot chunk offset {offset} != {received}"
                )));
            }
            if count == 0 {
                if offset != length {
                    return Err(ClientError::Protocol(format!(
                        "premature empty chunk at {offset} < {length}"
                    )));
                }
                break;
            }
            let count_usize = count as usize;
            if count_usize > chunk_max
                || received
                    .checked_add(count as u64)
                    .is_none_or(|end| end > length)
            {
                return Err(ClientError::Protocol(
                    "snapshot chunk exceeds chunk cap or total length".into(),
                ));
            }
            let start = out.len();
            out.resize(start + count_usize, 0);
            self.stream
                .read_exact(&mut out[start..start + count_usize])?;
            received += count as u64;
        }
        if out.len() != length_usize {
            return Err(ClientError::Protocol("truncated snapshot payload".into()));
        }
        let actual_sha = sha256_hex(&out);
        if actual_sha != expected_sha {
            return Err(ClientError::Protocol(format!(
                "snapshot sha256 mismatch: {actual_sha} != {expected_sha}"
            )));
        }
        Ok(SnapshotPayload {
            snapshot_id,
            width,
            height,
            stride,
            encoding,
            color_space,
            captured_at_monotonic_ns,
            sha256: expected_sha,
            bytes: out,
        })
    }
}
