//! P2 provider tests against a real X server: `X11Provider` captures real windows through
//! XComposite/XDamage/MIT-SHM. They need the private Xvfb from `scripts/x11-dynamic.sh` and are
//! `#[ignore]`d, so a plain `cargo test` never opens a display.
//!
//! Result class: REAL (real X protocol, real windows of separate processes) on an Xvfb. This is not
//! a real desktop, a real window manager, XWayland or Wayland.
#![cfg(target_os = "linux")]

mod common;
use common::*;
use monio_native_core::capture::{Provider, RawFrame, Sink, SourceDesc};
use monio_native_core::error::ErrorCode;
use monio_native_core::permissions::{Evidence, State};
use monio_native_linux::fixtures::{LOOK_A, noise_frame};
use monio_native_linux::x11::{Refusal, X11Options, X11Provider};
use std::any::Any;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use x11rb::connection::Connection;
use x11rb::protocol::xproto::{ConfigureWindowAux, ConnectionExt};

type Frames = Arc<Mutex<Vec<RawFrame>>>;

fn provider(full: bool, use_shm: bool) -> X11Provider {
    X11Provider::connect(X11Options {
        display: Some(":600".into()),
        full,
        use_shm,
        max_fps: 30,
    })
    .expect("plain X11 on the private Xvfb is admitted")
}

fn find(p: &X11Provider, title: &str) -> SourceDesc {
    let mut found = None;
    eventually(&format!("window {title:?} listed"), || {
        found = p.list().into_iter().find(|d| d.title == title);
        found.is_some()
    });
    found.unwrap()
}

fn start(p: &X11Provider, d: &SourceDesc) -> (Box<dyn Any + Send>, Frames) {
    let frames: Frames = Arc::default();
    let f2 = frames.clone();
    let sink: Sink = Arc::new(move |f| f2.lock().unwrap().push(f));
    let guard = p.start(&d.id, d.incarnation, sink).expect("capture starts");
    (guard, frames)
}

/// Wait until the newest frame decodes to a picture for which `ok` is true; return it.
fn wait_picture(
    frames: &Frames,
    what: &str,
    ok: impl Fn(&RawFrame, u32, u32, &[u8]) -> bool,
) -> (RawFrame, u32, u32, Vec<u8>) {
    let mut hit = None;
    eventually(what, || {
        let Some(f) = frames.lock().unwrap().last().map(|f| RawFrame {
            seq: f.seq,
            captured_at: f.captured_at,
            pixel_size: f.pixel_size,
            geometry_revision: f.geometry_revision,
            payload: f.payload.clone(),
        }) else {
            return false;
        };
        let (w, h, rgb) = decode_png(&f.payload);
        if ok(&f, w, h, &rgb) {
            hit = Some((f, w, h, rgb));
            true
        } else {
            false
        }
    });
    hit.unwrap()
}

fn fixture(args: &[&str]) -> Proc {
    let mut p = Proc::spawn(env!("CARGO_BIN_EXE_monio-fixture-x11"), args, &[]);
    p.wait_for("READY ");
    p
}

