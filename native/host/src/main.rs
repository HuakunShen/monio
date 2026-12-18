//! monio-host: sidecar. Usage:
//!   monio-host --runtime-dir DIR [--synthetic] [--approve none|all|App1,App2] [--grant cap,cap] [--require-challenge]
//! Providers: `--synthetic` (SIMULATED), `--helper PATH` (macOS ScreenCaptureKit helper), and on
//! Linux `--x11 [--x11-display :N] [--x11-full] [--x11-no-shm]` (real X11 window capture through
//! XComposite/XDamage/MIT-SHM; refused with a typed message when the session is not plain X11).
//! No provider, or one that is not available on this OS, exits 3 with `unsupported: ...`.
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use std::time::Duration;

fn main() {
    let (mut dir, mut synthetic, mut approve, mut grant) = (None, false, Approve::None, vec![]);
    let mut require_challenge = false;
    let mut peer_requirement: Option<String> = None;
    let mut approval_cmd: Option<String> = None;
    let mut allow_weak_peer = false;
    let mut helper: Option<String> = None;
    let mut helper_jpeg = false; // JPEG frames instead of PNG (much cheaper to encode and ship for live media)
    let mut helper_full = false; // full-resolution frames: readable only over the data channel
    let mut token: Option<String> = None;
    let mut x11 = false;
    let mut x11_display: Option<String> = None;
    let mut x11_full = false;
    let mut x11_no_shm = false;
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--runtime-dir" => dir = a.next(),
            "--synthetic" => synthetic = true,
            "--approve" => {
                approve = match a.next().as_deref() {
                    Some("none") | None => Approve::None,
                    Some("all") => Approve::All,
                    Some(l) => Approve::Apps(l.split(',').map(String::from).collect()),
                }
            }
            "--token-fd" => {
                // Token arrives over an inherited fd: never argv, env, or a file.
                use std::io::Read;
                use std::os::fd::FromRawFd;
                let fd: i32 = a.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
                if fd < 3 {
                    eprintln!("--token-fd needs an inherited fd >= 3");
                    std::process::exit(2);
                }
                // Bounded read: a parent that keeps the write end open without writing must not hang us.
                let (tx, rx) = std::sync::mpsc::channel();
                std::thread::spawn(move || {
                    let mut t = String::new();
                    unsafe { std::fs::File::from_raw_fd(fd) }
                        .read_to_string(&mut t)
                        .ok();
                    let _ = tx.send(t);
                });
                let t = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
                token = Some(t.trim().to_string()).filter(|t| t.len() >= 32);
                if token.is_none() {
                    eprintln!("token from fd is missing or shorter than 32 bytes");
                    std::process::exit(2);
                }
            }
            "--require-challenge" => require_challenge = true,
            "--approval-cmd" => {
                approval_cmd = a.next().filter(|c| c.starts_with('/'));
                if approval_cmd.is_none() {
                    eprintln!("--approval-cmd needs the ABSOLUTE path of an approver program");
                    std::process::exit(2);
                }
            }
            "--peer-requirement" => {
                // A missing value must never silently disable the gate.
                peer_requirement = a
                    .next()
                    .filter(|r| !r.is_empty() && monio_native_host::peer::SUPPORTED);
                if peer_requirement.is_none() {
                    eprintln!(
                        "--peer-requirement needs a code-signing requirement and is macOS only"
                    );
                    std::process::exit(2);
                }
            }
            "--allow-weak-peer-requirement" => allow_weak_peer = true,
            "--helper" => helper = a.next(),
            "--x11" => x11 = true,
            "--x11-display" => {
                x11_display = a.next().filter(|d| d.starts_with(':'));
                if x11_display.is_none() {
                    eprintln!("--x11-display needs a display such as :1");
                    std::process::exit(2);
                }
            }
            "--x11-full" => x11_full = true,
            "--x11-no-shm" => x11_no_shm = true,
            "--helper-full" => helper_full = true,
            "--helper-jpeg" => helper_jpeg = true,
            "--grant" => {
                grant = a
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            }
            "--help" | "-h" => {
                println!(
                    "monio-host --runtime-dir DIR --synthetic [--approve none|all|Apps] [--grant caps]"
                );
                return;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("--runtime-dir is required");
        std::process::exit(2)
    };
    let provider: std::sync::Arc<dyn monio_native_core::capture::Provider> = if synthetic {
        SyntheticProvider::lab(Duration::from_millis(10))
    } else if x11 {
        x11_provider(x11_display, x11_full, x11_no_shm)
    } else if let Some(h) = helper {
        match monio_native_host::helper::HelperProvider::spawn_with(
            std::path::Path::new(&h),
            match (helper_full, helper_jpeg) {
                (true, true) => &["--full", "--jpeg"],
                (true, false) => &["--full"],
                (false, true) => &["--jpeg"],
                (false, false) => &[],
            },
        ) {
            Ok(p) => std::sync::Arc::new(p),
            Err(e) => {
                eprintln!("cannot start capture helper {h}: {e}");
                std::process::exit(3);
            }
        }
    } else {
        eprintln!(
            "unsupported: pass --synthetic (SIMULATED), --helper <monio-capture-helper>, or --x11 (Linux)"
        );
        std::process::exit(3);
    };
    let provider_label = {
        let (n, sim) = (provider.name(), provider.is_simulated());
        format!("{n}{}", if sim { " (synthetic, simulated)" } else { "" })
    };
    if let Some(r) = &peer_requirement
        && let Err(e) = monio_native_host::peer::validate_requirement(r, allow_weak_peer)
    {
        eprintln!("--peer-requirement rejected: {e}");
        std::process::exit(2);
    }
    match start(
        HostConfig {
            runtime_dir: dir.into(),
            approve,
            granted_capabilities: grant,
            token,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: approval_cmd.map(|c| {
                monio_native_host::approval::command_policy(
                    c.into(),
                    std::time::Duration::from_secs(60),
                )
            }),
            require_challenge,
            peer_requirement,
        },
        provider,
    ) {
        Ok(h) => {
            // Credentials live in a 0600 file, never argv/env/logs.
            eprintln!(
                "monio-host ready socket={} provider={}",
                h.socket.display(),
                provider_label
            );
            loop {
                std::thread::sleep(Duration::from_secs(3600));
            }
        }
        Err(e) => {
            eprintln!("start failed: {e}");
            std::process::exit(1);
        }
    }
}

/// The X11 provider, or exit 3 with the typed refusal.
#[cfg(all(target_os = "linux", feature = "x11"))]
fn x11_provider(
    display: Option<String>,
    full: bool,
    no_shm: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    use monio_native_linux::x11::{X11Options, X11Provider};
    match X11Provider::connect(X11Options {
        display,
        full,
        use_shm: !no_shm,
        ..Default::default()
    }) {
        Ok(p) => std::sync::Arc::new(p),
        Err(r) => {
            eprintln!("unsupported: {r}");
            std::process::exit(3);
        }
    }
}

#[cfg(all(target_os = "linux", not(feature = "x11")))]
fn x11_provider(
    _: Option<String>,
    _: bool,
    _: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    eprintln!("unsupported: NOT_COMPILED_IN: this monio-host was built without the `x11` feature");
    std::process::exit(3);
}

#[cfg(not(target_os = "linux"))]
fn x11_provider(
    _: Option<String>,
    _: bool,
    _: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    eprintln!("unsupported: UNSUPPORTED_ON_PLATFORM: --x11 exists only on Linux");
    std::process::exit(3);
}
