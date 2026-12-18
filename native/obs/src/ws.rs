//! Minimal HTTP/1.1 request parsing, response formatting, and RFC 6455 WebSocket framing.

use std::io::{self, Read};

use crate::crypto::{base64_encode, sha1};

pub(crate) const MAX_HTTP_HEAD_BYTES: usize = 16_384;
pub(crate) const MAX_WS_CLIENT_FRAME_BYTES: usize = 64 * 1024;
pub(crate) const WS_GUID: &str = "258EAFA5-E914-47DA-95CA-C5AB0DC85B11";

pub(crate) const OP_TEXT: u8 = 0x1;
pub(crate) const OP_BINARY: u8 = 0x2;
pub(crate) const OP_CLOSE: u8 = 0x8;
pub(crate) const OP_PING: u8 = 0x9;
pub(crate) const OP_PONG: u8 = 0xA;

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpRequest {
    pub(crate) method: String,
    pub(crate) path: String,
    pub(crate) host: Option<String>,
    pub(crate) duplicate_host: bool,
    pub(crate) origin: Option<String>,
    pub(crate) duplicate_origin: bool,
    pub(crate) upgrade: Option<String>,
    pub(crate) sec_websocket_key: Option<String>,
    pub(crate) sec_websocket_protocols: Vec<String>,
}

/// Reads an HTTP request head up to `\r\n\r\n`, capped at `MAX_HTTP_HEAD_BYTES`.
///
/// Returns `Ok(None)` on clean EOF/oversized head, or `Ok(Some((req, leftover)))`.
pub(crate) fn read_http_request<R: Read>(
    reader: &mut R,
) -> io::Result<Option<(HttpRequest, Vec<u8>)>> {
    let mut buf = Vec::with_capacity(1024);
    let mut tmp = [0u8; 2048];
    loop {
        if let Some(end) = find_header_end(&buf) {
            let head = std::str::from_utf8(&buf[..end])
                .map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "non-UTF8 HTTP header"))?;
            let leftover = buf[end + 4..].to_vec();
            return Ok(parse_http_head(head).map(|req| (req, leftover)));
        }
        if buf.len() >= MAX_HTTP_HEAD_BYTES {
            return Ok(None);
        }
        let max_read = (MAX_HTTP_HEAD_BYTES - buf.len()).min(tmp.len());
        let n = reader.read(&mut tmp[..max_read])?;
        if n == 0 {
            return Ok(None);
        }
        buf.extend_from_slice(&tmp[..n]);
    }
}

fn find_header_end(buf: &[u8]) -> Option<usize> {
    buf.windows(4).position(|w| w == b"\r\n\r\n")
}

pub(crate) fn parse_http_head(head: &str) -> Option<HttpRequest> {
    let mut lines = head.split("\r\n");
    let request_line = lines.next()?;
    let mut parts = request_line.split_ascii_whitespace();
    let method = parts.next()?.to_string();
    let target = parts.next()?.to_string();
    let path = target.split('?').next().unwrap_or("/").to_string();

    let mut host = None;
    let mut duplicate_host = false;
    let mut origin = None;
    let mut duplicate_origin = false;
    let mut upgrade = None;
    let mut sec_websocket_key = None;
    let mut sec_websocket_protocols = Vec::new();

    for line in lines {
        if line.is_empty() {
            continue;
        }
        let Some((raw_name, raw_val)) = line.split_once(':') else {
            continue;
        };
        let name = raw_name.trim_ascii().to_ascii_lowercase();
        let val = raw_val.trim_ascii().to_string();
        match name.as_str() {
            "host" => {
                if host.is_some() {
                    duplicate_host = true;
                } else {
                    host = Some(val);
                }
            }
            "origin" => {
                if origin.is_some() {
                    duplicate_origin = true;
                } else {
                    origin = Some(val);
                }
            }
            "upgrade" => {
                upgrade = Some(val);
            }
            "sec-websocket-key" => {
                sec_websocket_key = Some(val);
            }
            "sec-websocket-protocol" => {
                for item in val.split(',') {
                    let trimmed = item.trim_ascii();
                    if !trimmed.is_empty() {
                        sec_websocket_protocols.push(trimmed.to_string());
                    }
                }
            }
            _ => {}
        }
    }

    Some(HttpRequest {
        method,
        path,
        host,
        duplicate_host,
        origin,
        duplicate_origin,
        upgrade,
        sec_websocket_key,
        sec_websocket_protocols,
    })
}