fn red_centre_grey_rim(_: &RawFrame, w: u32, h: u32, rgb: &[u8]) -> bool {
    w == 320
        && h == 240
        && rgb_at(rgb, w, 160, 120) == [255, 0, 0]
        && rgb_at(rgb, w, 0, 0) == [128, 128, 128]
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn captures_a_real_window_through_shm() {
    let _fx = fixture(&[]);
    let p = provider(false, true);
    let a = find(&p, "Monio Fixture A");
    assert_eq!(a.size, [320, 240]);
    let (_g, frames) = start(&p, &a);
    wait_picture(&frames, "red centre, grey rim", red_centre_grey_rim);
    let s = p.stats();
    assert!(
        s.shm_frames.load(std::sync::atomic::Ordering::Relaxed) > 0,
        "SHM path ran"
    );
    assert_eq!(
        s.core_frames.load(std::sync::atomic::Ordering::Relaxed),
        0,
        "no core GetImage"
    );
    // seq is strictly increasing and a static window keeps re-sending its picture
    let n = frames.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1300));
    let all = frames.lock().unwrap();
    assert!(all.len() > n, "idle re-send of a static window");
    assert!(all.windows(2).all(|w| w[0].seq < w[1].seq));
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn falls_back_to_core_getimage_when_shm_is_off() {
    let _fx = fixture(&[]);
    let p = provider(false, false);
    let a = find(&p, "Monio Fixture A");
    let (_g, frames) = start(&p, &a);
    wait_picture(&frames, "red centre, grey rim", red_centre_grey_rim);
    let s = p.stats();
    assert_eq!(s.shm_frames.load(std::sync::atomic::Ordering::Relaxed), 0);
    assert!(s.core_frames.load(std::sync::atomic::Ordering::Relaxed) > 0);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn captures_the_whole_window_even_off_screen_and_covered() {
    // A is 1400x1056 on a 1280x1024 screen, and B (at x=900) sits on top of part of it.
    let _fx = fixture(&["--big"]);
    let p = provider(true, true);
    let a = find(&p, "Monio Fixture A");
    assert_eq!(a.size, [1400, 1056]);
    let (_g, frames) = start(&p, &a);
    let expected = noise_frame(1400, 1056, SEED, LOOK_A);
    let mut last_bad = usize::MAX;
    eventually("every pixel of A equals the fixture's own buffer", || {
        let Some(f) = frames.lock().unwrap().last().map(|f| f.payload.clone()) else {
            return false;
        };
        let (w, h, rgb) = decode_png(&f);
        if (w, h) != (1400, 1056) {
            return false;
        }
        last_bad = mismatches(&rgb, w, h, &expected);
        last_bad == 0
    });
    assert_eq!(last_bad, 0);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn default_frames_are_shrunk_to_fit_one_control_frame() {
    let _fx = fixture(&["--big"]);
    let p = provider(false, true);
    let a = find(&p, "Monio Fixture A");
    let (_g, frames) = start(&p, &a);
    let (f, w, h, _) = wait_picture(&frames, "a picture", |_, _, _, _| true);
    assert!(
        f.payload.len() <= monio_native_linux::x11::encode::CONTROL_FIT_BYTES,
        "{}",
        f.payload.len()
    );
    assert!(
        w < 1400 && h < 1056,
        "{w}x{h} must be smaller than the window"
    );
    assert_eq!(f.pixel_size, [w, h]);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn follows_resize_and_pauses_while_unmapped() {
    let mut c = Proc::spawn(env!("CARGO_BIN_EXE_monio-fixture-x11-other"), &[], &[]);
    let id = hex(c.wait_for("READY ").split_whitespace().nth(1).unwrap());
    let p = provider(false, true);
    let d = find(&p, "Monio Fixture C");
    let (_g, frames) = start(&p, &d);
    let (first, ..) = wait_picture(&frames, "green window", |_, w, h, rgb| {
        (w, h) == (320, 240) && rgb_at(rgb, w, 5, 5) == [0, 255, 0]
    });
    // resize: the picture size and the geometry revision change
    let (conn, _) = x11rb::connect(Some(":600")).unwrap();
    conn.configure_window(id, &ConfigureWindowAux::new().width(400).height(300))
        .unwrap();
    conn.flush().unwrap();
    let (resized, ..) = wait_picture(&frames, "400x300 picture", |_, w, h, _| {
        (w, h) == (400, 300)
    });
    assert!(resized.geometry_revision > first.geometry_revision);
    assert!(
        p.list()
            .iter()
            .any(|x| x.id == d.id && x.size == [400, 300] && x.incarnation == d.incarnation)
    );
    // unmap: no new frames, not even the idle re-send; and the window leaves the list
    conn.unmap_window(id).unwrap();
    conn.flush().unwrap();
    eventually("window leaves the list while unmapped", || {
        p.list().iter().all(|x| x.id != d.id)
    });
    std::thread::sleep(Duration::from_millis(300));
    let n = frames.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(frames.lock().unwrap().len(), n, "no frames while unmapped");
    // map again: frames resume on the same capture
    conn.map_window(id).unwrap();
    conn.flush().unwrap();
    eventually("frames resume after map", || {
        frames.lock().unwrap().len() > n
    });
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn a_destroyed_window_ends_its_capture_and_a_stale_start_is_refused() {
    let mut fx = fixture(&[]);
    let p = provider(false, true);
    let a = find(&p, "Monio Fixture A");
    let (g, frames) = start(&p, &a);
    wait_picture(&frames, "a picture", |_, _, _, _| true);
    fx.kill();
    eventually("window leaves the list", || {
        p.list().iter().all(|d| d.id != a.id)
    });
    let n = frames.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1300));
    assert_eq!(
        frames.lock().unwrap().len(),
        n,
        "no frames from a destroyed window"
    );
    let t0 = std::time::Instant::now();
    drop(g); // joins the thread
    assert!(
        t0.elapsed() < Duration::from_secs(2),
        "guard drop must not hang"
    );
    let sink: Sink = Arc::new(|_| {});
    let err = p
        .start(&a.id, a.incarnation, sink)
        .expect_err("stale target refused");
    assert_eq!(err.code, ErrorCode::StaleTarget);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn a_restarted_fixture_is_a_new_incarnation_and_dropping_the_guard_stops_frames() {
    let mut fx = fixture(&[]);
    let p = provider(false, true);
    let a1 = find(&p, "Monio Fixture A");
    assert_eq!(
        p.list().iter().find(|d| d.id == a1.id).unwrap().incarnation,
        a1.incarnation,
        "stable across lists"
    );
    let (g, frames) = start(&p, &a1);
    wait_picture(&frames, "a picture", |_, _, _, _| true);
    drop(g);
    let n = frames.lock().unwrap().len();
    std::thread::sleep(Duration::from_millis(1200));
    assert_eq!(
        frames.lock().unwrap().len(),
        n,
        "no frames after the guard is dropped"
    );
    fx.kill();
    eventually("A gone", || {
        p.list().iter().all(|d| d.title != "Monio Fixture A")
    });
    let _fx2 = fixture(&[]);
    let a2 = find(&p, "Monio Fixture A");
    assert_ne!(a2.incarnation, a1.incarnation);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn permissions_are_measured_and_unimplemented_capabilities_are_unsupported() {
    let p = provider(false, true);
    let s = p.check_permission("screen.read").unwrap();
    assert!(s.supported && s.state == State::Granted && s.evidence == Evidence::OsQuery);
    assert_eq!(s.owner, None);
    for cap in [
        "input.control",
        "audio.system",
        "camera.read",
        "screen.record",
    ] {
        let s = p.check_permission(cap).unwrap();
        assert!(!s.supported && s.state == State::Unsupported, "{cap}");
    }
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn an_unreachable_display_is_a_typed_refusal() {
    let r = X11Provider::connect(X11Options {
        display: Some(":601".into()),
        ..Default::default()
    });
    match r {
        Err(Refusal::ConnectFailed(_)) => {}
        other => panic!("expected ConnectFailed, got {:?}", other.err()),
    }
}
