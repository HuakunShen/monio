//! P1 + P2 end to end: the real `monio-host --x11` binary over its unix socket, the real Rust client,
//! one real X window of a separate fixture process, on a private Xvfb (`scripts/x11-dynamic.sh`).
//! `MONIO_HOST_BIN` names the host binary. Result class: REAL (X protocol, host, socket, client);
//! the X server is Xvfb with no window manager, not a real desktop.
#![cfg(target_os = "linux")]

mod common;
use common::*;
use monio_native_client::Client;
use monio_native_linux::fixtures::{LOOK_A, noise_frame};
use std::path::{Path, PathBuf};
use std::time::Duration;

fn host_bin() -> String {
    need("MONIO_HOST_BIN")
}

/// A unique 0700 runtime directory under the private session.
fn runtime_dir(tag: &str) -> PathBuf {
    use std::os::unix::fs::PermissionsExt;
    let d = PathBuf::from(need("XDG_RUNTIME_DIR")).join(format!("{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    std::fs::set_permissions(&d, std::fs::Permissions::from_mode(0o700)).unwrap();
    d
}

fn host(tag: &str, extra: &[&str]) -> (Proc, PathBuf) {
    let rt = runtime_dir(tag);
    let mut args = vec![
        "--runtime-dir",
        rt.to_str().unwrap(),
        "--x11",
        "--approve",
        "all",
        "--grant",
        "screen.read",
    ];
    args.extend_from_slice(extra);
    let mut h = Proc::spawn(&host_bin(), &args, &[]);
    h.wait_for("monio-host ready");
    (h, rt)
}

fn fixture(args: &[&str]) -> Proc {
    let mut p = Proc::spawn(env!("CARGO_BIN_EXE_monio-fixture-x11"), args, &[]);
    p.wait_for("READY ");
    p
}

fn open(rt: &Path, name: &str) -> Client {
    let mut c = Client::connect(rt, name).unwrap();
    c.open_session_with(&["metadata.list", "target.select", "screen.read"])
        .unwrap();
    c
}

/// Pick the window titled "Monio Fixture A". Titles are hidden until a target is approved, so each
/// candidate is picked (the host runs with `--approve all`) and its title read from the answer.
fn pick_a(c: &mut Client) -> monio_native_core::protocol::TargetRef {
    let mut found = None;
    eventually("A is listed", || {
        for cand in c.targets().unwrap() {
            assert!(cand.title.is_none(), "unapproved targets expose no title");
            let info = c.pick(&cand.target).unwrap();
            if info.title.as_deref() == Some("Monio Fixture A") {
                found = Some(info.target);
                return true;
            }
        }
        false
    });
    found.unwrap()
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn host_serves_one_real_x11_window_over_the_protocol() {
    let _fx = fixture(&[]);
    let (_h, rt) = host("e2e1", &[]);
    let mut c = open(&rt, "e2e");
    assert!(
        c.hello.features.iter().any(|f| f == "capture.x11"),
        "real provider, not simulated: {:?}",
        c.hello.features
    );
    let t = pick_a(&mut c);
    let sub = c.subscribe(&t, 30).unwrap();
    let mut got = None;
    eventually("red-centre frame over the control channel", || {
        let (meta, bytes) = c.next_frame(&sub, 2000).unwrap();
        assert_eq!(meta.format, "image/png");
        let (w, h, rgb) = decode_png(&bytes);
        let ok = (w, h) == (320, 240) && rgb_at(&rgb, w, 160, 120) == [255, 0, 0];
        if ok {
            got = Some(meta);
        }
        ok
    });
    assert_eq!(got.unwrap().pixel_size, [320, 240]);
    // a second client subscribes to the same window and also receives frames
    let mut c2 = open(&rt, "e2e-2");
    let t2 = pick_a(&mut c2);
    let sub2 = c2.subscribe(&t2, 30).unwrap();
    let (_, bytes) = c2.next_frame(&sub2, 5000).unwrap();
    assert_eq!(decode_png(&bytes).0, 320);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn full_resolution_frames_of_an_off_screen_window_arrive_intact_on_the_data_channel() {
    let _fx = fixture(&["--big"]);
    let (_h, rt) = host("e2e2", &["--x11-full"]);
    let mut c = open(&rt, "e2e-full");
    let t = pick_a(&mut c);
    let sub = c.subscribe(&t, 30).unwrap();
    let mut dc = c.data_channel(&sub).unwrap();
    let expected = noise_frame(1400, 1056, SEED, LOOK_A);
    let mut size = 0;
    let mut bad = usize::MAX;
    eventually("an intact 1400x1056 frame", || {
        let (meta, bytes) = dc.next(5000, None, false).unwrap();
        size = bytes.len();
        let (w, h, rgb) = decode_png(&bytes);
        assert_eq!(meta.pixel_size, [w, h]);
        if (w, h) != (1400, 1056) {
            return false;
        }
        bad = mismatches(&rgb, w, h, &expected);
        bad == 0
    });
    assert_eq!(bad, 0);
    assert!(
        size > 256 * 1024,
        "this frame cannot travel on the control channel ({size} bytes)"
    );
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn control_channel_frames_of_a_big_window_are_shrunk_to_fit() {
    let _fx = fixture(&["--big"]);
    let (_h, rt) = host("e2e3", &[]);
    let mut c = open(&rt, "e2e-fit");
    let t = pick_a(&mut c);
    let sub = c.subscribe(&t, 30).unwrap();
    let (meta, bytes) = c.next_frame(&sub, 10_000).unwrap();
    assert!(bytes.len() <= 150_000, "{}", bytes.len());
    let (w, h, _) = decode_png(&bytes);
    assert!(w < 1400 && h < 1056);
    assert_eq!(meta.pixel_size, [w, h]);
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn a_closed_window_ends_the_subscription_with_an_error() {
    let mut fx = fixture(&[]);
    let (_h, rt) = host("e2e4", &[]);
    let mut c = open(&rt, "e2e-close");
    let t = pick_a(&mut c);
    let sub = c.subscribe(&t, 30).unwrap();
    c.next_frame(&sub, 5000).unwrap();
    fx.kill();
    let mut err = None;
    eventually("reads fail after the window is gone", || {
        // a frame already queued may still arrive once; then reads must fail
        match c.next_frame(&sub, 500) {
            Ok(_) => false,
            Err(e) => {
                err = Some(e.to_string());
                true
            }
        }
    });
    eprintln!("closed-window read error: {}", err.unwrap());
}

#[test]
#[ignore = "needs the private Xvfb from scripts/x11-dynamic.sh"]
fn the_host_refuses_a_wayland_session_hint_even_with_a_working_x_display() {
    let rt = runtime_dir("e2e5");
    let mut h = Proc::spawn(
        &host_bin(),
        &["--runtime-dir", rt.to_str().unwrap(), "--x11"],
        &[("WAYLAND_DISPLAY", "wayland-0")],
    );
    let st = h
        .wait_exit(Duration::from_secs(20))
        .expect("the host exits");
    assert_eq!(st.code(), Some(3), "{:?}", h.seen);
    assert!(
        h.seen.iter().any(|l| l.contains("NOT_PLAIN_X11")),
        "{:?}",
        h.seen
    );
    assert!(!rt.join("host.sock").exists(), "no listener was published");
}
