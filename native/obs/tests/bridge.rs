use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::thread;
use std::time::{Duration, Instant};

use monio_native_obs::{ObsAudioChunk, ObsBridge, ObsError, ObsVideoFrame, PublicationSpec};

struct HttpRawResponse {
    status_code: u16,
    status_line: String,
    headers: Vec<(String, String)>,
    body: Vec<u8>,
}

impl HttpRawResponse {
    fn header(&self, name: &str) -> Option<&str> {
        let target = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| k == &target)
            .map(|(_, v)| v.as_str())
    }
}

fn send_raw_http(port: u16, req: &str) -> HttpRawResponse {
    let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
    stream
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream
        .set_write_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    stream.write_all(req.as_bytes()).unwrap();
    stream.flush().unwrap();

    let mut raw = Vec::new();
    stream.read_to_end(&mut raw).unwrap();

    let end = raw
        .windows(4)
        .position(|w| w == b"\r\n\r\n")
        .expect("HTTP response header terminator");
    let head = std::str::from_utf8(&raw[..end]).unwrap();
    let body = raw[end + 4..].to_vec();

    let mut lines = head.split("\r\n");
    let status_line = lines.next().unwrap().to_string();
    let status_code = status_line
        .split_ascii_whitespace()
        .nth(1)
        .unwrap()
        .parse::<u16>()
        .unwrap();

    let mut headers = Vec::new();
    for line in lines {
        if let Some((k, v)) = line.split_once(':') {
            headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }

    HttpRawResponse {
        status_code,
        status_line,
        headers,
        body,
    }
}

struct TestWsClient {
    reader: BufReader<TcpStream>,
    upgrade: HttpRawResponse,
}

#[derive(Debug, PartialEq, Eq)]
struct WsMsg {
    opcode: u8,
    payload: Vec<u8>,
}

impl TestWsClient {
    fn connect(
        port: u16,
        host: &str,
        origin: Option<&str>,
        protocol: Option<&str>,
    ) -> Result<Self, HttpRawResponse> {
        let mut stream = TcpStream::connect(("127.0.0.1", port)).expect("connect loopback");
        stream
            .set_read_timeout(Some(Duration::from_secs(5)))
            .unwrap();
        stream
            .set_write_timeout(Some(Duration::from_secs(5)))
            .unwrap();

        let mut req = format!(
            "GET /ws HTTP/1.1\r\n\
             Host: {host}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n"
        );
        if let Some(org) = origin {
            req.push_str(&format!("Origin: {org}\r\n"));
        }
        if let Some(proto) = protocol {
            req.push_str(&format!("Sec-WebSocket-Protocol: {proto}\r\n"));
        }
        req.push_str("\r\n");
        stream.write_all(req.as_bytes()).unwrap();
        stream.flush().unwrap();

        let mut reader = BufReader::new(stream);
        let mut status_line = String::new();
        reader.read_line(&mut status_line).unwrap();
        let status_line = status_line.trim_end_matches("\r\n").to_string();
        let status_code = status_line
            .split_ascii_whitespace()
            .nth(1)
            .unwrap()
            .parse::<u16>()
            .unwrap();

        let mut headers = Vec::new();
        loop {
            let mut line = String::new();
            reader.read_line(&mut line).unwrap();
            let trimmed = line.trim_end_matches("\r\n");
            if trimmed.is_empty() {
                break;
            }
            if let Some((k, v)) = trimmed.split_once(':') {
                headers.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
            }
        }

        let resp = HttpRawResponse {
            status_code,
            status_line,
            headers,
            body: Vec::new(),
        };

        if status_code == 101 {
            Ok(Self {
                reader,
                upgrade: resp,
            })
        } else {
            let mut rest = Vec::new();
            let _ = reader.read_to_end(&mut rest);
            Err(HttpRawResponse { body: rest, ..resp })
        }
    }

    fn set_read_timeout(&self, timeout: Option<Duration>) {
        self.reader.get_ref().set_read_timeout(timeout).unwrap();
    }

    fn read_msg(&mut self) -> std::io::Result<WsMsg> {
        let mut hdr = [0u8; 2];
        self.reader.read_exact(&mut hdr)?;
        let opcode = hdr[0] & 0x0f;
        let masked = (hdr[1] & 0x80) != 0;
        assert!(!masked, "server frames must not be masked");
        let len7 = hdr[1] & 0x7f;
        let len: usize = match len7 {
            0..=125 => usize::from(len7),
            126 => {
                let mut ext = [0u8; 2];
                self.reader.read_exact(&mut ext)?;
                usize::from(u16::from_be_bytes(ext))
            }
            _ => {
                let mut ext = [0u8; 8];
                self.reader.read_exact(&mut ext)?;
                usize::try_from(u64::from_be_bytes(ext)).unwrap()
            }
        };
        let mut payload = vec![0u8; len];
        if len > 0 {
            self.reader.read_exact(&mut payload)?;
        }
        Ok(WsMsg { opcode, payload })
    }

    fn send_masked(&mut self, opcode: u8, payload: &[u8]) {
        let mask = [0x12u8, 0x34, 0x56, 0x78];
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
        let stream = self.reader.get_mut();
        stream.write_all(&out).unwrap();
        stream.flush().unwrap();
    }
}

#[test]
fn start_stop_and_not_listening_by_default() {
    let bridge = ObsBridge::new();
    assert!(!bridge.is_listening());
    assert_eq!(bridge.port(), 0);
    assert_eq!(bridge.viewer_count(), 0);
    assert!(bridge.publications().is_empty());

    let err = bridge
        .publish(PublicationSpec::new(Some("cam".into()), None))
        .unwrap_err();
    assert!(matches!(err, ObsError::NotListening));

    bridge.start().unwrap();
    assert!(bridge.is_listening());
    let first_port = bridge.port();
    assert_ne!(first_port, 0);

    // Calling start() again while listening is idempotent and keeps the same port.
    bridge.start().unwrap();
    assert_eq!(bridge.port(), first_port);

    let pub_info = bridge
        .publish(PublicationSpec::new(
            Some("video-1".into()),
            Some("audio-1".into()),
        ))
        .unwrap();
    assert_eq!(pub_info.port, first_port);
    assert_eq!(pub_info.token.len(), 32);
    assert!(
        pub_info
            .token
            .bytes()
            .all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b))
    );
    assert_eq!(pub_info.id.len(), 36);
    assert_eq!(
        pub_info.url,
        format!("http://127.0.0.1:{first_port}/#{}", pub_info.token)
    );
    assert_eq!(bridge.publications(), vec![pub_info]);

    // Loopback TCP connection works while started.
    let stream = TcpStream::connect(("127.0.0.1", first_port));
    assert!(stream.is_ok());
    drop(stream);

    bridge.stop();
    assert!(!bridge.is_listening());
    assert_eq!(bridge.port(), 0);
    assert_eq!(bridge.viewer_count(), 0);
    assert!(bridge.publications().is_empty());

    // After stop(), the old listener socket is closed.
    assert!(TcpStream::connect(("127.0.0.1", first_port)).is_err());

    // Restarting works cleanly.
    bridge.start().unwrap();
    assert!(bridge.is_listening());
    assert_ne!(bridge.port(), 0);
    bridge.stop();
}

