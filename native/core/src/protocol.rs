use serde::{Deserialize, Serialize};

/// Wire major version. A mismatch is rejected at hello; minor is negotiated.
pub const PROTOCOL_MAJOR: u32 = 0;
pub const PROTOCOL_MINOR: u32 = 1;

pub fn random_hex(bytes: usize) -> String {
    let mut b = vec![0u8; bytes];
    getrandom::fill(&mut b).expect("os rng");
    b.iter().map(|x| format!("{x:02x}")).collect()
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Hello {
    /// Bearer token (legacy). Empty when the challenge handshake is used: the token then never crosses the socket.
    #[serde(default)]
    pub token: String,
    /// Challenge handshake: client nonce and `proof(token, "client", serverNonce, clientNonce, clientName)`.
    #[serde(default)]
    pub client_nonce: Option<String>,
    #[serde(default)]
    pub proof: Option<String>,
    pub major: u32,
    pub minor: u32,
    pub client_name: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HelloResult {
    pub major: u32,
    pub minor: u32,
    pub host_epoch: String,
    /// Challenge handshake only: `proof(token, "host", clientNonce, serverNonce, hostEpoch)`; the client must verify it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_proof: Option<String>,
    /// Backends and features. "capture.synthetic" is simulated only.
    pub features: Vec<String>,
    pub limits: Limits,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Limits {
    pub max_frame_bytes: usize,
    pub max_subscriptions_per_session: usize,
    pub max_in_flight_reads: usize,
}

/// Opaque, unguessable target reference: host epoch + source + incarnation + nonce.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct TargetRef(pub String);

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct TargetInfo {
    pub target: TargetRef,
    pub kind: String, // "window"
    pub app: String,
    pub geometry_revision: u64,
    /// Present only after the target is approved for the session (titles are sensitive).
    pub title: Option<String>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameMeta {
    pub host_epoch: String,
    pub target: TargetRef,
    pub stream_epoch: u64,
    pub seq: u64,
    /// u64 ns as a string so JS does not lose precision.
    pub capture_monotonic_ns: String,
    pub dropped_before: u64,
    /// Age at the moment the host answered this read (ms). Heartbeats are not new pictures.
    #[serde(default)]
    pub age_ms: u64,
    pub geometry_revision: u64,
    pub pixel_size: [u32; 2],
    pub format: String,
    /// "live" | "stale"; never presented as fresh unless it is.
    pub status: String,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct FrameReply {
    pub meta: FrameMeta,
    /// base64 payload (synthetic frames are tiny). Large real frames use a data channel.
    pub payload_b64: String,
}

pub fn b64(data: &[u8]) -> String {
    const T: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for c in data.chunks(3) {
        let n = (c[0] as u32) << 16
            | (*c.get(1).unwrap_or(&0) as u32) << 8
            | *c.get(2).unwrap_or(&0) as u32;
        out.push(T[(n >> 18) as usize & 63] as char);
        out.push(T[(n >> 12) as usize & 63] as char);
        out.push(if c.len() > 1 {
            T[(n >> 6) as usize & 63] as char
        } else {
            '='
        });
        out.push(if c.len() > 2 {
            T[n as usize & 63] as char
        } else {
            '='
        });
    }
    out
}

pub fn unb64(s: &str) -> Option<Vec<u8>> {
    let val = |c: u8| -> Option<u32> {
        Some(match c {
            b'A'..=b'Z' => c - b'A',
            b'a'..=b'z' => c - b'a' + 26,
            b'0'..=b'9' => c - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return None,
        } as u32)
    };
    let b = s.as_bytes();
    if !b.len().is_multiple_of(4) {
        return None;
    }
    let mut out = Vec::new();
    for c in b.chunks(4) {
        let pad = c.iter().filter(|&&x| x == b'=').count();
        let mut n = 0u32;
        for (i, &x) in c.iter().enumerate() {
            n = n << 6 | if x == b'=' { 0 } else { val(x)? };
            let _ = i;
        }
        out.push((n >> 16) as u8);
        if pad < 2 {
            out.push((n >> 8) as u8);
        }
        if pad < 1 {
            out.push(n as u8);
        }
    }
    Some(out)
}

/// HMAC-SHA256 over labelled, length-prefixed parts, hex encoded. The label stops a client proof
/// from being replayed as a host proof (and vice versa).
pub fn proof(token: &str, label: &str, parts: &[&str]) -> String {
    use hmac::{Hmac, Mac};
    let mut m = Hmac::<sha2::Sha256>::new_from_slice(token.as_bytes()).expect("any key length");
    for p in std::iter::once(&label).chain(parts.iter()) {
        m.update(&(p.len() as u32).to_be_bytes());
        m.update(p.as_bytes());
    }
    m.finalize()
        .into_bytes()
        .iter()
        .map(|x| format!("{x:02x}"))
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn b64_roundtrip() {
        for n in 0..20 {
            let d: Vec<u8> = (0..n as u8).collect();
            assert_eq!(unb64(&b64(&d)).unwrap(), d);
        }
        assert!(unb64("a").is_none());
    }
}
