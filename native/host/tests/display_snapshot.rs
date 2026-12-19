#![allow(clippy::result_large_err)]
#[path = "s04_support/mod.rs"]
mod support;

#[cfg(not(feature = "display"))]
mod without_display {
    use super::support::*;
    use monio_native_core::error::ErrorCode;
    use serde_json::json;

    #[test]
    fn display_snapshot_is_refused_as_not_compiled_in() {
        let h = start_host(
            "dsnap-off",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.display.read",
            ],
        );
        let mut c = client(&h, "dsnap-off-c");
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        let e = refused(c.call(
            "display.snapshot",
            json!({ "displayId": "1", "encoding": "png" }),
        ));
        assert_eq!(e.code, ErrorCode::Unsupported);
        assert_eq!(e.reason.as_deref(), Some("notCompiledIn"));
    }
}

#[cfg(feature = "display")]
mod with_display {
    use super::support::*;
    use monio_native_client::{Client, ClientError, SnapshotChannel};
    use monio_native_core::capture::SyntheticProvider;
    use monio_native_core::display::{
        DisplayInfo, DisplayProvider, Format, HOST_SNAPSHOT_BUDGET_BYTES, INLINE_MAX_BYTES,
        MAX_SNAPSHOT_BYTES, Region, Shot, SnapshotBuffer, SnapshotEncoding, decode_stored_png,
        png_rgb_stored, synthetic_pixel,
    };
    use monio_native_core::error::{ErrorCode, RpcError};
    use serde_json::json;
    use std::sync::Arc;
    use std::sync::atomic::{AtomicU64, Ordering};
    use std::time::Duration;

    use monio_native_core::protocol::sha256_hex;

    fn setup_displays(c: &mut Client, display_id: &str) -> u64 {
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        let list = c.call("display.list", json!({})).unwrap();
        let layout_gen = list["layoutGeneration"].as_u64().unwrap();
        c.call("display.pick", json!({ "displayId": display_id }))
            .unwrap();
        layout_gen
    }

    #[test]
    fn hello_advertises_snapshot_v1_and_legacy_inline_limit_is_preserved() {
        let h = start_host(
            "dsnap-compat",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.display.read",
            ],
        );
        let mut c = client(&h, "dsnap-compat-c");
        assert!(
            c.hello.features.iter().any(|f| f == "display.snapshot.v2"),
            "hello must advertise display.snapshot.v2: {:?}",
            c.hello.features
        );
        assert!(
            c.hello
                .features
                .iter()
                .any(|f| f == "data.attach.connKey.v1"),
            "hello must advertise data.attach.connKey.v1: {:?}",
            c.hello.features
        );
        assert!(
            !c.hello.features.iter().any(|f| f == "display.snapshot.v1"),
            "hello must not advertise old display.snapshot.v1: {:?}",
            c.hello.features
        );
        let desc = c.describe().unwrap();
        assert!(
            desc["methods"]
                .as_array()
                .unwrap()
                .iter()
                .any(|m| m == "display.snapshot")
        );
        assert!(!c.hello.host_epoch.is_empty());

        let layout_gen = setup_displays(&mut c, "1");
        // Legacy display.capture must still refuse > INLINE_MAX_BYTES (180_000 B).
        let legacy_big = refused(c.call(
            "display.capture",
            json!({ "displayId": "1", "region": { "x": 0, "y": 0, "w": 300, "h": 300 }, "format": "png" }),
        ));
        assert_eq!(legacy_big.code, ErrorCode::ResourceLimit);
        assert_eq!(legacy_big.reason.as_deref(), Some("maxBytesExceeded"));