#[test]
fn http_host_origin_csp_and_no_token_leak() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let pub_info = bridge
        .publish(PublicationSpec::new(Some("v".into()), Some("a".into())))
        .unwrap();

    // Bad Host headers -> 403 Forbidden.
    for bad_req in [
        "GET / HTTP/1.1\r\nHost: evil.example:80\r\n\r\n".to_string(),
        format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{}\r\n\r\n",
            port.saturating_add(1)
        ),
        "GET / HTTP/1.1\r\n\r\n".to_string(),
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nHost: evil.example\r\n\r\n"),
    ] {
        let r = send_raw_http(port, &bad_req);
        assert_eq!(r.status_code, 403, "expected 403 for {bad_req:?}");
    }

    // Bad Origin headers -> 403 Forbidden.
    for bad_origin in [
        "http://evil.example",
        &format!("https://127.0.0.1:{port}"),
        &format!("http://localhost:{port}"),
    ] {
        let req =
            format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: {bad_origin}\r\n\r\n");
        let r = send_raw_http(port, &req);
        assert_eq!(r.status_code, 403, "expected 403 for Origin {bad_origin}");
    }

    // Non-GET -> 405 Method Not Allowed.
    let post = send_raw_http(
        port,
        &format!("POST / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(post.status_code, 405);

    // Unknown path -> 404 Not Found.
    let not_found = send_raw_http(
        port,
        &format!("GET /missing HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
    );
    assert_eq!(not_found.status_code, 404);

    // Valid Hosts and Origins -> 200 OK with CSP, security headers, and no token in HTML.
    let valid_cases = [
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n"),
        format!(
            "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: http://127.0.0.1:{port}\r\n\r\n"
        ),
        format!(
            "GET / HTTP/1.1\r\nHost: localhost:{port}\r\nOrigin: http://localhost:{port}\r\n\r\n"
        ),
        format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nOrigin: null\r\n\r\n"),
    ];

    let expected_csp = format!(
        "default-src 'none'; script-src 'unsafe-inline' blob:; worker-src blob:; connect-src ws://127.0.0.1:{port}; img-src blob: data:; style-src 'unsafe-inline'"
    );

    for req in valid_cases {
        let r = send_raw_http(port, &req);
        assert_eq!(r.status_code, 200, "expected 200 for {req:?}");
        assert_eq!(r.header("content-type"), Some("text/html; charset=utf-8"));
        assert_eq!(
            r.header("content-security-policy"),
            Some(expected_csp.as_str())
        );
        assert_eq!(r.header("cache-control"), Some("no-store"));
        assert_eq!(r.header("x-content-type-options"), Some("nosniff"));
        assert_eq!(r.header("x-frame-options"), Some("DENY"));
        assert_eq!(r.header("referrer-policy"), Some("no-referrer"));

        let html = std::str::from_utf8(&r.body).unwrap();
        assert!(html.starts_with("<!doctype html>"));
        assert!(html.contains("this.ch=2;"));
        assert!(html.contains("new WebSocket('ws://'+location.host+'/ws',['monio.'+tok]);"));
        assert!(!html.contains(&pub_info.token));
        assert!(!html.contains(&pub_info.id));
    }
}

#[test]
fn ws_auth_backoff_and_valid_hello_handshake() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let pub_full = bridge
        .publish(PublicationSpec::new(Some("v".into()), Some("a".into())))
        .unwrap();
    let pub_video_only = bridge
        .publish(PublicationSpec::new(Some("v2".into()), None))
        .unwrap();

    let host = format!("127.0.0.1:{port}");

    // Bad Host / Origin on /ws -> 403 immediately.
    let bad_origin = TestWsClient::connect(
        port,
        &host,
        Some("http://evil.example"),
        Some(&format!("monio.{}", pub_full.token)),
    )
    .err()
    .expect("bad origin must fail");
    assert_eq!(bad_origin.status_code, 403);

    // First wrong token -> 401 with ~250ms backoff.
    let t1 = Instant::now();
    let err1 = TestWsClient::connect(
        port,
        &host,
        Some(&format!("http://{host}")),
        Some("monio.deadbeefdeadbeefdeadbeefdeadbeef"),
    )
    .err()
    .expect("wrong token must return 401");
    let elapsed1 = t1.elapsed();
    assert_eq!(err1.status_code, 401);
    assert!(
        elapsed1 >= Duration::from_millis(200),
        "expected >=200ms progressive backoff on 1st failure, got {elapsed1:?}"
    );

    // Second wrong token -> 401 with ~500ms backoff.
    let t2 = Instant::now();
    let err2 = TestWsClient::connect(port, &host, None, None)
        .err()
        .expect("missing protocol must return 401");
    let elapsed2 = t2.elapsed();
    assert_eq!(err2.status_code, 401);
    assert!(
        elapsed2 >= Duration::from_millis(450),
        "expected >=450ms progressive backoff on 2nd failure, got {elapsed2:?}"
    );

    // Valid monio.<token> -> 101 Switching Protocols + RFC 6455 Sec-WebSocket-Accept + hello JSON.
    let proto_full = format!("monio.{}", pub_full.token);
    let mut ws1 = TestWsClient::connect(
        port,
        &host,
        Some(&format!("http://{host}")),
        Some(&proto_full),
    )
    .unwrap_or_else(|e| {
        panic!(
            "valid handshake failed: {} {}",
            e.status_line, e.status_code
        )
    });
    assert_eq!(ws1.upgrade.status_code, 101);
    assert_eq!(
        ws1.upgrade.header("sec-websocket-accept"),
        Some("s3pPLMBiTxaQ9kYGzzhZRbK+xOo=")
    );
    assert_eq!(
        ws1.upgrade.header("sec-websocket-protocol"),
        Some(proto_full.as_str())
    );
    let hello1 = ws1.read_msg().unwrap();
    assert_eq!(hello1.opcode, 1);
    assert_eq!(
        std::str::from_utf8(&hello1.payload).unwrap(),
        r#"{"hello":1,"video":true,"audio":true}"#
    );

    // Video-only publication sends video:true, audio:false.
    let proto_v = format!("monio.{}", pub_video_only.token);
    let mut ws2 = TestWsClient::connect(port, &host, None, Some(&proto_v))
        .unwrap_or_else(|e| panic!("valid handshake failed: {}", e.status_code));
    let hello2 = ws2.read_msg().unwrap();
    assert_eq!(hello2.opcode, 1);
    assert_eq!(
        std::str::from_utf8(&hello2.payload).unwrap(),
        r#"{"hello":1,"video":true,"audio":false}"#
    );
    assert_eq!(bridge.viewer_count(), 2);
}

#[test]
fn max_four_viewers_per_publication_fifth_gets_503() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let host = format!("127.0.0.1:{port}");
    let pub1 = bridge
        .publish(PublicationSpec::new(Some("v1".into()), None))
        .unwrap();
    let pub2 = bridge
        .publish(PublicationSpec::new(Some("v2".into()), None))
        .unwrap();

    let proto1 = format!("monio.{}", pub1.token);
    let mut viewers = Vec::new();
    for _ in 0..4 {
        let mut ws = TestWsClient::connect(port, &host, None, Some(&proto1))
            .unwrap_or_else(|e| panic!("expected 101, got {}", e.status_code));
        assert_eq!(ws.read_msg().unwrap().opcode, 1);
        viewers.push(ws);
    }
    assert_eq!(bridge.publication_viewer_count(&pub1.id), 4);
    assert_eq!(bridge.viewer_count(), 4);

    // 5th viewer on pub1 gets 503 Service Unavailable.
    let fifth = TestWsClient::connect(port, &host, None, Some(&proto1))
        .err()
        .expect("5th viewer must receive 503");
    assert_eq!(fifth.status_code, 503);
    assert_eq!(bridge.viewer_count(), 4);

    // Second publication still accepts viewers independently.
    let proto2 = format!("monio.{}", pub2.token);
    let mut ws_other = TestWsClient::connect(port, &host, None, Some(&proto2))
        .unwrap_or_else(|e| panic!("pub2 should accept viewer, got {}", e.status_code));
    assert_eq!(ws_other.read_msg().unwrap().opcode, 1);
    assert_eq!(bridge.viewer_count(), 5);

    // Closing one viewer on pub1 frees a slot.
    drop(viewers.pop());
    let deadline = Instant::now() + Duration::from_secs(2);
    while bridge.publication_viewer_count(&pub1.id) == 4 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(bridge.publication_viewer_count(&pub1.id), 3);

    let mut replacement = TestWsClient::connect(port, &host, None, Some(&proto1))
        .unwrap_or_else(|e| panic!("replacement viewer failed: {}", e.status_code));
    assert_eq!(replacement.read_msg().unwrap().opcode, 1);
    assert_eq!(bridge.publication_viewer_count(&pub1.id), 4);
}

