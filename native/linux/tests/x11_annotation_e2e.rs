//! Real X11 click-through annotation overlay E2E tests on private Xvfb (`scripts/x11-dynamic.sh`).
//! Verifies override_redirect, empty XFixes ShapeInput click-through, focus non-interference,
//! ShapeBounding rendering on Xvfb, TTL expiration auto-unmap, session isolation, and disconnect
//! cleanup via both `X11AnnotationProvider` directly and `monio-host --x11`.
#![cfg(all(target_os = "linux", feature = "annotation", feature = "display"))]

mod common;
use common::*;
use monio_native_client::Client;
use monio_native_core::annotation::{
    AnnotationDrawCommand, AnnotationGeometry, AnnotationProvider, AnnotationShapeKind,
    AnnotationStyle,
};
use monio_native_core::display::{DisplayProvider, Region, SnapshotEncoding};
use monio_native_core::error::ErrorCode;
use monio_native_linux::x11::{X11AnnotationProvider, X11DisplayOptions, X11DisplayProvider};
use serde_json::json;
use std::path::PathBuf;
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::shape::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{
    ConnectionExt as _, CreateWindowAux, EventMask, InputFocus, MapState, WindowClass,
};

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

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn x11_annotation_overlay_is_click_through_and_does_not_steal_focus() {
    let _env = private_env();

    // Create a real underlying blue window at (100, 100) 400x300 and focus it.
    let (conn, screen_num) = x11rb::connect(None).expect("connect X11");
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;
    let target_win = conn.generate_id().unwrap();
    conn.create_window(
        screen.root_depth,
        target_win,
        root,
        100,
        100,
        400,
        300,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &CreateWindowAux::new()
            .background_pixel(0x0000FF) // pure blue
            .event_mask(EventMask::EXPOSURE | EventMask::BUTTON_PRESS | EventMask::FOCUS_CHANGE),
    )
    .unwrap()
    .check()
    .unwrap();
    conn.map_window(target_win).unwrap().check().unwrap();
    conn.set_input_focus(InputFocus::PARENT, target_win, x11rb::CURRENT_TIME)
        .unwrap()
        .check()
        .unwrap();
    conn.flush().unwrap();
    let initial_focus = conn.get_input_focus().unwrap().reply().unwrap().focus;
    assert_eq!(initial_focus, target_win, "target_win must start focused");

    // Start real X11AnnotationProvider on Xvfb (after proving Wayland hints are explicitly refused).
    {
        // SAFETY: x11-dynamic runs with --test-threads=1; restored immediately before continuing.
        unsafe { std::env::set_var("WAYLAND_DISPLAY", "wayland-0") };
        let wayland_err = X11AnnotationProvider::connect(None);
        unsafe { std::env::remove_var("WAYLAND_DISPLAY") };
        assert!(
            matches!(
                wayland_err,
                Err(monio_native_linux::x11::Refusal::NotPlainX11(_))
            ),
            "expected NotPlainX11 refusal under WAYLAND_DISPLAY"
        );
    }
    let ann = X11AnnotationProvider::connect(None).expect("connect X11AnnotationProvider");
    assert_eq!(ann.name(), "x11-overlay");
    assert!(!ann.is_simulated());
    ann.check_ready().expect("overlay ready");
    // Overlay window is created lazily on the first draw so an idle host holds no extra X11 window.
    assert!(ann.overlay_window_id().is_none());

    // Draw a bright red laser dot at (300, 250) (right in the middle of target_win on 1280x1024).
    let laser_cmd = AnnotationDrawCommand {
        annotation_id: "ann_laser".into(),
        session_id: "s1".into(),
        layer_id: "default".into(),
        revision: 1,
        shape: AnnotationShapeKind::Laser,
        geometry: AnnotationGeometry::Point {
            x: 300.0 / 1280.0,
            y: 250.0 / 1024.0,
        },
        style: AnnotationStyle {
            color: "#FF0000".into(),
            stroke_pt: 8.0,
            opacity: 1.0,
        },
        ttl_ms: Some(10_000),
        anchor: None,
    };
    let receipt = ann.draw(&laser_cmd).expect("draw laser");
    assert_eq!(receipt.provider, "x11-overlay");
    assert!(!receipt.simulated);

    let overlay_win = ann.overlay_window_id().expect("overlay X11 window created");
    assert_ne!(overlay_win, target_win);

    // Overlay is override_redirect, mapped, focus is UNCHANGED, and ShapeInput is empty.
    let attrs_mapped = conn
        .get_window_attributes(overlay_win)
        .unwrap()
        .reply()
        .unwrap();
    assert!(
        attrs_mapped.override_redirect,
        "overlay must be override_redirect"
    );
    assert_eq!(attrs_mapped.map_state, MapState::VIEWABLE);
    let focus_after_draw = conn.get_input_focus().unwrap().reply().unwrap().focus;
    assert_eq!(
        focus_after_draw, target_win,
        "mapping and drawing annotation overlay must never steal input focus"
    );
    let input_rects_after = conn
        .shape_get_rectangles(overlay_win, shape::SK::INPUT)
        .unwrap()
        .reply()
        .unwrap();
    assert!(
        input_rects_after.rectangles.is_empty(),
        "ShapeInput must be empty for click-through, got {:?}",
        input_rects_after.rectangles
    );

    // Prove X-server pointer hit-testing passes straight through the painted annotation pixels:
    // warp pointer onto (300, 250) where the red laser is drawn and query which child window owns it.
    conn.warp_pointer(x11rb::NONE, root, 0, 0, 0, 0, 300, 250)
        .unwrap()
        .check()
        .unwrap();
    let qp = conn.query_pointer(root).unwrap().reply().unwrap();
    assert_eq!(
        qp.child, target_win,
        "pointer over painted overlay pixel must pass through to underlying target_win ({target_win:#x}), not overlay ({overlay_win:#x}); got {:#x}",
        qp.child
    );

    // Verify visually via X11DisplayProvider that the red laser pixel is rendered at (300, 250)
    // while an untouched corner of target_win at (120, 120) remains pure blue.
    let disp = X11DisplayProvider::connect(X11DisplayOptions::default()).unwrap();
    let d0 = disp.displays().unwrap().remove(0);
    let snap = disp
        .snapshot(
            &d0,
            Region {
                x: 100,
                y: 100,
                w: 400,
                h: 300,
            },
            SnapshotEncoding::Bgra8Premul,
        )
        .unwrap();
    let px_at = |lx: usize, ly: usize| -> [u8; 4] {
        let off = (ly * 400 + lx) * 4;
        [
            snap.bytes[off],
            snap.bytes[off + 1],
            snap.bytes[off + 2],
            snap.bytes[off + 3],
        ]
    };
    let laser_px = px_at(200, 150); // (300, 250) in root coords
    assert!(
        laser_px[2] > 200 && laser_px[0] < 30,
        "expected red laser pixel at (300,250), got BGRA {laser_px:?}"
    );
    let untouched_px = px_at(20, 20); // (120, 120) in root coords
    assert_eq!(
        untouched_px,
        [255, 0, 0, 255],
        "untouched interior of target_win must remain pure blue BGRA"
    );

    // Clear removes marks and unmaps overlay; focus stays on target_win.
    assert_eq!(ann.clear("s1", None).unwrap(), 1);
    let attrs_unmapped = conn
        .get_window_attributes(overlay_win)
        .unwrap()
        .reply()
        .unwrap();
    assert_eq!(attrs_unmapped.map_state, MapState::UNMAPPED);
    assert_eq!(
        conn.get_input_focus().unwrap().reply().unwrap().focus,
        target_win
    );

    // Shutdown destroys the overlay window cleanly.
    ann.shutdown();
    assert!(ann.overlay_window_id().is_none());
    let destroyed = conn
        .get_window_attributes(overlay_win)
        .ok()
        .and_then(|c| c.reply().ok());
    assert!(
        destroyed.is_none(),
        "overlay window must be destroyed on shutdown"
    );

    let _ = conn.destroy_window(target_win);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn x11_annotation_ttl_expiration_auto_clears_and_unmaps_overlay() {
    let _env = private_env();
    let (conn, _) = x11rb::connect(None).unwrap();
    let ann = X11AnnotationProvider::connect(None).unwrap();

    ann.draw(&AnnotationDrawCommand {
        annotation_id: "ann_ttl".into(),
        session_id: "s1".into(),
        layer_id: "ttl".into(),
        revision: 1,
        shape: AnnotationShapeKind::Rectangle,
        geometry: AnnotationGeometry::Rect {
            x: 0.2,
            y: 0.2,
            w: 0.3,
            h: 0.3,
        },
        style: AnnotationStyle::default(),
        ttl_ms: Some(150),
        anchor: None,
    })
    .unwrap();
    let overlay_win = ann.overlay_window_id().unwrap();
    assert_eq!(ann.active_count(), 1);
    assert_eq!(
        conn.get_window_attributes(overlay_win)
            .unwrap()
            .reply()
            .unwrap()
            .map_state,
        MapState::VIEWABLE
    );

    // Wait for automatic TTL expiration on the overlay thread without calling any clear/remove.
    eventually("TTL mark expires and unmaps overlay", || {
        let map_state = conn
            .get_window_attributes(overlay_win)
            .unwrap()
            .reply()
            .unwrap()
            .map_state;
        map_state == MapState::UNMAPPED && ann.active_count() == 0
    });
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn host_serves_real_x11_annotation_isolation_ttl_and_disconnect_cleanup_e2e() {
    let _env = private_env();
    let rt = runtime_dir("ann-e2e");
    let mut h = Proc::spawn(
        &host_bin(),
        &[
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--x11",
            "--approve",
            "all",
            "--grant",
            "screen.annotate",
        ],
        &[],
    );
    h.wait_for("monio-host ready");

    let mut s1 = Client::connect(&rt, "ann-s1").unwrap();
    let desc = s1.describe().unwrap();
    let group = desc["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == "annotation")
        .expect("annotation group in describe");
    assert_eq!(group["state"], "available");
    assert_eq!(group["provider"], "x11-overlay");
    assert_eq!(group["simulated"], false);

    s1.open_session_with(&["metadata.list", "screen.annotate"])
        .unwrap();
    let mut s2 = Client::connect(&rt, "ann-s2").unwrap();
    s2.open_session_with(&["metadata.list", "screen.annotate"])
        .unwrap();

    // Draw every shape kind through the real host RPCs.
    let rect = s1
        .call(
            "annotation.draw",
            json!({
                "layerId": "plan",
                "shape": "rectangle",
                "geometry": { "x": 0.1, "y": 0.1, "w": 0.25, "h": 0.2 },
                "style": { "color": "#00FF88", "strokePt": 4.0, "opacity": 0.9 },
                "ttlMs": 10_000
            }),
        )
        .unwrap();
    let ann1 = rect["annotationId"].as_str().unwrap().to_string();
    assert_eq!(rect["provider"], "x11-overlay");
    assert_eq!(rect["simulated"], false);

    s1.call(
        "annotation.draw",
        json!({
            "layerId": "plan",
            "shape": "ellipse",
            "geometry": { "x": 0.4, "y": 0.2, "w": 0.2, "h": 0.2 },
            "ttlMs": 10_000
        }),
    )
    .unwrap();
    s1.call(
        "annotation.draw",
        json!({
            "layerId": "plan",
            "shape": "line",
            "geometry": { "x1": 0.1, "y1": 0.5, "x2": 0.4, "y2": 0.5 },
            "ttlMs": 10_000
        }),
    )
    .unwrap();
    s1.call(
        "annotation.draw",
        json!({
            "layerId": "plan",
            "shape": "arrow",
            "geometry": { "x1": 0.2, "y1": 0.6, "x2": 0.5, "y2": 0.7 },
            "ttlMs": 10_000
        }),
    )
    .unwrap();
    s1.call(
        "annotation.draw",
        json!({
            "layerId": "plan",
            "shape": "freehand",
            "geometry": { "points": [[0.6, 0.1], [0.7, 0.2], [0.8, 0.15]] },
            "ttlMs": 10_000
        }),
    )
    .unwrap();
    s1.call(
        "annotation.pointer",
        json!({ "layerId": "laser", "x": 0.5, "y": 0.5, "ttlMs": 10_000 }),
    )
    .unwrap();

    // Update revision 2 succeeds; stale revision 1 fails with Conflict.
    let upd = s1
        .call(
            "annotation.update",
            json!({
                "annotationId": ann1,
                "revision": 2,
                "geometry": { "x": 0.12, "y": 0.12, "w": 0.25, "h": 0.2 }
            }),
        )
        .unwrap();
    assert_eq!(upd["revision"], 2);
    let stale = s1
        .call(
            "annotation.update",
            json!({
                "annotationId": ann1,
                "revision": 1,
                "geometry": { "x": 0.15, "y": 0.15, "w": 0.2, "h": 0.2 }
            }),
        )
        .unwrap_err();
    assert!(
        matches!(stale, monio_native_client::ClientError::Rpc(ref e) if e.code == ErrorCode::Conflict)
    );

    // Draw on s2 and verify cross-session isolation.
    let r2 = s2
        .call(
            "annotation.draw",
            json!({
                "layerId": "plan",
                "shape": "arrow",
                "geometry": { "x1": 0.7, "y1": 0.7, "x2": 0.9, "y2": 0.9 },
                "ttlMs": 10_000
            }),
        )
        .unwrap();
    let ann2 = r2["annotationId"].as_str().unwrap().to_string();
    let steal = s2
        .call("annotation.remove", json!({ "annotationId": ann1 }))
        .unwrap();
    assert_eq!(steal["removed"], false);

    // Short TTL expires cleanly.
    let short = s1
        .call(
            "annotation.draw",
            json!({
                "layerId": "ttl",
                "shape": "rectangle",
                "geometry": { "x": 0.05, "y": 0.05, "w": 0.1, "h": 0.1 },
                "ttlMs": 120
            }),
        )
        .unwrap();
    let short_id = short["annotationId"].as_str().unwrap().to_string();
    std::thread::sleep(Duration::from_millis(250));
    let rm_expired = s1
        .call("annotation.remove", json!({ "annotationId": short_id }))
        .unwrap();
    assert_eq!(rm_expired["removed"], false);

    // Abrupt disconnect of s1 (dropping socket without annotation.clear) cleans up s1's marks
    // without touching s2's mark.
    drop(s1);
    std::thread::sleep(Duration::from_millis(150));
    let s2_cleared = s2.call("annotation.clear", json!({})).unwrap();
    assert_eq!(
        s2_cleared["cleared"], 1,
        "s2 must still own exactly its 1 mark ({ann2}) after s1 disconnected"
    );
}
