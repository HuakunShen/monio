//! The real `monio-host` binary: `--token-fd` (DEF-fd-1). Results: SIMULATED provider, real CLI path.
#![cfg(unix)]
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
        // The child must not inherit either end except through the dup2 to fd 3 (else it never sees EOF).
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    (fds[0], fds[1])
}
fn spawn(dir: &std::path::Path, read_fd: i32, extra: &[&str]) -> std::process::Child {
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
    .args(extra)
    .stderr(Stdio::piped());
    unsafe {
        cmd.pre_exec(move || {
            if read_fd == 3 {
                // dup2(3, 3) is a no-op and would leave close-on-exec set.
                libc::fcntl(3, libc::F_SETFD, 0);
            } else if libc::dup2(read_fd, 3) < 0 {
                return Err(std::io::Error::last_os_error());
            }
            Ok(())
        });
    }
    cmd.spawn().unwrap()
}
fn tmpdir(tag: &str) -> std::path::PathBuf {
    let d = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("cli-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    d
}

#[test]
fn cli_token_fd_authenticates_without_a_token_file() {
    let d = tmpdir("ok");
    let (r, w) = pipe();
    let token = "a".repeat(40);
    let mut child = spawn(&d, r, &[]);
    unsafe { libc::close(r) };
    let mut wf = unsafe { std::fs::File::from_raw_fd(w) };
    wf.write_all(token.as_bytes()).unwrap();
    drop(wf); // EOF: the host reads the token
    let t0 = Instant::now();
    while !d.join("host.sock").exists() && t0.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(
        !d.join("host.token").exists(),
        "no token file with --token-fd"
    );
    let mut c =
        Client::connect_with(&d.join("host.sock"), &token, "cli", 0).expect("embedder token works");
    assert!(c.open_session().is_ok());
    assert!(
        Client::connect_with(&d.join("host.sock"), &"b".repeat(40), "cli", 0).is_err(),
        "wrong token refused"
    );
    let _ = child.kill();
    let _ = child.wait();
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn cli_token_fd_does_not_hang_when_the_parent_never_writes() {
    let d = tmpdir("hang");
    let (r, w) = pipe(); // keep the write end open and silent
    let mut child = spawn(&d, r, &[]);
    unsafe { libc::close(r) };
    let t0 = Instant::now();
    let status = loop {
        if let Some(s) = child.try_wait().unwrap() {
            break s;
        }
        assert!(
            t0.elapsed() < Duration::from_secs(9),
            "host hung on a silent --token-fd"
        );
        std::thread::sleep(Duration::from_millis(50));
    };
    unsafe { libc::close(w) };
    assert_eq!(
        status.code(),
        Some(2),
        "exits with a usage error, not success"
    );
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn weak_or_malformed_peer_requirement_is_refused_at_startup() {
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("cli-weak-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let run = |req: &str, extra: &[&str]| {
        let mut c = Command::new(env!("CARGO_BIN_EXE_monio-host"));
        c.args([
            "--runtime-dir",
            dir.join("rt").to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "screen.read",
            "--peer-requirement",
            req,
        ])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped());
        c.spawn().unwrap()
    };
    // unanchored: exit 2 with a hint
    let out = run("identifier \"x\"", &[]).wait_with_output().unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("anchor"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // malformed: exit 2 even with the weak flag
    let out = run(
        "this is not ((( a requirement",
        &["--allow-weak-peer-requirement"],
    )
    .wait_with_output()
    .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not parse"));
    // weak but valid with the explicit flag: the host starts (so it is still running after 1 s)
    let mut ok = run("identifier \"x\"", &["--allow-weak-peer-requirement"]);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        ok.try_wait().unwrap().is_none(),
        "weak requirement with the flag must start"
    );
    let _ = ok.kill();
    let _ = ok.wait();
    // anchored requirement starts without the flag
    let mut good = run("anchor apple generic and identifier \"x\"", &[]);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        good.try_wait().unwrap().is_none(),
        "anchored requirement must start"
    );
    let _ = good.kill();
    let _ = good.wait();
    let _ = std::fs::remove_dir_all(&dir);
}