#[test]
fn video_and_audio_wire_formats_plus_latest_wins_and_bounded_fifo() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let host = format!("127.0.0.1:{port}");
    let pub_info = bridge
        .publish(PublicationSpec::new(
            Some("v-track".into()),
            Some("a-track".into()),
        ))
        .unwrap();

    let mut ws = TestWsClient::connect(
        port,
        &host,
        None,
        Some(&format!("monio.{}", pub_info.token)),
    )
    .unwrap_or_else(|e| panic!("connect failed: {}", e.status_code));
    assert_eq!(ws.read_msg().unwrap().opcode, 1);

    // Normal video frame.
    let jpeg_small = vec![0xff, 0xd8, 0xff, 0xe0, 0x11, 0x22, 0xff, 0xd9];
    bridge.push_video(
        "v-track",
        &ObsVideoFrame {
            pts_ns: 0x0102_0304_0506_0708,
            width: 1280,
            height: 720,
            jpeg: jpeg_small.clone(),
        },
    );
    let v_msg = ws.read_msg().unwrap();
    assert_eq!(v_msg.opcode, 2);
    assert_eq!(v_msg.payload[0], 1);
    assert_eq!(
        u64::from_be_bytes(v_msg.payload[1..9].try_into().unwrap()),
        0x0102_0304_0506_0708
    );
    assert_eq!(
        u32::from_be_bytes(v_msg.payload[9..13].try_into().unwrap()),
        1280
    );
    assert_eq!(
        u32::from_be_bytes(v_msg.payload[13..17].try_into().unwrap()),
        720
    );
    assert_eq!(&v_msg.payload[17..], jpeg_small.as_slice());

    // Large video frame (> 65535 bytes -> 64-bit WebSocket payload length).
    let mut jpeg_large = vec![0xab; 70_000];
    jpeg_large[0] = 0xff;
    jpeg_large[1] = 0xd8;
    bridge.push_video(
        "v-track",
        &ObsVideoFrame {
            pts_ns: 99,
            width: 1920,
            height: 1080,
            jpeg: jpeg_large.clone(),
        },
    );
    let v_large_msg = ws.read_msg().unwrap();
    assert_eq!(v_large_msg.opcode, 2);
    assert_eq!(v_large_msg.payload[0], 1);
    assert_eq!(
        u64::from_be_bytes(v_large_msg.payload[1..9].try_into().unwrap()),
        99
    );
    assert_eq!(&v_large_msg.payload[17..], jpeg_large.as_slice());

    // Audio chunk wire format: [2, pts_be64, sr_be32, ch_be16, frames_be32, f32le...].
    let f32le: Vec<u8> = [0.25f32, -0.5f32]
        .into_iter()
        .flat_map(f32::to_le_bytes)
        .collect();
    bridge.push_audio(
        "a-track",
        &ObsAudioChunk {
            pts_ns: 555_000,
            sample_rate: 48_000,
            channels: 2,
            frames: 1,
            f32le: f32le.clone(),
        },
    );
    let a_msg = ws.read_msg().unwrap();
    assert_eq!(a_msg.opcode, 2);
    assert_eq!(a_msg.payload[0], 2);
    assert_eq!(
        u64::from_be_bytes(a_msg.payload[1..9].try_into().unwrap()),
        555_000
    );
    assert_eq!(
        u32::from_be_bytes(a_msg.payload[9..13].try_into().unwrap()),
        48_000
    );
    assert_eq!(
        u16::from_be_bytes(a_msg.payload[13..15].try_into().unwrap()),
        2
    );
    assert_eq!(
        u32::from_be_bytes(a_msg.payload[15..19].try_into().unwrap()),
        1
    );
    assert_eq!(&a_msg.payload[19..], f32le.as_slice());

    // End-to-end slow-reader stall: burst >5 MiB audio and 20 video frames (256 KiB each)
    // before the client reads. Bounded audio FIFO drops oldest audio chunks and latest-wins
    // video slot coalesces queued video frames, always preserving the latest item.
    let big_audio_bytes = vec![0x3c; 64 * 1024];
    for seq in 0u64..80 {
        bridge.push_audio(
            "a-track",
            &ObsAudioChunk {
                pts_ns: 1_000 + seq,
                sample_rate: 48_000,
                channels: 2,
                frames: 8192,
                f32le: big_audio_bytes.clone(),
            },
        );
    }
    let mut big_video_jpeg = vec![0xee; 256 * 1024];
    big_video_jpeg[0] = 0xff;
    big_video_jpeg[1] = 0xd8;
    for vseq in 1u64..=20 {
        bridge.push_video(
            "v-track",
            &ObsVideoFrame {
                pts_ns: 10_000 + vseq,
                width: 1280,
                height: 720,
                jpeg: big_video_jpeg.clone(),
            },
        );
    }
    thread::sleep(Duration::from_millis(25));

    ws.set_read_timeout(Some(Duration::from_millis(300)));
    let mut audio_pts = Vec::new();
    let mut video_pts = Vec::new();
    while let Ok(msg) = ws.read_msg() {
        assert_eq!(msg.opcode, 2);
        let pts = u64::from_be_bytes(msg.payload[1..9].try_into().unwrap());
        match msg.payload[0] {
            1 => video_pts.push(pts),
            2 => audio_pts.push(pts),
            other => panic!("unexpected packet type {other}"),
        }
    }

    assert!(
        audio_pts.len() < 80,
        "expected bounded audio FIFO to drop oldest chunks, got all {}",
        audio_pts.len()
    );
    assert_eq!(audio_pts.last().copied(), Some(1_079));
    assert!(
        !video_pts.is_empty() && video_pts.len() < 20,
        "expected latest-wins video slot to drop older frames, got {} frames: {:?}",
        video_pts.len(),
        video_pts
    );
    assert_eq!(video_pts.last().copied(), Some(10_020));
}

