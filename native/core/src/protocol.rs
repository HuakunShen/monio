use serde::{Deserialize, Serialize};

/// Wire major version. A mismatch is rejected at hello; minor is negotiated.
pub const PROTOCOL_MAJOR: u32 = 0;
/// 0.2: `hostId` (random per host process) in hello/describe/session.open, host-scoped ids refused with
/// `stopped` + reason `hostRestarted` by a later host process, and `protocolVersion`/`minClientVersion` negotiation.
/// 0.3: per-connection `connKey` derived at challenge handshake, unconditional `connKey`-keyed HMAC proofs on
/// `capture`, `audio`, and `snapshot` `data.attach`, fail-closed peer identity (`pid` + macOS `pidversion`
/// double-sample), and version/feature signalling (`data.attach.connKey.v1`, `display.snapshot.v2`).
pub const PROTOCOL_MINOR: u32 = 3;
/// Oldest client protocol (major, minor) this host serves at `session.open`; older is `unsupported` +
/// reason `versionMismatch` before any capability is granted. Under Option A′ this stays `(0, 1)`: older
/// clients keep the control plane, while data-channel ticket issuance refuses sessions `< (0, 3)`.
pub const MIN_CLIENT_VERSION: (u32, u32) = (0, 1);
/// Hello feature advertising per-connection `connKey`-bound `data.attach` proofs (protocol 0.3+).
pub const DATA_CONN_KEY_FEATURE: &str = "data.attach.connKey.v1";
/// Hello feature advertising two-stage `display.snapshot` over `connKey`-bound `data.attach` (protocol 0.3+).
pub const DISPLAY_SNAPSHOT_FEATURE: &str = "display.snapshot.v2";

/// `"M.m"` wire form of a protocol version.
pub fn version_string(v: (u32, u32)) -> String {
    format!("{}.{}", v.0, v.1)
}

/// Parses a protocol version `"M.m"` or `"M.m.p"` (patch ignored). Anything else is `None` (callers refuse it).
pub fn parse_version(s: &str) -> Option<(u32, u32)> {
    let parts: Vec<&str> = s.split('.').collect();
    if !(2..=3).contains(&parts.len()) || s.len() > 32 {
        return None;
    }
    let num = |p: &str| -> Option<u32> {
        (!p.is_empty() && p.len() <= 9 && p.bytes().all(|b| b.is_ascii_digit()))
            .then(|| p.parse().ok())
            .flatten()
    };
    let (ma, mi) = (num(parts[0])?, num(parts[1])?);
    if parts.len() == 3 {
        num(parts[2])?;
    }
    Some((ma, mi))
}

/// Length of a host id (`random_hex(8)`, per host process).
pub const HOST_ID_LEN: usize = 16;

/// The host id an id was minted under, when the id has the host-scoped form `<16 lowercase hex>.<rest>`
/// (target refs, sessions, subscriptions, data-channel tickets, element tokens). `None` for any other form.
pub fn host_scope(id: &str) -> Option<&str> {
    let b = id.as_bytes();
    (b.len() > HOST_ID_LEN + 1
        && b[HOST_ID_LEN] == b'.'
        && b[..HOST_ID_LEN]
            .iter()
            .all(|c| c.is_ascii_digit() || (b'a'..=b'f').contains(c)))
    .then(|| &id[..HOST_ID_LEN])
}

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
    /// Random per host process (protocol 0.2+; equals `host_epoch`). A client pins it: a different value later
    /// means the host restarted and every id it held is void.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_id: Option<String>,
    /// The host's own protocol version `"M.m"` (protocol 0.2+). `major`/`minor` above are the negotiated ones.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub protocol_version: Option<String>,
    /// Oldest client version this host serves at `session.open` (protocol 0.2+).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_client_version: Option<String>,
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
    /// Process id owning this target, when reported by the backend.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub pid: Option<i32>,
    /// Opaque OS process start-time token (e.g. macOS `sec.usec` from `proc_pidinfo`) to guard against PID reuse.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub proc_start_time: Option<String>,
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

/// Constant-time equality over byte slices (does not short-circuit on content mismatch).
pub fn ct_eq_bytes(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// Constant-time equality over UTF-8 strings.
pub fn ct_eq(a: &str, b: &str) -> bool {
    ct_eq_bytes(a.as_bytes(), b.as_bytes())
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

/// Lowercase hexadecimal SHA-256 digest of `bytes`.
pub fn sha256_hex(bytes: &[u8]) -> String {
    use sha2::{Digest, Sha256};
    Sha256::digest(bytes)
        .iter()
        .map(|b| format!("{b:02x}"))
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

    #[test]
    fn versions_parse_strictly() {
        assert_eq!(parse_version("0.2"), Some((0, 2)));
        assert_eq!(parse_version("1.10.3"), Some((1, 10)));
        for bad in [
            "",
            "1",
            "1.",
            ".1",
            "a.b",
            "1.2.3.4",
            "-1.0",
            "1.+2",
            "1.2.x",
            "99999999999.0",
        ] {
            assert_eq!(parse_version(bad), None, "{bad}");
        }
        assert_eq!(version_string((0, 2)), "0.2");
    }

    #[test]
    fn ct_eq_matches_only_identical_values() {
        assert!(ct_eq("", ""));
        assert!(ct_eq("deadbeef", "deadbeef"));
        assert!(!ct_eq("deadbeef", "deadbeeg"));
        assert!(!ct_eq("deadbeef", "deadbee"));
        assert!(ct_eq_bytes(b"\x00\xff", b"\x00\xff"));
        assert!(!ct_eq_bytes(b"\x00\xff", b"\x00\xfe"));
    }

    #[test]
    fn host_scope_needs_sixteen_lowercase_hex_and_a_dot() {
        assert_eq!(host_scope("0123456789abcdef.x"), Some("0123456789abcdef"));
        for id in [
            "0123456789abcdef.",
            "0123456789ABCDEF.x",
            "0123456789abcde.x",
            "u12345",
            "nope",
            "0123456789abcdefx.y",
        ] {
            assert_eq!(host_scope(id), None, "{id}");
        }
    }
}
