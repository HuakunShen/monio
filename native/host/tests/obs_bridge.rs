#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(feature = "obs")]
mod with_obs {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use monio_native_core::protocol::b64;
    use serde_json::json;
    use std::io::{BufRead, BufReader, Read, Write};
    use std::net::TcpStream;
    use std::time::Duration;

    fn read_exact_ws_frame(reader: &mut BufReader<TcpStream>) -> (u8, Vec<u8>) {
        let mut head = [0u8; 2];
        reader.read_exact(&mut head).unwrap();
        let opcode = head[0] & 0x0F;
        let len7 = (head[1] & 0x7F) as usize;
        let len = if len7 == 126 {
            let mut ext = [0u8; 2];
            reader.read_exact(&mut ext).unwrap();
            u16::from_be_bytes(ext) as usize
        } else {
            len7
        };
        let mut payload = vec![0u8; len];
        reader.read_exact(&mut payload).unwrap();
        (opcode, payload)
    }

    #[test]
    fn obs_loopback_http_ws_ownership_and_auto_stop() {
        let h = start_host(
            "obs-rpc",
            &["--synthetic", "--approve", "all", "--grant", "obs.publish"],
        );
        let mut c1 = client(&h, "obs-s1");
        c1.open_session_with(&["metadata.list", "target.select", "obs.publish"])
            .unwrap();

        // No listening port until obs.start or obs.publish.
        let st0 = c1.call("obs.status", json!({})).unwrap();
        assert_eq!(st0["listening"], false);
        assert_eq!(st0["port"], 0);

        let pub1 = c1.call("obs.publish", json!({"video": "win-1"})).unwrap();
        let id = pub1["id"].as_str().unwrap().to_string();
        let token = pub1["token"].as_str().unwrap().to_string();
        let port = pub1["port"].as_u64().unwrap() as u16;
        assert!(port > 0);
        assert_eq!(pub1["url"], format!("http://127.0.0.1:{port}/#{token}"));

        // Second session sees the publication id without leaking token/url and cannot unpublish it.
        let mut c2 = client(&h, "obs-s2");
        c2.open_session_with(&["metadata.list", "target.select", "obs.publish"])
            .unwrap();
        let st_other = c2.call("obs.status", json!({})).unwrap();
        assert_eq!(st_other["publications"][0]["ownedBySession"], false);
        assert!(st_other["publications"][0].get("token").is_none());
        let foreign = refused(c2.call("obs.unpublish", json!({"id": id})));
        assert_eq!(
            (foreign.code, foreign.reason.as_deref()),
            (ErrorCode::NotFound, Some("unknownPublication"))
        );

        // Real TCP HTTP GET / on loopback returns the OBS Browser Source HTML.
        let mut http = TcpStream::connect(("127.0.0.1", port)).unwrap();
        http.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        http.write_all(format!("GET / HTTP/1.1\r\nHost: 127.0.0.1:{port}\r\n\r\n").as_bytes())
            .unwrap();
        let mut html = String::new();
        http.read_to_string(&mut html).unwrap();
        assert!(
            html.contains("200 OK") && html.contains("<canvas"),
            "{html}"
        );

        // Real TCP WebSocket handshake receives frame pushed via obs.pushFrame.
        let mut ws = TcpStream::connect(("127.0.0.1", port)).unwrap();
        ws.set_read_timeout(Some(Duration::from_secs(3))).unwrap();
        let req = format!(
            "GET /ws HTTP/1.1\r\n\
             Host: 127.0.0.1:{port}\r\n\
             Origin: http://127.0.0.1:{port}\r\n\
             Upgrade: websocket\r\n\
             Connection: Upgrade\r\n\
             Sec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\
             Sec-WebSocket-Protocol: monio.{token}\r\n\r\n"
        );
        ws.write_all(req.as_bytes()).unwrap();
        let mut reader = BufReader::new(ws);
        let mut status = String::new();
        reader.read_line(&mut status).unwrap();
        assert!(status.contains("101 Switching Protocols"), "{status}");
        loop {
            let mut l = String::new();
            reader.read_line(&mut l).unwrap();
            if l.trim().is_empty() {
                break;
            }
        }

        // Initial message on connect is a text `hello` JSON packet.
        let (hello_op, hello_bytes) = read_exact_ws_frame(&mut reader);
        assert_eq!(hello_op, 1, "initial hello text frame expected");
        let hello_json: serde_json::Value = serde_json::from_slice(&hello_bytes).unwrap();
        assert_eq!(hello_json["hello"], 1);
        assert_eq!(hello_json["video"], true);

        let jpeg = vec![0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0xFF, 0xD9];
        let pushed = c1
            .call(
                "obs.pushFrame",
                json!({
                    "id": id,
                    "ptsNs": 1234,
                    "width": 16,
                    "height": 16,
                    "dataB64": b64(&jpeg),
                }),
            )
            .unwrap();
        assert_eq!(pushed["pushed"], 1);

        let (opcode, frame) = read_exact_ws_frame(&mut reader);
        assert_eq!(opcode, 2, "binary websocket frame expected");
        assert!(frame.len() > jpeg.len());
        assert_eq!(frame[0], 1, "video packet tag = 1");
        assert_eq!(&frame[frame.len() - jpeg.len()..], jpeg.as_slice());

        // Closing owning session revokes publication and shuts down loopback listener.
        c1.call("session.close", json!({})).unwrap();
        drop(c1);

        let st_after = c2.call("obs.status", json!({})).unwrap();
        assert_eq!(st_after["listening"], false);
        assert_eq!(st_after["port"], 0);
        assert_eq!(st_after["publications"], json!([]));
    }
}

#[cfg(not(feature = "obs"))]
mod without_obs {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;
    use std::process::Command;

    #[test]
    fn obs_is_not_compiled_in_and_flag_is_rejected() {
        let h = start_host(
            "obs-off",
            &["--synthetic", "--approve", "all", "--grant", "obs.publish"],
        );
        let mut c = client(&h, "obs-off-c");
        let opened = c
            .call("session.open", json!({"request": ["obs.publish"]}))
            .unwrap();
        assert_eq!(opened["granted"], json!([]));
        assert_eq!(opened["deniedReasons"]["obs.publish"], "notCompiledIn");

        for m in [
            "obs.start",
            "obs.publish",
            "obs.unpublish",
            "obs.stop",
            "obs.status",
            "obs.pushFrame",
            "obs.pushAudio",
        ] {
            let e = refused(c.call(m, json!({})));
            assert_eq!(
                (e.code, e.reason.as_deref()),
                (ErrorCode::Unsupported, Some("notCompiledIn"))
            );
        }

        let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args([
                "--runtime-dir",
                "/nonexistent-obs",
                "--synthetic",
                "--enable-obs",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
}