#[test]
fn ws_ping_pong_read_only_and_client_close() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let host = format!("127.0.0.1:{port}");
    let pub_info = bridge
        .publish(PublicationSpec::new(Some("v".into()), None))
        .unwrap();

    let mut ws = TestWsClient::connect(
        port,
        &host,
        None,
        Some(&format!("monio.{}", pub_info.token)),
    )
    .unwrap_or_else(|e| panic!("connect failed: {}", e.status_code));
    assert_eq!(ws.read_msg().unwrap().opcode, 1);

    // Client command frames (text/binary) are ignored (read-only bridge).
    ws.send_masked(1, br#"{"command":"startRecording"}"#);
    ws.send_masked(2, &[1, 2, 3, 4]);

    // Masked Ping receives Pong with matching payload.
    ws.send_masked(9, b"monio-ping");
    let pong = ws.read_msg().unwrap();
    assert_eq!(pong.opcode, 10);
    assert_eq!(pong.payload, b"monio-ping");

    // Masked Close closes viewer cleanly.
    ws.send_masked(8, &[]);
    let deadline = Instant::now() + Duration::from_secs(2);
    while bridge.viewer_count() > 0 && Instant::now() < deadline {
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(bridge.viewer_count(), 0);
}

#[test]
fn unpublish_closes_connected_viewers_and_revokes_token() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let host = format!("127.0.0.1:{port}");
    let pub1 = bridge
        .publish(PublicationSpec::new(Some("v1".into()), None))
        .unwrap();
    let pub2 = bridge
        .publish(PublicationSpec::new(Some("v2".into()), None))
        .unwrap();

    let mut ws1a = TestWsClient::connect(port, &host, None, Some(&format!("monio.{}", pub1.token)))
        .unwrap_or_else(|e| panic!("ws1a connect failed: {}", e.status_code));
    let mut ws1b = TestWsClient::connect(port, &host, None, Some(&format!("monio.{}", pub1.token)))
        .unwrap_or_else(|e| panic!("ws1b connect failed: {}", e.status_code));
    let mut ws2 = TestWsClient::connect(port, &host, None, Some(&format!("monio.{}", pub2.token)))
        .unwrap_or_else(|e| panic!("ws2 connect failed: {}", e.status_code));

    assert_eq!(ws1a.read_msg().unwrap().opcode, 1);
    assert_eq!(ws1b.read_msg().unwrap().opcode, 1);
    assert_eq!(ws2.read_msg().unwrap().opcode, 1);
    assert_eq!(bridge.viewer_count(), 3);

    // Unpublish pub1 by id; both pub1 sockets close immediately while pub2 stays live.
    assert!(bridge.unpublish(&pub1.id));
    assert!(!bridge.unpublish(&pub1.id));
    assert_eq!(bridge.viewer_count(), 1);
    assert_eq!(bridge.publications(), vec![pub2.clone()]);

    ws1a.set_read_timeout(Some(Duration::from_secs(1)));
    ws1b.set_read_timeout(Some(Duration::from_secs(1)));
    assert!(ws1a.read_msg().is_err(), "ws1a must close on unpublish");
    assert!(ws1b.read_msg().is_err(), "ws1b must close on unpublish");

    // Old token is rejected with 401.
    let revoked = TestWsClient::connect(port, &host, None, Some(&format!("monio.{}", pub1.token)))
        .err()
        .expect("revoked token must fail");
    assert_eq!(revoked.status_code, 401);

    // pub2 viewer still receives frames, and can be unpublished by token.
    bridge.push_video(
        "v2",
        &ObsVideoFrame {
            pts_ns: 42,
            width: 320,
            height: 240,
            jpeg: vec![0xff, 0xd8, 0xff, 0xd9],
        },
    );
    let msg2 = ws2.read_msg().unwrap();
    assert_eq!(msg2.opcode, 2);
    assert_eq!(
        u64::from_be_bytes(msg2.payload[1..9].try_into().unwrap()),
        42
    );

    assert!(bridge.unpublish(&pub2.token));
    assert_eq!(bridge.viewer_count(), 0);
    assert!(ws2.read_msg().is_err(), "ws2 must close on unpublish");
}

