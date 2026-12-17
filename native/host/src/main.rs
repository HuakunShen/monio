//! monio-host: sidecar. Usage:
//!   monio-host --runtime-dir DIR [--synthetic] [--approve none|all|App1,App2] [--grant cap,cap]
//! Only the synthetic (SIMULATED) provider exists in this slice; a real provider
//! request exits with `unsupported`.
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig, start};
use std::time::Duration;

fn main() {
    let (mut dir, mut synthetic, mut approve, mut grant) = (None, false, Approve::None, vec![]);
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
