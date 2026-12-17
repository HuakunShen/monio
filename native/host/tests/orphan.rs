//! Parent-death exit (S03b, unix): a `monio-host` started with `--token-fd` exits when the embedder that
//! spawned it is SIGKILLed, removing its socket. `--no-parent-watch` is the debugging control: the host survives.
//! Results: SIMULATED provider, real binary, real process tree (sh intermediate -> monio-host child).
#![cfg(unix)]
use std::io::{BufRead, BufReader, Write};
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()));
    let d = base.join(format!("orph-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Pid state from `ps`; `None` when the process is gone or a zombie (already dead for our purposes).
fn alive(pid: i32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !s.is_empty() && !s.starts_with('Z')
}

fn kill9(pid: i32) {
    unsafe { libc::kill(pid, libc::SIGKILL) };
}

/// Starts `sh -c '"$0" "$@" & echo $!; wait' <host> <args...>` with the token pipe as fd 3.
/// The intermediate prints the host pid on its stdout. Returns (intermediate, host pid).
fn spawn_under_intermediate(
    dir: &std::path::Path,
    extra: &[&str],
    token: &str,
) -> (std::process::Child, i32) {
    let mut fds = [0i32; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let (r, w) = (fds[0], fds[1]);
    for fd in [r, w] {
        // Only the dup2 to fd 3 may reach the children; a leaked write end would block the host's EOF read.
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    let host = env!("CARGO_BIN_EXE_monio-host");
    let mut cmd = Command::new("/bin/sh");
    cmd.arg("-c")
        .arg("\"$0\" \"$@\" & echo $!; wait")
        .arg(host)
        .args([
            "--runtime-dir",
            dir.join("rt").to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "screen.read",
            "--token-fd",
            "3",
        ])
        .args(extra)
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            if r == 3 {
                // dup2(3, 3) is a no-op and would leave close-on-exec set (the pipe may land on fd 3).
                libc::fcntl(3, libc::F_SETFD, 0);
            } else if libc::dup2(r, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    let mut child = cmd.spawn().unwrap();
    unsafe { libc::close(r) };
    let mut wf = unsafe { std::fs::File::from_raw_fd(w) };
    wf.write_all(token.as_bytes()).unwrap();
    drop(wf); // EOF: the host reads the token
    let mut line = String::new();
    BufReader::new(child.stdout.take().unwrap())
        .read_line(&mut line)
        .unwrap();
    let pid: i32 = line
        .trim()
        .parse()
        .expect("intermediate prints the host pid");
    (child, pid)
}

fn wait_for_socket(dir: &std::path::Path) {
    let t0 = Instant::now();
    while !dir.join("rt/host.sock").exists() && t0.elapsed() < Duration::from_secs(10) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        dir.join("rt/host.sock").exists(),
        "host never bound its socket"
    );
}

#[test]
fn host_exits_when_its_embedder_is_sigkilled() {
    let dir = tmpdir("kill");
    let token = "c".repeat(40);
    let (mut sh, host_pid) = spawn_under_intermediate(&dir, &[], &token);
    wait_for_socket(&dir);
    assert!(alive(host_pid), "host is running before the embedder dies");
    kill9(sh.id() as i32);
    let _ = sh.wait();
    let t0 = Instant::now();
    while alive(host_pid) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
    }
    let gone = !alive(host_pid);
    if !gone {
        kill9(host_pid); // never leave a host behind
    }
    assert!(gone, "host {host_pid} survived its SIGKILLed embedder");
    assert!(
        !dir.join("rt/host.sock").exists(),
        "host removed its socket on parent-death exit"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn no_parent_watch_keeps_the_host_alive_after_its_embedder_dies() {
    let dir = tmpdir("ctrl");
    let token = "d".repeat(40);
    let (mut sh, host_pid) = spawn_under_intermediate(&dir, &["--no-parent-watch"], &token);
    wait_for_socket(&dir);
    kill9(sh.id() as i32);
    let _ = sh.wait();
    std::thread::sleep(Duration::from_millis(3000));
    let survived = alive(host_pid);
    // cleanup: this host is ours, kill it by pid
    kill9(host_pid);
    let t0 = Instant::now();
    while alive(host_pid) && t0.elapsed() < Duration::from_secs(3) {
        std::thread::sleep(Duration::from_millis(50));
    }
    assert!(
        survived,
        "control: with --no-parent-watch the host must survive its embedder"
    );
    assert!(!alive(host_pid), "cleanup: control host killed");
    let _ = std::fs::remove_dir_all(&dir);
}
