//! The real `monio-host` binary: `--token-fd` (DEF-fd-1). Results: SIMULATED provider, real CLI path.
#![cfg(unix)]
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
        // The child must not inherit either end except through the dup2 to fd 3 (else it never sees EOF).
        assert_eq!(
            unsafe { libc::fcntl(fd, libc::F_SETFD, libc::FD_CLOEXEC) },
            0
        );
    }
    (fds[0], fds[1])
}
fn spawn(dir: &std::path::Path, read_fd: i32, extra: &[&str]) -> HostChild {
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
    cmd.spawn_host().unwrap()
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

/// macOS arm: the code-signing requirement gate exists only on macOS (`peer::SUPPORTED`).
#[cfg(target_os = "macos")]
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
        c.spawn_host().unwrap()
    };
    // A4: closed --peer-anchor values are enforced; invalid or weak anchors without the weak flag exit 2.
    for bad_anchor in ["always", "(anchor trusted)", "root:0123", "cdhash:nope"] {
        let out = run("identifier \"x\"", &["--peer-anchor", bad_anchor])
            .wait_with_output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "anchor {bad_anchor}");
    }
    for weak_anchor in ["none", "trusted"] {
        let out = run("identifier \"x\"", &["--peer-anchor", weak_anchor])
            .wait_with_output()
            .unwrap();
        assert_eq!(out.status.code(), Some(2), "weak anchor {weak_anchor}");
        assert!(
            String::from_utf8_lossy(&out.stderr).contains("--allow-weak-peer-requirement"),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    // malformed: exit 2 even with the weak flag
    let out = run(
        "this is not ((( a requirement",
        &["--peer-anchor", "none", "--allow-weak-peer-requirement"],
    )
    .wait_with_output()
    .unwrap();
    assert_eq!(out.status.code(), Some(2));
    assert!(String::from_utf8_lossy(&out.stderr).contains("does not parse"));
    // weak anchor with the explicit flag: the host starts (still running after 1 s)
    let mut ok = run(
        "identifier \"x\"",
        &["--peer-anchor", "none", "--allow-weak-peer-requirement"],
    );
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        ok.try_wait().unwrap().is_none(),
        "weak anchor with the flag must start"
    );
    let _ = ok.kill();
    let _ = ok.wait();
    // default apple-generic anchor starts without weak flag and emits F15 warning for unpinned identifier
    let mut good = run("identifier \"x\"", &[]);
    std::thread::sleep(Duration::from_millis(1000));
    assert!(
        good.try_wait().unwrap().is_none(),
        "default apple-generic anchor must start"
    );
    let _ = good.kill();
    let out = good.wait_with_output().unwrap();
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("warning:"),
        "expected unpinned anchor warning, got: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn monio_cli_reads_a_running_host() {
    // The `monio` client binary is built next to `monio-host` by `cargo test --workspace`.
    let host_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host"));
    let cli = host_bin.with_file_name("monio");
    assert!(
        cli.exists(),
        "monio CLI not built next to monio-host: {cli:?}"
    );
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("cli-monio-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let rt = dir.join("rt");
    let mut host = Command::new(&host_bin)
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
            "--grant",
            "screen.read",
        ])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    {
        use std::io::{BufRead, BufReader};
        let mut line = String::new();
        let mut r = BufReader::new(host.stderr.take().unwrap());
        while !line.contains("ready") {
            line.clear();
            assert!(
                r.read_line(&mut line).unwrap() > 0,
                "host exited before ready"
            );
        }
        std::mem::forget(r); // keep the pipe open so the host never gets SIGPIPE on stderr
    }
    let run = |args: &[&str]| {
        Command::new(&cli)
            .arg("--runtime-dir")
            .arg(&rt)
            .args(args)
            .output()
            .unwrap()
    };
    let out = run(&["status"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"ok\":true"));
    let out = run(&["targets"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert_eq!(text.lines().count(), 3, "three synthetic windows: {text}");
    let frame = dir.join("frame.bin");
    let out = run(&[
        "read",
        "1",
        "--out",
        frame.to_str().unwrap(),
        "--count",
        "2",
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        text.contains("frame 0:") && text.contains("frame 1:") && text.contains("status=live"),
        "{text}"
    );
    assert!(
        std::fs::read(dir.join("frame.bin.0"))
            .unwrap()
            .windows(5)
            .any(|w| w == b"SRC-B")
    );
    // unknown target and bad usage fail with the documented codes
    assert_eq!(run(&["read", "99"]).status.code(), Some(1));
    assert_eq!(run(&["bogus"]).status.code(), Some(2));
    let _ = host.kill();
    let _ = host.wait();
    let _ = std::fs::remove_dir_all(&dir);
}

/// Linux and other non-macOS twin (LS-A): there is no code-signing requirement gate, so every
/// `--peer-requirement`, strong or weak, valid or malformed, must exit 2 with the same message
/// that `main.rs` printed at 8fa0b91. The host never starts, so `output()` returns at once.
#[cfg(not(target_os = "macos"))]
#[test]
fn peer_requirement_is_refused_on_non_macos_with_the_macos_only_message() {
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("cli-nonmacos-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let requirements = [
        "anchor apple generic and identifier \"x\"",
        "identifier \"x\"",
        "this is not ((( a requirement",
    ];
    for req in requirements {
        for extra in [&[][..], &["--allow-weak-peer-requirement"][..]] {
            let out = Command::new(env!("CARGO_BIN_EXE_monio-host"))
                .args([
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
                .stderr(Stdio::piped())
                .output()
                .unwrap();
            let err = String::from_utf8_lossy(&out.stderr);
            assert_eq!(out.status.code(), Some(2), "{req:?} {extra:?}: {err}");
            assert!(
                err.contains(
                    "--peer-requirement needs a code-signing requirement and is macOS only"
                ),
                "{req:?} {extra:?}: {err}"
            );
        }
    }
    let _ = std::fs::remove_dir_all(&dir);
}