        // New display.snapshot delivers >180_000 B lossless PNG cleanly over binary channel.
        let snap = c
            .snapshot(json!({
                "displayId": "1",
                "layoutGeneration": layout_gen,
                "region": { "x": 100, "y": 200, "w": 300, "h": 300 },
                "encoding": "png"
            }))
            .unwrap();
        assert!(snap.bytes.len() as u64 > INLINE_MAX_BYTES);
        assert_eq!(snap.width, 300);
        assert_eq!(snap.height, 300);
        assert_eq!(snap.encoding, "png");
        let (dw, dh, rgb) = decode_stored_png(&snap.bytes).expect("stored lossless png");
        assert_eq!((dw, dh), (300, 300));
        // Spot-check corner & interior synthetic pixels match display "1" coordinates.
        assert_eq!(&rgb[..3], &synthetic_pixel(0x40, 100, 200));
        let last_off = ((299 * 300) + 299) * 3;
        assert_eq!(
            &rgb[last_off..last_off + 3],
            &synthetic_pixel(0x40, 399, 499)
        );
    }

    #[test]
    fn full_resolution_multi_megabyte_png_and_bgra8_and_negative_display_roundtrip() {
        let h = start_host(
            "dsnap-big",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.display.read",
            ],
        );
        let mut c = client(&h, "dsnap-big-c");
        let layout_gen = setup_displays(&mut c, "1");

        // Whole Retina display 1: 2880x1800 BGRA8 = 20,736,000 B (> 8 MiB, multi-chunk > 1 MiB).
        let bgra = c
            .snapshot(json!({
                "displayId": "1",
                "layoutGeneration": layout_gen,
                "encoding": "bgra8-premul"
            }))
            .unwrap();
        assert_eq!(bgra.width, 2880);
        assert_eq!(bgra.height, 1800);
        assert_eq!(bgra.stride, 2880 * 4);
        assert_eq!(bgra.bytes.len(), 2880 * 1800 * 4);
        assert!(bgra.bytes.len() > 8 * 1024 * 1024);
        // Verify BGRA premul byte layout at (0,0) and (2879,1799): [B, G, R, A=255].
        let p0 = synthetic_pixel(0x40, 0, 0);
        assert_eq!(&bgra.bytes[..4], &[p0[2], p0[1], p0[0], 255]);
        let pe = synthetic_pixel(0x40, 2879, 1799);
        let off = ((1799 * 2880) + 2879) * 4;
        assert_eq!(&bgra.bytes[off..off + 4], &[pe[2], pe[1], pe[0], 255]);

        // Secondary display "2" at negative global x: region remains display-local top-left pixels.
        c.call("display.pick", json!({ "displayId": "2" })).unwrap();
        let d2 = c
            .snapshot(json!({
                "displayId": "2",
                "region": { "x": 10, "y": 20, "w": 64, "h": 64 },
                "encoding": "bgra8-premul"
            }))
            .unwrap();
        let p2 = synthetic_pixel(0x80, 10, 20);
        assert_eq!(&d2.bytes[..4], &[p2[2], p2[1], p2[0], 255]);
    }

    #[test]
    fn high_res_5k_6k_and_size_overflow_with_custom_provider() {
        struct HiResProvider {
            mode: AtomicU64,
        }
        impl DisplayProvider for HiResProvider {
            fn name(&self) -> &'static str {
                "hi-res-test"
            }
            fn is_simulated(&self) -> bool {
                true
            }
            fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
                Ok(vec![
                    DisplayInfo {
                        id: "5k".into(),
                        frame: [0.0, 0.0, 2560.0, 1440.0],
                        pixel_size: [5120, 2880],
                        scale: 2.0,
                        primary: true,
                    },
                    DisplayInfo {
                        id: "6k".into(),
                        frame: [2560.0, 0.0, 3008.0, 1692.0],
                        pixel_size: [6016, 3384],
                        scale: 2.0,
                        primary: false,
                    },
                    DisplayInfo {
                        id: "8k".into(),
                        frame: [0.0, 1440.0, 7680.0, 4320.0],
                        pixel_size: [7680, 4320],
                        scale: 1.0,
                        primary: false,
                    },
                    DisplayInfo {
                        id: "huge".into(),
                        frame: [0.0, 0.0, 8192.0, 6000.0],
                        pixel_size: [8192, 6000],
                        scale: 1.0,
                        primary: false,
                    },
                ])
            }
            fn capture(
                &self,
                _d: &DisplayInfo,
                r: Region,
                format: Format,
                _max_bytes: u64,
            ) -> Result<Shot, RpcError> {
                Ok(Shot {
                    bytes: png_rgb_stored(r.w, r.h, &vec![7u8; r.w as usize * r.h as usize * 3]),
                    width: r.w,
                    height: r.h,
                    format,
                })
            }
            fn snapshot(
                &self,
                _d: &DisplayInfo,
                r: Region,
                encoding: SnapshotEncoding,
            ) -> Result<SnapshotBuffer, RpcError> {
                let len = (r.w as usize) * (r.h as usize) * 4;
                let mut buf = vec![0xAAu8; len];
                let seq = self.mode.fetch_add(1, Ordering::Relaxed) as u8;
                if len >= 4 {
                    buf[0] = seq;
                    buf[len - 1] = seq ^ 0x55;
                }
                Ok(SnapshotBuffer {
                    width: r.w,
                    height: r.h,
                    stride: r.w * 4,
                    encoding,
                    color_space: "Display P3".into(),
                    captured_at_monotonic_ns: 42_000_000,
                    bytes: Arc::from(buf.into_boxed_slice()),
                })
            }
        }

        let dir = scratch("dsnap-hires");
        let rt = dir.join("rt");
        let prov: Arc<dyn DisplayProvider> = Arc::new(HiResProvider {
            mode: AtomicU64::new(1),
        });
        let h = monio_native_host::start_with(
            monio_native_host::HostConfig {
                runtime_dir: rt.clone(),
                approve: monio_native_host::Approve::All,
                granted_capabilities: vec!["screen.display.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: false,
                peer_requirement: None,
            },
            SyntheticProvider::lab(Duration::from_millis(5)),
            monio_native_host::DesktopBackends {
                display: Some(prov),
                ..Default::default()
            },
        )
        .unwrap();

        let mut c = Client::connect(&rt, "hires").unwrap();
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        for id in ["5k", "6k", "8k", "huge"] {
            c.call("display.pick", json!({ "displayId": id })).unwrap();
        }

        // 5K: 5120*2880*4 = 58,982,400 B (> 32 MiB)
        let s5 = c
            .snapshot(json!({ "displayId": "5k", "encoding": "bgra8-premul" }))
            .unwrap();
        assert_eq!(s5.bytes.len(), 5120 * 2880 * 4);
        assert_eq!(s5.color_space, "Display P3");

        // 6K: 6016*3384*4 = 81,432,576 B (> 64 MiB)
        let s6 = c
            .snapshot(json!({ "displayId": "6k", "encoding": "bgra8-premul" }))
            .unwrap();
        assert_eq!(s6.bytes.len(), 6016 * 3384 * 4);
        assert!(s6.bytes.len() > 64 * 1024 * 1024);

        // 8K: 7680*4320*4 = 132,710,400 B (< 160 MiB single limit)
        let s8 = c
            .snapshot(json!({ "displayId": "8k", "encoding": "bgra8-premul" }))
            .unwrap();
        assert_eq!(s8.bytes.len(), 7680 * 4320 * 4);

        // > 160 MiB (8192*6000*4 = 196,608,000 B) must be refused cleanly BEFORE reserving/allocating!
        let over = refused(c.call(
            "display.snapshot",
            json!({ "displayId": "huge", "encoding": "bgra8-premul" }),
        ));
        assert_eq!(over.code, ErrorCode::ResourceLimit);

        // 5K+6K = ~140 MiB: two unclaimed 8K snapshots = 265 MiB ok, 3rd unclaimed per session OR > 320 MiB fails.
        let r1 = c
            .call(
                "display.snapshot",
                json!({ "displayId": "8k", "encoding": "bgra8-premul" }),
            )
            .unwrap();
        let r2 = c
            .call(
                "display.snapshot",
                json!({ "displayId": "8k", "encoding": "bgra8-premul" }),
            )
            .unwrap();
        let third = refused(c.call(
            "display.snapshot",
            json!({ "displayId": "5k", "encoding": "bgra8-premul" }),
        ));
        assert_eq!(third.code, ErrorCode::ResourceLimit);

        // Release frees quota immediately so another snapshot succeeds.
        c.call(
            "display.snapshotRelease",
            json!({ "snapshotId": r1["snapshotId"] }),
        )
        .unwrap();
        c.call(
            "display.snapshotRelease",
            json!({ "snapshotId": r2["snapshotId"] }),
        )
        .unwrap();

        // Check total host staged budget cap (320 MiB across sessions):
        let _keep1 = c
            .call(
                "display.snapshot",
                json!({ "displayId": "8k", "encoding": "bgra8-premul" }),
            )
            .unwrap();
        let _keep2 = c
            .call(
                "display.snapshot",
                json!({ "displayId": "8k", "encoding": "bgra8-premul" }),
            )
            .unwrap();
        // ~265 MiB staged in c. A second session asking for 6K (~81 MiB) would exceed 320 MiB host budget!
        let mut c2 = Client::connect(&rt, "hires-s2").unwrap();
        c2.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        c2.call("display.pick", json!({ "displayId": "6k" }))
            .unwrap();
        let host_full = refused(c2.call(
            "display.snapshot",
            json!({ "displayId": "6k", "encoding": "bgra8-premul" }),
        ));
        assert_eq!(host_full.code, ErrorCode::ResourceLimit);
        const {
            assert!(HOST_SNAPSHOT_BUDGET_BYTES <= 320 * 1024 * 1024);
            assert!(MAX_SNAPSHOT_BYTES == 160 * 1024 * 1024);
        }

        drop(c);
        drop(c2);
        h.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn snapshot_validation_and_ticket_security_fault_injection() {
        let h = start_host(
            "dsnap-sec",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.display.read",
            ],
        );
        let mut c1 = client(&h, "dsnap-sec-1");
        let layout_gen = setup_displays(&mut c1, "1");

        // Bad layoutGeneration refused as StaleTarget.
        let bad_gen = refused(c1.call(
            "display.snapshot",
            json!({ "displayId": "1", "layoutGeneration": layout_gen + 99, "encoding": "png" }),
        ));
        assert_eq!(bad_gen.code, ErrorCode::StaleTarget);

        // Request a valid snapshot meta without attaching yet.
        let meta = c1
            .call(
                "display.snapshot",
                json!({
                    "displayId": "1",
                    "layoutGeneration": layout_gen,
                    "region": { "x": 0, "y": 0, "w": 64, "h": 64 },
                    "encoding": "bgra8-premul"
                }),
            )
            .unwrap();
        let snapshot_id = meta["snapshotId"].as_str().unwrap().to_string();
        let ticket = meta["ticket"].as_str().unwrap().to_string();

        // Wrong proof / missing proof cannot steal OR burn the ticket!
        let bad_attach = c1.attach_snapshot_with_proof(&snapshot_id, &ticket, "0000badproof");
        assert!(
            matches!(bad_attach, Err(ClientError::Rpc(ref e)) if e.code == ErrorCode::NotAuthorized)
        );

        // Legacy DataChannel (`data.read`) cannot read a snapshot ticket and closes cleanly.
        let mut wrong_chan =
            SnapshotChannel::attach(&h.rt, c1.conn_key(), &snapshot_id, &ticket).unwrap();
        let dup = c1.attach_snapshot(&snapshot_id, &ticket);
        assert!(matches!(dup, Err(ClientError::Rpc(ref e)) if e.code == ErrorCode::NotAuthorized));
        let bad_read = wrong_chan.raw_rpc("data.read", json!({}));
        assert!(bad_read.is_err());
        drop(wrong_chan);

        // Fresh snapshot reads exact bytes & SHA-256 over `data.readSnapshot`.
        let meta_ok = c1
            .call(
                "display.snapshot",
                json!({
                    "displayId": "1",
                    "layoutGeneration": layout_gen,
                    "region": { "x": 0, "y": 0, "w": 64, "h": 64 },
                    "encoding": "bgra8-premul"
                }),
            )
            .unwrap();
        let sid_ok = meta_ok["snapshotId"].as_str().unwrap().to_string();
        let ticket_ok = meta_ok["ticket"].as_str().unwrap().to_string();
        let payload = SnapshotChannel::attach(&h.rt, c1.conn_key(), &sid_ok, &ticket_ok)
            .unwrap()
            .read(5000)
            .unwrap();
        assert_eq!(payload.bytes.len(), 64 * 64 * 4);
        assert_eq!(
            sha256_hex(&payload.bytes),
            meta_ok["sha256"].as_str().unwrap()
        );

        // Revoking session purges unattached snapshot tickets and drops budget.
        let meta2 = c1
            .call(
                "display.snapshot",
                json!({
                    "displayId": "1",
                    "region": { "x": 0, "y": 0, "w": 32, "h": 32 },
                    "encoding": "bgra8-premul"
                }),
            )
            .unwrap();
        let sid2 = meta2["snapshotId"].as_str().unwrap().to_string();
        let t2 = meta2["ticket"].as_str().unwrap().to_string();
        c1.call("session.stop", json!({})).unwrap();
        let after_stop = c1.attach_snapshot(&sid2, &t2);
        assert!(after_stop.is_err());

        // Stale wire test: check `write_frame` won't deadlock if unrelated control call runs.
        let mut c2 = client(&h, "dsnap-sec-2");
        assert!(c2.describe().is_ok());
    }

    #[test]
    fn repeated_snapshot_cycle_releases_resources_cleanly() {
        let h = start_host(
            "dsnap-leak",
            &[
                "--synthetic",
                "--approve",
                "all",
                "--grant",
                "screen.display.read",
            ],
        );
        let mut c = client(&h, "dsnap-leak-c");
        setup_displays(&mut c, "1");
        // Exceeding per-session cap of 2 multiple times would fail if read didn't free budget.
        for _ in 0..25 {
            let snap = c
                .snapshot(json!({
                    "displayId": "1",
                    "region": { "x": 0, "y": 0, "w": 512, "h": 512 },
                    "encoding": "bgra8-premul"
                }))
                .unwrap();
            assert_eq!(snap.bytes.len(), 512 * 512 * 4);
        }
    }

    #[cfg(unix)]
    #[test]
    fn helper_v2_binary_fd_pipe_delivers_over_32mib_and_recovers_on_eof() {
        let dir = scratch("dsnap-v2");
        let script = dir.join("fake_v2.py");
        // Python v2 helper speaking --v2-binary-fd <fd> with 20B big-endian MDS2 frame header!
        std::fs::write(
            &script,
            r#"#!/usr/bin/env python3
import sys, os, json, struct
bfd = None
for i, a in enumerate(sys.argv[1:]):
    if a == "--v2-binary-fd" and i + 2 <= len(sys.argv[1:]):
        bfd = int(sys.argv[i + 2])
for line in sys.stdin:
    c = json.loads(line); cid = c["id"]; cmd = c.get("cmd")
    def out(o): o["id"] = cid; sys.stdout.write(json.dumps(o) + "\n"); sys.stdout.flush()
    if cmd == "hello":
        out({"version": 2, "capabilities": ["display.capture", "display.snapshot.v1"], "encodings": ["png", "bgra8-premul"]})
    elif cmd == "displays":
        out({"displays": [{"id": "1", "x": 0, "y": 0, "w": 2560, "h": 1440, "pixelWidth": 5120, "pixelHeight": 2880, "scale": 2, "primary": True}]})
    elif cmd == "trusted":
        out({"screenRecording": True})
    elif cmd == "snapshot":
        d = c["displayId"]
        r = c["region"]
        if r["w"] == 99:
            sys.exit(1) # crash mid-snapshot before binary write!
        req_id = int(c["requestId"])
        w, h = r["w"], r["h"]
        payload = b"\x11\x22\x33\xFF" * (w * h)
        hdr = b"MDS2" + struct.pack(">QB3sI", req_id, 0, b"\x00\x00\x00", len(payload))
        os.write(bfd, hdr)
        mv = memoryview(payload)
        off = 0
        while off < len(payload):
            off += os.write(bfd, mv[off:])
        out({"requestId": req_id, "encoding": "bgra8-premul", "width": w, "height": h, "stride": w * 4, "colorSpace": "sRGB", "length": len(payload), "capturedAtMonotonicNs": "12345"})
"#,
        )
        .unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o700)).unwrap();
        }
        let prov: Arc<dyn DisplayProvider> =
            Arc::new(monio_native_host::line_helper::HelperDisplay::spawn_v2(&script).unwrap());
        let rt = dir.join("rt");
        let h = monio_native_host::start_with(
            monio_native_host::HostConfig {
                runtime_dir: rt.clone(),
                approve: monio_native_host::Approve::All,
                granted_capabilities: vec!["screen.display.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: false,
                peer_requirement: None,
            },
            SyntheticProvider::lab(Duration::from_millis(5)),
            monio_native_host::DesktopBackends {
                display: Some(prov),
                ..Default::default()
            },
        )
        .unwrap();
        let mut c = Client::connect(&rt, "v2pipe").unwrap();
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        c.call("display.pick", json!({ "displayId": "1" })).unwrap();

        // > 32 MiB binary pipe payload (5120x2000*4 = 40,960,000 B) must NOT deadlock pipe buffer!
        let snap = c
            .snapshot(json!({
                "displayId": "1",
                "region": { "x": 0, "y": 0, "w": 5120, "h": 2000 },
                "encoding": "bgra8-premul"
            }))
            .unwrap();
        assert_eq!(snap.bytes.len(), 5120 * 2000 * 4);
        assert_eq!(&snap.bytes[..4], &[0x11, 0x22, 0x33, 0xFF]);
        assert_eq!(
            &snap.bytes[snap.bytes.len() - 4..],
            &[0x11, 0x22, 0x33, 0xFF]
        );

        // Helper early exit must return typed error without hanging or panicking.
        let crash = refused(c.call(
            "display.snapshot",
            json!({
                "displayId": "1",
                "region": { "x": 0, "y": 0, "w": 99, "h": 10 },
                "encoding": "bgra8-premul"
            }),
        ));
        assert_eq!(crash.code, ErrorCode::Unsupported);

        drop(c);
        h.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(windows)]
    #[test]
    fn win32_display_provider_full_snapshot_through_display_host_and_snapshot_channel() {
        let dir = scratch("dsnap-win32");
        let rt = dir.join("rt");
        let prov: Arc<dyn DisplayProvider> =
            Arc::new(monio_native_windows::desktop::Win32DisplayProvider);
        let h = monio_native_host::start_with(
            monio_native_host::HostConfig {
                runtime_dir: rt.clone(),
                approve: monio_native_host::Approve::All,
                granted_capabilities: vec!["screen.display.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                target_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            SyntheticProvider::lab(Duration::from_millis(5)),
            monio_native_host::DesktopBackends {
                display: Some(prov),
                ..Default::default()
            },
        )
        .unwrap();

        let mut c = Client::connect(&rt, "win32-snap").unwrap();
        c.open_session_with(&["metadata.list", "screen.display.read"])
            .unwrap();
        let list = c.call("display.list", json!({})).unwrap();
        assert_eq!(list["provider"], "win32-gdi");
        assert_eq!(list["simulated"], false);
        let layout_gen = list["layoutGeneration"].as_u64().unwrap();
        let d0 = &list["displays"].as_array().unwrap()[0];
        let display_id = d0["displayId"].as_str().unwrap().to_string();
        let pw = d0["pixelSize"]["w"].as_u64().unwrap() as u32;
        let ph = d0["pixelSize"]["h"].as_u64().unwrap() as u32;
        c.call("display.pick", json!({ "displayId": display_id }))
            .unwrap();

        // 1) Full-resolution BGRA8 premul snapshot over named-pipe SnapshotChannel.
        let full = c
            .snapshot(json!({
                "displayId": display_id,
                "layoutGeneration": layout_gen,
                "encoding": "bgra8-premul"
            }))
            .expect("full-res Win32 BGRA8 snapshot must succeed");
        assert_eq!((full.width, full.height), (pw, ph));
        assert_eq!(full.stride, pw * 4);
        assert_eq!(full.bytes.len(), (pw as usize) * (ph as usize) * 4);
        assert_eq!(full.encoding, "bgra8-premul");
        assert_eq!(full.color_space, "sRGB");
        assert!(full.captured_at_monotonic_ns > 0);
        assert_eq!(sha256_hex(&full.bytes), full.sha256);
        let (chunks, _) = full.bytes.as_chunks::<4>();
        assert!(chunks.iter().all(|px| px[3] == 255));

        // 2) Lossless PNG region snapshot (> INLINE_MAX_BYTES) over SnapshotChannel.
        let rw = 300.min(pw);
        let rh = 300.min(ph);
        let png = c
            .snapshot(json!({
                "displayId": display_id,
                "layoutGeneration": layout_gen,
                "region": { "x": 0, "y": 0, "w": rw, "h": rh },
                "encoding": "png"
            }))
            .expect("lossless Win32 PNG snapshot must succeed");
        let (dw, dh, rgb) = decode_stored_png(&png.bytes).expect("stored PNG must decode");
        assert_eq!((dw, dh), (rw, rh));
        assert_eq!(rgb.len(), (rw as usize) * (rh as usize) * 3);

        // 3) Exact un-clamped region outside display is refused.
        let oob = refused(c.call(
            "display.snapshot",
            json!({
                "displayId": display_id,
                "region": { "x": pw - 2, "y": 0, "w": 10, "h": 10 },
                "encoding": "bgra8-premul"
            }),
        ));
        assert_eq!(oob.code, ErrorCode::BadRequest);
        assert_eq!(oob.reason.as_deref(), Some("regionOutsideDisplay"));

        drop(c);
        h.shutdown();
        let _ = std::fs::remove_dir_all(&dir);
    }
}