/// Formats an HTTP/1.1 response with standard no-cache / nosniff / close headers.
pub(crate) fn http_response(
    status: &str,
    content_type: &str,
    body: &[u8],
    extra_headers: &str,
) -> Vec<u8> {
    let head = format!(
        "HTTP/1.1 {status}\r\n\
         Content-Type: {content_type}\r\n\
         Content-Length: {}\r\n\
         Cache-Control: no-store\r\n\
         X-Content-Type-Options: nosniff\r\n\
         Connection: close\r\n\
         {extra_headers}\r\n",
        body.len()
    );
    let mut out = Vec::with_capacity(head.len() + body.len());
    out.extend_from_slice(head.as_bytes());
    out.extend_from_slice(body);
    out
}

/// Computes the RFC 6455 `Sec-WebSocket-Accept` value for `client_key`.
pub(crate) fn websocket_accept(client_key: &str) -> String {
    let mut input = Vec::with_capacity(client_key.len() + WS_GUID.len());
    input.extend_from_slice(client_key.as_bytes());
    input.extend_from_slice(WS_GUID.as_bytes());
    base64_encode(&sha1(&input))
}

/// Formats the `101 Switching Protocols` response selecting `protocol`.
pub(crate) fn websocket_upgrade_response(accept: &str, protocol: &str) -> Vec<u8> {
    format!(
        "HTTP/1.1 101 Switching Protocols\r\n\
         Upgrade: websocket\r\n\
         Connection: Upgrade\r\n\
         Sec-WebSocket-Accept: {accept}\r\n\
         Sec-WebSocket-Protocol: {protocol}\r\n\r\n"
    )
    .into_bytes()
}

/// Encodes an unmasked server-to-client RFC 6455 WebSocket frame (`FIN = 1`).
pub(crate) fn encode_frame(opcode: u8, payload: &[u8]) -> Vec<u8> {
    let n = payload.len();
    let header_len = if n < 126 {
        2
    } else if n <= u16::MAX as usize {
        4
    } else {
        10
    };
    let mut out = Vec::with_capacity(header_len + n);
    out.push(0x80 | (opcode & 0x0f));
    if n < 126 {
        out.push(n as u8);
    } else if n <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(n as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(n as u64).to_be_bytes());
    }
    out.extend_from_slice(payload);
    out
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ClientFrame {
    pub(crate) opcode: u8,
    pub(crate) payload: Vec<u8>,
}

/// Reads RFC 6455 client WebSocket frames, consuming any pre-buffered leftover bytes first.
pub(crate) struct WsFrameReader<R> {
    inner: R,
    leftover: Vec<u8>,
    offset: usize,
}

impl<R: Read> WsFrameReader<R> {
    pub(crate) fn new(inner: R, leftover: Vec<u8>) -> Self {
        Self {
            inner,
            leftover,
            offset: 0,
        }
    }

    fn read_exact_bytes(&mut self, dst: &mut [u8]) -> io::Result<()> {
        let mut written = 0;
        if self.offset < self.leftover.len() {
            let avail = self.leftover.len() - self.offset;
            let take = avail.min(dst.len());
            dst[..take].copy_from_slice(&self.leftover[self.offset..self.offset + take]);
            self.offset += take;
            written += take;
            if self.offset == self.leftover.len() {
                self.leftover.clear();
                self.offset = 0;
            }
        }
        if written < dst.len() {
            self.inner.read_exact(&mut dst[written..])?;
        }
        Ok(())
    }

