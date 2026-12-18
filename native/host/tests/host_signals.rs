//! SIGTERM / SIGINT run the host's graceful shutdown (recordings finalized, recordings lock released, socket and
//! token files removed, exit 0 within 3 s), and `--exit-when-parent-dies` ends a host whose parent is gone (no
//! token fd needed). Real `monio-host` child, SIMULATED providers.
#![cfg(unix)]
#[path = "hostguard/mod.rs"]
mod hostguard;
use hostguard::*;
use std::io::{BufRead, BufReader};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Stdio};
use std::time::{Duration, Instant};

fn scratch(tag: &str) -> PathBuf {
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()));
    let d = base.join(format!("sig-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Spawns a host and waits for its ready line. Returns (child, stderr reader).
fn spawn(rt: &Path, extra: &[&str]) -> (HostChild, BufReader<std::process::ChildStderr>) {
    let mut h = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", "all", "--grant", "screen.read,screen.record"])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(h.stderr.take().unwrap());
    wait_line(&mut r, "ready");
    (h, r)
}

fn wait_line(r: &mut BufReader<std::process::ChildStderr>, want: &str) {
    let mut line = String::new();
    while !line.contains(want) {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before `{want}`"
        );
    }
}

fn sig(h: &HostChild, s: i32) {
    assert_eq!(unsafe { libc::kill(h.id() as i32, s) }, 0);
}

fn exit_within(h: &mut HostChild, d: Duration) -> Option<ExitStatus> {
    let end = Instant::now() + d;
    while Instant::now() < end {
        if let Some(s) = h.try_wait().unwrap() {
            return Some(s);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    None
}

fn sockets(rt: &Path) -> Vec<String> {
    std::fs::read_dir(rt)
        .map(|d| {
            d.map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
                .filter(|n| n.ends_with(".sock") || n.contains("token"))
                .collect()
        })
        .unwrap_or_default()
}

fn idle_stop(tag: &str, signal: i32) {
    let base = scratch(tag);
    let rt = base.join("rt");
    let (mut h, _e) = spawn(&rt, &[]);
    assert!(!sockets(&rt).is_empty(), "socket exists while running");
    let t = Instant::now();
    sig(&h, signal);
    let st = exit_within(&mut h, Duration::from_secs(3))
        .unwrap_or_else(|| panic!("host still alive 3 s after signal {signal}"));
    assert_eq!(st.code(), Some(0), "{st:?}");
    assert!(t.elapsed() < Duration::from_secs(3));
    assert!(
        sockets(&rt).is_empty(),
        "socket and token removed: {:?}",
        sockets(&rt)
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn sigterm_while_idle_exits_zero_and_removes_the_socket() {
    idle_stop("term", libc::SIGTERM);
}

#[test]
fn sigint_while_idle_exits_zero_and_removes_the_socket() {
    idle_stop("int", libc::SIGINT);
}

#[test]
fn a_second_sigterm_during_shutdown_does_not_hang() {
    let base = scratch("twice");
    let (mut h, _e) = spawn(&base.join("rt"), &[]);
    sig(&h, libc::SIGTERM);
    sig(&h, libc::SIGTERM);
    sig(&h, libc::SIGINT);
    let st =
        exit_within(&mut h, Duration::from_secs(3)).expect("host exits after repeated signals");
    assert_eq!(st.code(), Some(0), "{st:?}");
    let _ = std::fs::remove_dir_all(base);
}

#[cfg(feature = "record")]
#[path = "record_support/mod.rs"]
mod support;

#[cfg(feature = "record")]
mod recording {
    use super::support;
    use super::*;
    use monio_native_client::Client;

    fn rec_run(signal: i32, tag: &str) {
        let base = scratch(tag);
        let (rt, rec) = (base.join("rt"), base.join("recs"));
        std::fs::create_dir_all(&rec).unwrap();
        std::fs::set_permissions(&rec, std::os::unix::fs::PermissionsExt::from_mode(0o700))
            .unwrap();
        let (mut h, mut err) = spawn(
            &rt,
            &[
                "--record-provider",
                "synthetic",
                "--recordings-dir",
                rec.to_str().unwrap(),
                "--record-indicator",
                "stderr",
                "--record-min-free-bytes",
                "1",
            ],
        );
        let mut c = Client::connect(&rt, "sig").unwrap();
        let t = support::ready(&mut c);
        let id = support::start_rec(&mut c, &t);
        wait_line(&mut err, "record-indicator Start");
        std::thread::sleep(Duration::from_millis(300));
        sig(&h, signal);
        let st = exit_within(&mut h, Duration::from_secs(3)).expect("host exits within 3 s");
        assert_eq!(st.code(), Some(0), "{st:?}");
        drop(c);
        let fin = rec.join(format!("{id}.rec"));
        assert!(
            fin.is_dir(),
            "a finalized .rec exists: {:?}",
            std::fs::read_dir(&rec)
                .unwrap()
                .map(|e| e.unwrap().file_name())
                .collect::<Vec<_>>()
        );
        assert!(
            !rec.join(format!("{id}.partial")).exists(),
            "no .partial left"
        );
        let m: serde_json::Value =
            serde_json::from_slice(&std::fs::read(fin.join("manifest.json")).unwrap()).unwrap();
        assert_eq!(m["complete"], true, "{m}");
        // The lock file stays; the flock must be free (the host exited and released it).
        {
            use std::os::fd::AsRawFd;
            let f = std::fs::File::open(rec.join("owner.lock")).unwrap();
            assert_eq!(
                unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) },
                0,
                "recordings lock released"
            );
        }
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn sigterm_during_a_simulated_recording_finalizes_a_valid_rec() {
        rec_run(libc::SIGTERM, "rterm");
    }

    #[test]
    fn sigint_during_a_simulated_recording_finalizes_a_valid_rec() {
        rec_run(libc::SIGINT, "rint");
    }
}

#[test]
fn exit_when_parent_dies_works_without_a_token_fd() {
    let base = scratch("ppid");
    let rt = base.join("rt");
    // sh starts the host in the background, prints its pid, lingers so the host records its parent, then exits.
    let out = Command::new("/bin/sh")
        .arg("-c")
        .arg("\"$0\" \"$@\" >/dev/null 2>&1 & echo $!; sleep 2")
        .arg(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--exit-when-parent-dies",
        ])
        .output()
        .unwrap();
    let pid: i32 = String::from_utf8_lossy(&out.stdout).trim().parse().unwrap();
    let alive = |pid: i32| {
        let o = Command::new("ps")
            .args(["-o", "stat=", "-p", &pid.to_string()])
            .output()
            .unwrap();
        let s = String::from_utf8_lossy(&o.stdout).trim().to_string();
        !s.is_empty() && !s.starts_with('Z')
    };
    let end = Instant::now() + Duration::from_secs(3);
    while alive(pid) && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(50));
    }
    let still = alive(pid);
    if still {
        unsafe { libc::kill(pid, libc::SIGKILL) }; // our own process, started above
    }
    assert!(!still, "orphaned host must exit within 3 s");
    let _ = std::fs::remove_dir_all(base);
}