#[test]
fn localhost_origin_null_ws_and_stop_closes_active_viewers_and_oversized_head() {
    let bridge = ObsBridge::new();
    bridge.start().unwrap();
    let port = bridge.port();
    let pub_info = bridge
        .publish(PublicationSpec::new(Some("v".into()), None))
        .unwrap();

    // Oversized HTTP request head (> 16 KiB) is dropped without response.
    let mut big_stream = TcpStream::connect(("127.0.0.1", port)).unwrap();
    big_stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let big_header = format!(
        "GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\nX-Pad: {}\r\n\r\n",
        "a".repeat(17_000)
    );
    let _ = big_stream.write_all(big_header.as_bytes());
    let mut raw = Vec::new();
    let _ = big_stream.read_to_end(&mut raw);
    assert!(raw.is_empty());

    // Valid localhost:<port> + Origin: null on /ws succeeds.
    let localhost = format!("localhost:{port}");
    let mut ws = TestWsClient::connect(
        port,
        &localhost,
        Some("null"),
        Some(&format!("monio.{}", pub_info.token)),
    )
    .unwrap_or_else(|e| panic!("localhost ws connect failed: {}", e.status_code));
    assert_eq!(ws.read_msg().unwrap().opcode, 1);
    assert_eq!(bridge.viewer_count(), 1);

    // stop() drops all publications and closes connected viewer sockets immediately.
    bridge.stop();
    assert!(!bridge.is_listening());
    assert_eq!(bridge.port(), 0);
    assert_eq!(bridge.viewer_count(), 0);
    assert!(bridge.publications().is_empty());

    ws.set_read_timeout(Some(Duration::from_secs(1)));
    assert!(
        ws.read_msg().is_err(),
        "stop() must close active viewer sockets"
    );
}