    pub(crate) fn read_frame(&mut self) -> io::Result<ClientFrame> {
        let mut hdr = [0u8; 2];
        self.read_exact_bytes(&mut hdr)?;
        let opcode = hdr[0] & 0x0f;
        let masked = (hdr[1] & 0x80) != 0;
        let len7 = hdr[1] & 0x7f;

        let len: usize = match len7 {
            0..=125 => usize::from(len7),
            126 => {
                let mut ext = [0u8; 2];
                self.read_exact_bytes(&mut ext)?;
                usize::from(u16::from_be_bytes(ext))
            }
            _ => {
                let mut ext = [0u8; 8];
                self.read_exact_bytes(&mut ext)?;
                let raw = u64::from_be_bytes(ext);
                usize::try_from(raw).map_err(|_| {
                    io::Error::new(io::ErrorKind::InvalidData, "websocket frame too large")
                })?
            }
        };

        if len > MAX_WS_CLIENT_FRAME_BYTES || (opcode >= 0x8 && len > 125) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "websocket frame exceeds allowed client limit",
            ));
        }

        let mask = if masked {
            let mut m = [0u8; 4];
            self.read_exact_bytes(&mut m)?;
            Some(m)
        } else {
            None
        };

        let mut payload = vec![0u8; len];
        if len > 0 {
            self.read_exact_bytes(&mut payload)?;
            if let Some(m) = mask {
                for (i, byte) in payload.iter_mut().enumerate() {
                    *byte ^= m[i % 4];
                }
            }
        }

        Ok(ClientFrame { opcode, payload })
    }
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn mask_client_frame(opcode: u8, payload: &[u8], mask: [u8; 4]) -> Vec<u8> {
        let mut out = Vec::new();
        out.push(0x80 | (opcode & 0x0f));
        if payload.len() < 126 {
            out.push(0x80 | (payload.len() as u8));
        } else {
            out.push(0x80 | 126);
            out.extend_from_slice(&(payload.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(&mask);
        for (i, &b) in payload.iter().enumerate() {
            out.push(b ^ mask[i % 4]);
        }
        out
    }

    #[test]
    fn parse_http_headers_handles_query_and_multiple_protocols() {
        let raw = b"GET /ws?foo=1 HTTP/1.1\r\n\
            Host: 127.0.0.1:41234\r\n\
            Origin: http://127.0.0.1:41234\r\n\
            Upgrade: WebSocket\r\n\
            Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
            Sec-WebSocket-Protocol: chat, monio.deadbeef\r\n\r\nextra";
        let mut cursor = Cursor::new(&raw[..]);
        let (req, leftover) = read_http_request(&mut cursor).unwrap().unwrap();
        assert_eq!(req.method, "GET");
        assert_eq!(req.path, "/ws");
        assert_eq!(req.host.as_deref(), Some("127.0.0.1:41234"));
        assert!(!req.duplicate_host);
        assert_eq!(req.origin.as_deref(), Some("http://127.0.0.1:41234"));
        assert!(!req.duplicate_origin);
        assert_eq!(req.upgrade.as_deref(), Some("WebSocket"));
        assert_eq!(
            req.sec_websocket_key.as_deref(),
            Some("dGhlIHNhbXBsZSBub25jZQ==")
        );
        assert_eq!(req.sec_websocket_protocols, vec!["chat", "monio.deadbeef"]);
        assert_eq!(leftover, b"extra");
    }

    #[test]
    fn duplicate_host_and_origin_are_flagged() {
        let head = "GET / HTTP/1.1\r\nHost: 127.0.0.1:1000\r\nHost: evil.example\r\nOrigin: http://127.0.0.1:1000\r\nOrigin: http://evil.example";
        let req = parse_http_head(head).unwrap();
        assert!(req.duplicate_host);
        assert!(req.duplicate_origin);
    }

    #[test]
    fn encode_frame_lengths_cover_short_16bit_and_64bit() {
        let short = encode_frame(OP_TEXT, b"hi");
        assert_eq!(short, vec![0x81, 0x02, b'h', b'i']);

        let med = encode_frame(OP_BINARY, &[0xaa; 126]);
        assert_eq!(med[0], 0x82);
        assert_eq!(med[1], 126);
        assert_eq!(&med[2..4], &126u16.to_be_bytes());
        assert_eq!(med.len(), 4 + 126);

        let large = encode_frame(OP_BINARY, &[0xbb; 65_536]);
        assert_eq!(large[0], 0x82);
        assert_eq!(large[1], 127);
        assert_eq!(&large[2..10], &65_536u64.to_be_bytes());
        assert_eq!(large.len(), 10 + 65_536);
    }

    #[test]
    fn reader_unmasks_client_frames_including_leftover_bytes() {
        let f1 = mask_client_frame(OP_PING, b"ping-1", [1, 2, 3, 4]);
        let f2 = mask_client_frame(OP_CLOSE, &[], [9, 8, 7, 6]);
        let split = 3;
        let leftover = f1[..split].to_vec();
        let rest = [&f1[split..], &f2[..]].concat();

        let mut reader = WsFrameReader::new(Cursor::new(rest), leftover);
        let parsed1 = reader.read_frame().unwrap();
        assert_eq!(parsed1.opcode, OP_PING);
        assert_eq!(parsed1.payload, b"ping-1");

        let parsed2 = reader.read_frame().unwrap();
        assert_eq!(parsed2.opcode, OP_CLOSE);
        assert!(parsed2.payload.is_empty());
    }
}
