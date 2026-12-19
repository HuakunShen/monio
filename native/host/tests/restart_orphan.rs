//! Orphan behaviour (goal item C, re-verified): a host started with `--token-fd` exits when its embedder (parent)
//! is SIGKILLed; a host started WITHOUT `--token-fd` is not watched and keeps running until it is stopped
//! explicitly (documented in EMBEDDING.md, "Restart and versions"). REAL process tree: sh intermediate -> monio-host.
#![cfg(unix)]
#[path = "restart_support/mod.rs"]
mod support;

use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};
use support::*;

/// `sh -c '"$0" "$@" & echo $!; wait' monio-host --runtime-dir <rt> --synthetic [--token-fd 3]`. Returns the
/// intermediate (the "embedder") and the host pid.
fn spawn(rt: &std::path::Path, token: Option<&str>) -> (std::process::Child, i32) {
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg("\"$0\" \"$@\" & echo $!; wait")
        .arg(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    let mut w_end = None;
    if token.is_some() {
        cmd.args(["--token-fd", "3"]);
        let mut fds = [0i32; 2];
        assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
        let (r, w) = (fds[0], fds[1]);
        for fd in [r, w] {
            assert_eq!(
                unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
                0
            );
        }
        unsafe {
            cmd.pre_exec(move || {
                if r == 3 {
                    libc::fcntl(3, libc::F_SETFD, 0);
                } else if libc::dup2(r, 3) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        w_end = Some((r, w));
    }
    let mut child = cmd.spawn().unwrap();
    if let (Some((r, w)), Some(t)) = (w_end, token) {
        unsafe { libc::close(r) };
        let mut wf = unsafe { std::fs::File::from_raw_fd(w) };
        wf.write_all(t.as_bytes()).unwrap();
    }
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    (child, line.trim().parse().expect("host pid"))
}

fn wait_socket(rt: &std::path::Path) {
    let t0 = Instant::now();
    while !rt.join("host.sock").exists() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(rt.join("host.sock").exists(), "host never bound its socket");
}

fn kill_and_reap(pid: i32) {
    unsafe { libc::kill(pid, libc::SIGKILL) };
    let t0 = Instant::now();
    while alive(pid) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(20));
    }
}

#[test]
fn token_fd_host_exits_when_its_embedder_is_sigkilled() {
    let base = scratch("orph-fd");
    let rt = base.join("rt");
    let (mut sh, pid) = spawn(&rt, Some(&"e".repeat(40)));
    wait_socket(&rt);
    unsafe { libc::kill(sh.id() as i32, libc::SIGKILL) };
    let _ = sh.wait();
    let t0 = Instant::now();
    while alive(pid) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gone = !alive(pid);
    if !gone {
        kill_and_reap(pid);
    }
    assert!(
        gone,
        "--token-fd host {pid} survived its SIGKILLed embedder"
    );
    let _ = std::fs::remove_dir_all(base);
}

#[test]
fn host_without_token_fd_keeps_running_after_its_embedder_dies() {
    let base = scratch("orph-plain");
    let rt = base.join("rt");
    let (mut sh, pid) = spawn(&rt, None);
    wait_socket(&rt);
    unsafe { libc::kill(sh.id() as i32, libc::SIGKILL) };
    let _ = sh.wait();
    std::thread::sleep(Duration::from_millis(1500));
    let survived = alive(pid);
    // Still serving: a client can connect (it must be stopped explicitly).
    let served = survived && monio_native_client::Client::connect(&rt, "orphan").is_ok();
    kill_and_reap(pid); // ours, by pid
    assert!(
        survived,
        "documented: a host without --token-fd is not parent-watched"
    );
    assert!(served, "the orphan still serves its runtime dir");
    assert!(!alive(pid), "cleanup: orphan killed");
    let _ = std::fs::remove_dir_all(base);
}
