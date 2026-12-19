#![cfg(unix)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(feature = "encode")]
mod with_encode {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use monio_native_core::protocol::unb64;
    use serde_json::json;
    use std::path::{Path, PathBuf};

    #[cfg_attr(not(target_os = "macos"), allow(dead_code))]
    fn find_encode_helper() -> Option<PathBuf> {
        if let Ok(p) = std::env::var("MONIO_ENCODE_HELPER")
            && !p.is_empty()
        {
            let pb = PathBuf::from(&p);
            assert!(pb.is_file(), "MONIO_ENCODE_HELPER={p} does not exist");
            return Some(pb);
        }
        let here = Path::new(env!("CARGO_MANIFEST_DIR"));
        let mut cands = vec![here.join("../../swift/.build/debug/monio-encode-helper")];
        if let Ok(b) = std::env::var("MONIO_BUILD_DIR") {
            cands.push(PathBuf::from(b).join("monio-swift/debug/monio-encode-helper"));
        }
        cands.into_iter().find(|p| p.is_file())
    }

    #[test]
    fn encode_synthetic_lifecycle_packets_limit_and_host_restarted() {
        let dir = scratch("enc-rpc");
        let h = start_host_in(
            &dir,
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "stream.encode",
            ],
        );

        let mut c1 = client(&h, "enc-s1");
        c1.open_session_with(&["metadata.list", "target.select", "stream.encode"])
            .unwrap();

        let caps = c1.call("encode.capabilities", json!({})).unwrap();
        assert_eq!(caps["simulated"], true);
        assert!(
            caps["videoCodecs"]
                .as_array()
                .unwrap()
                .contains(&json!("h264"))
        );

        let started = c1
            .call(
                "encode.start",
                json!({
                    "videoCodec": "h264",
                    "audioCodec": "opus",
                    "width": 320,
                    "height": 180,
                    "fps": 30,
                    "bitrateKbps": 1000,
                    "keyframeInterval": 3,
                }),
            )
            .unwrap();
        let enc1 = started["encoderId"].as_str().unwrap().to_string();
        assert_eq!(started["state"], "running");

        let pulled = c1
            .call("encode.pull", json!({"encoderId": enc1, "maxPackets": 6}))
            .unwrap();
        let pkts = pulled["packets"].as_array().unwrap();
        assert_eq!(pkts.len(), 6);
        assert!(
            pkts.iter()
                .any(|p| p["track"] == "video" && p["keyframe"] == true)
        );
        assert!(
            pkts.iter()
                .any(|p| p["track"] == "audio" && p["codec"] == "opus")
        );
        for p in pkts {
            let raw = unb64(p["payloadB64"].as_str().unwrap()).unwrap();
            assert_eq!(raw.len(), p["byteLen"].as_u64().unwrap() as usize);
        }

        let kf = c1
            .call("encode.keyframe", json!({"encoderId": enc1}))
            .unwrap();
        assert_eq!(kf["keyframeRequested"], true);

        // Start a second encoder (reaches default ceiling of 2).
        let started2 = c1.call("encode.start", json!({})).unwrap();
        let enc2 = started2["encoderId"].as_str().unwrap().to_string();
        let limit = refused(c1.call("encode.start", json!({})));
        assert_eq!(
            (limit.code, limit.reason.as_deref()),
            (ErrorCode::ResourceLimit, Some("limitReached"))
        );

        let st = c1.call("encode.state", json!({})).unwrap();
        assert_eq!(st["activeCount"], 2);

        let stopped = c1.call("encode.stop", json!({"encoderId": enc1})).unwrap();
        assert_eq!(stopped["stopped"], true);

        // Restart host in a fresh dir and verify stale encoderId is rejected as hostRestarted.
        let _ = enc2;
        drop(c1);
        drop(h);

