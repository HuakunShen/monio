//! Explicit-token connect (S03b): a host started with `--token-fd` (no token file) is reachable from the Rust
//! client via `Client::connect_with_token` and from the `monio` CLI via `--token-env NAME`.
//! Results: SIMULATED provider, real `monio-host` and `monio` binaries.
#![cfg(unix)] // merge I-1: macOS/Linux integration test (Unix sockets, libc); Windows has its own tests
#[path = "hostguard/mod.rs"]
mod hostguard;
#[allow(unused_imports)]
use hostguard::*;
use monio_native_client::Client;
use std::io::Write;
use std::os::fd::FromRawFd;
use std::os::unix::process::CommandExt;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn pipe() -> (i32, i32) {
    let mut fds = [0i32; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    for fd in fds {
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    (fds[0], fds[1])
}

fn spawn_host(dir: &std::path::Path, read_fd: i32) -> HostChild {
    let mut cmd = Command::new(env!("CARGO_BIN_EXE_monio-host"));
    cmd.args([
        "--runtime-dir",
        dir.to_str().unwrap(),
        "--synthetic",
        "--approve",
        "all",
        "--grant",
        "screen.read",
        "--token-fd",
        "3",
    ])
    .stdout(Stdio::null())
    .stderr(Stdio::null());
    unsafe {
        cmd.pre_exec(move || {
            if read_fd == 3 {
                // dup2(3, 3) is a no-op and would leave close-on-exec set (the pipe may land on fd 3).
                libc::fcntl(3, libc::F_SETFD, 0);
            } else if libc::dup2(read_fd, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn_host().unwrap()
}

fn tmpdir(tag: &str) -> std::path::PathBuf {
    let base = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()));
    let d = base.join(format!("tokc-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Starts a fd-token host in `dir/rt`, writes `token` through the pipe, waits for the socket.
fn start(dir: &std::path::Path, token: &str) -> HostChild {
    let (r, w) = pipe();
    let child = spawn_host(&dir.join("rt"), r);
    unsafe { libc::close(r) };
    let mut wf = unsafe { std::fs::File::from_raw_fd(w) };
    wf.write_all(token.as_bytes()).unwrap();
    drop(wf);
    let t0 = Instant::now();
    while !dir.join("rt/host.sock").exists() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(dir.join("rt/host.sock").exists(), "host did not start");
    child
}

#[test]
fn connect_with_token_reaches_a_fd_token_host() {
    let d = tmpdir("ok");
    let token = "e".repeat(40);
    let mut host = start(&d, &token);
    assert!(
        !d.join("rt/host.token").exists(),
        "no token file with --token-fd"
    );
    let mut c = Client::connect_with_token(&d.join("rt"), "tok-test", &token)
        .expect("explicit token connects");
    let desc = c
        .describe()
        .expect("host.describe works after token connect");
    assert!(desc["methods"].as_array().is_some_and(|m| !m.is_empty()));
    assert!(
        Client::connect_with_token(&d.join("rt"), "tok-test", &"f".repeat(40)).is_err(),
        "wrong token refused"
    );
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn monio_cli_token_env_lists_targets_of_a_fd_token_host() {
    let host_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host"));
    let cli = host_bin.with_file_name("monio");
    assert!(
        cli.exists(),
        "monio CLI not built next to monio-host: {cli:?}"
    );
    let d = tmpdir("cli");
    let token = "9".repeat(40);
    let mut host = start(&d, &token);
    let env_name = format!("MONIO_S03B_TOKEN_{}", std::process::id());
    let run = |t: &str| {
        Command::new(&cli)
            .arg("--runtime-dir")
            .arg(d.join("rt"))
            .args(["--token-env", &env_name, "targets"])
            .env(&env_name, t)
            .output()
            .unwrap()
    };
    let out = run(&token);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(text.lines().count(), 3, "three synthetic windows: {text}");
    let bad = run(&"8".repeat(40));
    assert_eq!(bad.status.code(), Some(1), "wrong token refused by the CLI");
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(&d);
}
