//! Real X11 display screenshot & `display.snapshot.v1` binary channel E2E tests on private Xvfb
//! (`scripts/x11-dynamic.sh`). Result class: REAL X11 protocol + XRandR/root enumeration +
//! MIT-SHM/GetImage + real `monio-host --x11` + real `monio-native-client` `SnapshotChannel`.
#![cfg(all(target_os = "linux", feature = "display"))]

mod common;
use common::*;
use monio_native_client::Client;
use monio_native_core::display::{DisplayProvider, Format, Region, SnapshotEncoding};
use monio_native_core::error::ErrorCode;
use monio_native_linux::x11::{Refusal, X11DisplayOptions, X11DisplayProvider};
use serde_json::json;
use std::path::PathBuf;
use std::sync::atomic::Ordering;

fn host_bin() -> String {
    need("MONIO_HOST_BIN")
}

fn runtime_dir(tag: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let d = PathBuf::from(need("XDG_RUNTIME_DIR")).join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    d
}

fn fixture(args: &[&str]) -> Proc {
    let mut p = Proc::spawn(env!("CARGO_BIN_EXE_monio-fixture-x11"), args, &[]);
    p.wait_for("READY ");
    p
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn x11_display_provider_enumerates_captures_and_snapshots_via_shm_and_core() {
    let _env = private_env();
    let _fx = fixture(&[]);

    // Bad display is refused cleanly with ConnectFailed.
    let bad = X11DisplayProvider::connect(X11DisplayOptions {
        display: Some(":599".into()),
        use_shm: true,
    });
    assert!(matches!(bad, Err(Refusal::ConnectFailed(_))));

    // Wayland session hint is explicitly refused with NotPlainX11 even when Xvfb is reachable.
    {
        // SAFETY: x11-dynamic runs with --test-threads=1; restored immediately before continuing.
        unsafe { std::env::set_var("WAYLAND_DISPLAY", "wayland-0") };
        let wayland_err = X11DisplayProvider::connect(X11DisplayOptions::default());
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
        assert!(
            matches!(wayland_err, Err(Refusal::NotPlainX11(_))),
            "expected NotPlainX11 refusal under WAYLAND_DISPLAY"
        );
    }

    // Real Xvfb display provider with MIT-SHM enabled.
    let prov = X11DisplayProvider::connect(X11DisplayOptions {
        display: None,
        use_shm: true,
    })
    .expect("connect X11DisplayProvider on plain Xvfb");
    assert_eq!(prov.name(), "x11");
    assert!(!prov.is_simulated());
    assert_eq!(prov.screen_recording(), Some(true));

    let displays = prov.displays().expect("enumerate Xvfb displays");
    assert!(!displays.is_empty(), "at least one display on Xvfb");
    let primary = displays
        .iter()
        .find(|d| d.primary)
        .expect("a primary display");
    assert_eq!(primary.pixel_size, [1280, 1024]);
    assert_eq!(primary.frame, [0.0, 0.0, 1280.0, 1024.0]);
    assert_eq!(primary.scale, 1.0);

    // Inline PNG capture of a sub-region.
    let reg = Region {
        x: 0,
        y: 0,
        w: 120,
        h: 90,
    };
    let png_shot = prov
        .capture(primary, reg, Format::Png, 180_000)
        .expect("png capture");
    assert_eq!((png_shot.width, png_shot.height), (120, 90));
    let (pw, ph, _) = decode_png(&png_shot.bytes);
    assert_eq!((pw, ph), (120, 90));

    // Inline JPEG capture of a sub-region.
    let jpg_shot = prov
        .capture(primary, reg, Format::Jpeg, 180_000)
        .expect("jpeg capture");
    assert_eq!((jpg_shot.width, jpg_shot.height), (120, 90));
    assert_eq!(&jpg_shot.bytes[..2], &[0xFF, 0xD8]);
    assert_eq!(&jpg_shot.bytes[jpg_shot.bytes.len() - 2..], &[0xFF, 0xD9]);
    assert!(jpg_shot.bytes.len() <= 180_000);

    // Tight max_bytes refuses with ResourceLimit / maxBytesExceeded.
    let err = prov
        .capture(primary, reg, Format::Png, 16)
        .expect_err("16 byte ceiling must refuse");
    assert_eq!(err.code, ErrorCode::ResourceLimit);
    assert_eq!(err.reason.as_deref(), Some("maxBytesExceeded"));

    // Full-resolution BGRA8-premul snapshot over MIT-SHM.
    let full = Region {
        x: 0,
        y: 0,
        w: 1280,
        h: 1024,
    };
    let bgra = prov
        .snapshot(primary, full, SnapshotEncoding::Bgra8Premul)
        .expect("full bgra8 snapshot");
    assert_eq!(
        (bgra.width, bgra.height, bgra.stride),
        (1280, 1024, 1280 * 4)
    );
    assert_eq!(bgra.bytes.len(), 1280 * 1024 * 4);
    assert!(bgra.captured_at_monotonic_ns > 0);
    assert!(
        bgra.bytes.as_chunks::<4>().0.iter().all(|px| px[3] == 0xFF),
        "all bgra8-premul pixels must have opaque alpha 0xFF"
    );
    assert!(
        prov.stats().shm_frames.load(Ordering::Relaxed) >= 1,
        "expected MIT-SHM read path to run on Xvfb"
    );

    // Core GetImage fallback path (use_shm: false) + lossless PNG snapshot.
    let core_prov = X11DisplayProvider::connect(X11DisplayOptions {
        display: None,
        use_shm: false,
    })
    .expect("connect core-GetImage X11DisplayProvider");
    let png_snap = core_prov
        .snapshot(primary, full, SnapshotEncoding::Png)
        .expect("full lossless png snapshot");
    assert_eq!((png_snap.width, png_snap.height), (1280, 1024));
    let (sw, sh, _) = decode_png(&png_snap.bytes);
    assert_eq!((sw, sh), (1280, 1024));
    assert!(
        core_prov.stats().core_frames.load(Ordering::Relaxed) >= 1,
        "expected core GetImage fallback to run when use_shm=false"
    );
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn host_serves_real_x11_display_capture_and_binary_snapshot_v1_e2e() {
    let _env = private_env();
    let _fx = fixture(&[]);
    let rt = runtime_dir("disp-e2e");
    let mut h = Proc::spawn(
        &host_bin(),
        &[
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--x11",
            "--approve",
            "all",
            "--grant",
            "screen.display.read",
        ],
        &[],
    );
    h.wait_for("monio-host ready");

    let mut c = Client::connect(&rt, "disp-e2e-c").unwrap();
    assert!(
        c.hello.features.iter().any(|f| f == "display.snapshot.v2"),
        "hello must advertise display.snapshot.v2: {:?}",
        c.hello.features
    );
    let desc = c.describe().unwrap();
    let disp_group = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "display")
        .expect("display group in describe");
    assert_eq!(disp_group["state"], "available");
    assert_eq!(disp_group["provider"], "x11");
    assert_eq!(disp_group["simulated"], false);

    c.open_session_with(&["metadata.list", "screen.display.read"])
        .unwrap();
    let list = c.call("display.list", json!({})).unwrap();
    assert_eq!(list["provider"], "x11");
    assert_eq!(list["simulated"], false);
    let layout_gen = list["layoutGeneration"].as_u64().unwrap();
    let displays = list["displays"].as_array().unwrap();
    assert!(!displays.is_empty());
    let display_id = displays[0]["displayId"].as_str().unwrap().to_string();

    c.call("display.pick", json!({ "displayId": display_id }))
        .unwrap();

    // Legacy inline capture (PNG and JPEG).
    let cap_png = c
        .call(
            "display.capture",
            json!({
                "displayId": display_id,
                "region": { "x": 0, "y": 0, "w": 80, "h": 60 },
                "format": "png"
            }),
        )
        .unwrap();
    assert_eq!(cap_png["provider"], "x11");
    assert_eq!(cap_png["simulated"], false);
    assert_eq!(cap_png["format"], "png");
    assert!(cap_png["bytes"].as_u64().unwrap() <= 180_000);

    let cap_jpg = c
        .call(
            "display.capture",
            json!({
                "displayId": display_id,
                "region": { "x": 0, "y": 0, "w": 80, "h": 60 },
                "format": "jpeg"
            }),
        )
        .unwrap();
    assert_eq!(cap_jpg["format"], "jpeg");
    assert_eq!(cap_jpg["mime"], "image/jpeg");
    assert!(cap_jpg["bytes"].as_u64().unwrap() <= 180_000);

    // Full-resolution `display.snapshot.v1` BGRA8-premul over binary SnapshotChannel.
    let mut found_red_bgra = false;
    eventually(
        "fixture red pixels appear in full-res BGRA8 display snapshot",
        || {
            let snap = c
                .snapshot(json!({
                    "displayId": display_id,
                    "layoutGeneration": layout_gen,
                    "encoding": "bgra8-premul"
                }))
                .unwrap();
            assert_eq!(snap.width, 1280);
            assert_eq!(snap.height, 1024);
            assert_eq!(snap.stride, 1280 * 4);
            assert_eq!(snap.bytes.len(), 1280 * 1024 * 4);
            let red_count = snap
                .bytes
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| **px == [0, 0, 255, 255])
                .count();
            if red_count >= 10_000 {
                found_red_bgra = true;
                return true;
            }
            false
        },
    );
    assert!(found_red_bgra);

    // Full-resolution lossless PNG over binary SnapshotChannel.
    let png_snap = c
        .snapshot(json!({
            "displayId": display_id,
            "layoutGeneration": layout_gen,
            "encoding": "png"
        }))
        .unwrap();
    assert_eq!((png_snap.width, png_snap.height), (1280, 1024));
    assert_eq!(png_snap.encoding, "png");
    let (pw, ph, rgb) = decode_png(&png_snap.bytes);
    assert_eq!((pw, ph), (1280, 1024));
    let red_rgb = rgb
        .as_chunks::<3>()
        .0
        .iter()
        .filter(|px| **px == [255, 0, 0])
        .count();
    assert!(
        red_rgb >= 10_000,
        "expected fixture red block in lossless PNG snapshot, saw {red_rgb}"
    );
}