        let h2 = start_host(
            "enc-rpc-2",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "stream.encode",
            ],
        );
        let mut c2 = client(&h2, "enc-s2");
        c2.open_session_with(&["metadata.list", "target.select", "stream.encode"])
            .unwrap();
        let stale = refused(c2.call("encode.pull", json!({"encoderId": enc1, "maxPackets": 1})));
        assert_eq!(
            (stale.code, stale.reason.as_deref()),
            (ErrorCode::Stopped, Some("hostRestarted"))
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_encode_helper_videotoolbox_h264_e2e() {
        let Some(helper) = find_encode_helper() else {
            eprintln!(
                "skipped real_encode_helper_videotoolbox_h264_e2e: monio-encode-helper not found"
            );
            return;
        };
        let helper_str = helper.to_str().unwrap();
        let h = start_host(
            "enc-real",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "stream.encode",
                "--encode-helper",
                helper_str,
            ],
        );

        let mut c = client(&h, "enc-real-c");
        c.open_session_with(&["metadata.list", "target.select", "stream.encode"])
            .unwrap();

        let caps = c.call("encode.capabilities", json!({})).unwrap();
        assert_eq!(
            caps["simulated"], false,
            "real VideoToolbox helper must report simulated=false"
        );
        assert!(
            caps["videoCodecs"]
                .as_array()
                .unwrap()
                .contains(&json!("h264")),
            "{caps}"
        );

        let started = c
            .call(
                "encode.start",
                json!({
                    "videoCodec": "h264",
                    "width": 320,
                    "height": 180,
                    "fps": 30,
                    "bitrateKbps": 1000,
                    "keyframeInterval": 10,
                }),
            )
            .unwrap();
        let enc_id = started["encoderId"].as_str().unwrap().to_string();
        assert_eq!(started["simulated"], false);

        let p1 = c
            .call("encode.pull", json!({"encoderId": enc_id, "maxPackets": 3}))
            .unwrap();
        let pkts1 = p1["packets"].as_array().unwrap();
        assert_eq!(pkts1.len(), 3);
        assert_eq!(
            pkts1[0]["keyframe"], true,
            "first real VideoToolbox packet must be IDR"
        );
        let first_bytes = unb64(pkts1[0]["payloadB64"].as_str().unwrap()).unwrap();
        assert!(
            first_bytes.windows(4).any(|w| w == [0, 0, 0, 1]),
            "real H.264 payload must contain Annex-B start code"
        );

        c.call("encode.keyframe", json!({"encoderId": enc_id}))
            .unwrap();
        let p2 = c
            .call("encode.pull", json!({"encoderId": enc_id, "maxPackets": 1}))
            .unwrap();
        let forced = &p2["packets"].as_array().unwrap()[0];
        assert_eq!(forced["keyframe"], true, "forced keyframe must yield IDR");

        let stopped = c.call("encode.stop", json!({"encoderId": enc_id})).unwrap();
        assert_eq!(stopped["stopped"], true);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn real_encode_helper_videotoolbox_h264_and_audio_e2e() {
        let Some(helper) = find_encode_helper() else {
            eprintln!(
                "skipped real_encode_helper_videotoolbox_h264_and_audio_e2e: monio-encode-helper not found"
            );
            return;
        };
        let helper_str = helper.to_str().unwrap();
        let h = start_host(
            "enc-real-audio",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "stream.encode",
                "--encode-helper",
                helper_str,
            ],
        );

        let mut c = client(&h, "enc-real-audio-c");
        c.open_session_with(&["metadata.list", "target.select", "stream.encode"])
            .unwrap();

        let caps = c.call("encode.capabilities", json!({})).unwrap();
        assert_eq!(caps["simulated"], false);
        let audio_codecs = caps["audioCodecs"].as_array().unwrap();
        assert!(audio_codecs.contains(&json!("opus")), "{caps}");
        assert!(audio_codecs.contains(&json!("aac")), "{caps}");

        for audio_codec in ["opus", "aac"] {
            let started = c
                .call(
                    "encode.start",
                    json!({
                        "videoCodec": "h264",
                        "audioCodec": audio_codec,
                        "width": 320,
                        "height": 180,
                        "fps": 30,
                        "bitrateKbps": 1000,
                        "keyframeInterval": 10,
                    }),
                )
                .unwrap();
            let enc_id = started["encoderId"].as_str().unwrap().to_string();
            assert_eq!(started["simulated"], false);

            let p1 = c
                .call("encode.pull", json!({"encoderId": enc_id, "maxPackets": 6}))
                .unwrap();
            let pkts1 = p1["packets"].as_array().unwrap();
            assert_eq!(pkts1.len(), 6);

            let p2 = c
                .call("encode.pull", json!({"encoderId": enc_id, "maxPackets": 2}))
                .unwrap();
            let pkts2 = p2["packets"].as_array().unwrap();
            assert_eq!(pkts2.len(), 2);

            let all: Vec<&serde_json::Value> = pkts1.iter().chain(pkts2.iter()).collect();
            let video_pkts: Vec<&&serde_json::Value> =
                all.iter().filter(|p| p["track"] == "video").collect();
            let audio_pkts: Vec<&&serde_json::Value> =
                all.iter().filter(|p| p["track"] == "audio").collect();

            assert!(
                !video_pkts.is_empty(),
                "expected video packets for {audio_codec}"
            );
            assert!(
                !audio_pkts.is_empty(),
                "expected audio packets for {audio_codec}"
            );
            assert_eq!(video_pkts[0]["codec"], "h264");
            assert_eq!(video_pkts[0]["keyframe"], true);

            for ap in &audio_pkts {
                assert_eq!(ap["codec"], audio_codec);
                assert_eq!(ap["keyframe"], true);
                let raw = unb64(ap["payloadB64"].as_str().unwrap()).unwrap();
                assert!(!raw.is_empty());
                assert_eq!(raw.len(), ap["byteLen"].as_u64().unwrap() as usize);
            }

            // Ensure HelperEncoderSession's pending queue preserves contiguous seq across pulls.
            for (idx, p) in all.iter().enumerate() {
                assert_eq!(p["seq"].as_u64().unwrap(), idx as u64, "seq gap at {idx}");
            }

            let stopped = c.call("encode.stop", json!({"encoderId": enc_id})).unwrap();
            assert_eq!(stopped["stopped"], true);
        }
    }
}

#[cfg(not(feature = "encode"))]
mod without_encode {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;
    use std::process::Command;

    #[test]
    fn encode_is_not_compiled_in_and_flag_is_rejected() {
        let h = start_host(
            "enc-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "stream.encode",
            ],
        );
        let mut c = client(&h, "enc-off-c");
        let opened = c
            .call("session.open", json!({"request": ["stream.encode"]}))
            .unwrap();
        assert_eq!(opened["granted"], json!([]));
        assert_eq!(opened["deniedReasons"]["stream.encode"], "notCompiledIn");

        for m in [
            "encode.capabilities",
            "encode.start",
            "encode.pull",
            "encode.keyframe",
            "encode.stop",
            "encode.state",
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
                "/nonexistent-enc",
                "--synthetic",
                "--encode-helper",
                "/x",
            ])
            .output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2));
    }
}
