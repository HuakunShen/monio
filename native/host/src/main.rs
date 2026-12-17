//! monio-host: sidecar. Usage:
//!   monio-host --runtime-dir DIR [--synthetic] [--approve none|all|App1,App2] [--grant cap,cap] [--require-challenge]
//! Only the synthetic (SIMULATED) provider exists in this slice; a real provider
//! request exits with `unsupported`.
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use std::time::Duration;

fn main() {
    let (mut dir, mut synthetic, mut approve, mut grant) = (None, false, Approve::None, vec![]);
    let mut require_challenge = false;
    let mut token: Option<String> = None;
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
                let mut t = String::new();
                unsafe { std::fs::File::from_raw_fd(fd) }
                    .read_to_string(&mut t)
                    .ok();
                token = Some(t.trim().to_string()).filter(|t| t.len() >= 32);
                if token.is_none() {
                    eprintln!("token from fd is missing or shorter than 32 bytes");
                    std::process::exit(2);
                }
            }
            "--require-challenge" => require_challenge = true,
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
    if !synthetic {
        eprintln!(
            "unsupported: no real capture provider in this build (use --synthetic; results are SIMULATED)"
        );
        std::process::exit(3);
    }
    let provider = SyntheticProvider::lab(Duration::from_millis(10));
    match start(
        HostConfig {
            runtime_dir: dir.into(),
            approve,
            granted_capabilities: grant,
            token,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            require_challenge,
        },
        provider,
    ) {
        Ok(h) => {
            // Credentials live in a 0600 file, never argv/env/logs.
            eprintln!(
                "monio-host ready socket={} (synthetic, simulated)",
                h.socket.display()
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
