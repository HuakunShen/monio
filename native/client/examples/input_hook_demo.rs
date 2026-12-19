//! Groups `input-hook` / `input-inject` demo (G14). Embedder-only RPC; not available over MCP.
//!
//!   SIMULATED (default way to run it; spawns its own `monio-host --synthetic` child next to this example's target dir):
//!     cargo run -p monio-native-client --features input-hook,input-inject --example input_hook_demo -- --synthetic
//!   REAL (macOS, owner-run only; needs Input Monitoring for the host binary, never prompted): start
//!     `monio-host --helper ... --input-hook-policy FILE --input-hook-indicator stderr --grant input.hook.listen`
//!     yourself (see native/README.md "Input hook and inject (G14)"), then
//!     cargo run -p monio-native-client --features input-hook,input-inject --example input_hook_demo -- --real --runtime-dir DIR
//!
//! Prints the (redacted) events the host delivers for ~2 s, then stops the hook.
use monio_native_client::Client;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

fn main() {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let synthetic = args.iter().any(|a| a == "--synthetic");
    let real = args.iter().any(|a| a == "--real");
    if synthetic == real {
        eprintln!("usage: input_hook_demo --synthetic | --real --runtime-dir DIR");
        std::process::exit(2);
    }
    let mut child = None;
    let rt: PathBuf = if synthetic {
        let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()))
            .join(format!("ihdemo-{}", std::process::id()));
        std::fs::create_dir_all(&base).unwrap();
        let policy = base.join("policy.json");
        let mut f = std::fs::File::create(&policy).unwrap();
        f.write_all(
            br#"{"classes":["pointer-move","button","wheel","key"],"keys":"none","rate":200,
            "maxDurationSeconds":30,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc",
            "inject":{"ratePerSecond":50,"maxPerSession":1000}}"#,
        )
        .unwrap();
        let exe = std::env::current_exe().unwrap();
        let host = exe.parent().unwrap().parent().unwrap().join("monio-host");
        let rt = base.join("rt");
        let mut c = Command::new(&host)
            .args([
                "--runtime-dir",
                rt.to_str().unwrap(),
                "--synthetic",
                "--approve",
                "all",
            ])
            .args([
                "--input-hook-policy",
                policy.to_str().unwrap(),
                "--input-hook-indicator",
                "stderr",
            ])
            .args([
                "--grant",
                "input.hook.listen,input.inject,screen.read",
                "--exit-when-parent-dies",
            ])
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| {
                panic!("cannot start {host:?} (build the host with the features): {e}")
            });
        let mut r = BufReader::new(c.stderr.take().unwrap());
        let mut line = String::new();
        while !line.contains("ready") {
            line.clear();
            if r.read_line(&mut line).unwrap_or(0) == 0 {
                panic!("host exited early");
            }
        }
        std::thread::spawn(move || {
            r.lines()
                .for_each(|l| eprintln!("[host] {}", l.unwrap_or_default()))
        });
        child = Some((c, base));
        rt
    } else {
        let i = args
            .iter()
            .position(|a| a == "--runtime-dir")
            .expect("--runtime-dir DIR");
        PathBuf::from(&args[i + 1])
    };
    let mut c = Client::connect(&rt, "input-hook-demo").unwrap();
    let g = c.open_session_with(&[
        "metadata.list",
        "target.select",
        "input.hook.listen",
        "input.inject",
    ]);
    println!("session: {g:?}");
    let start = c.inputhook_start(json!({}));
    println!("start: {start:?}");
    let end = Instant::now() + Duration::from_secs(2);
    while Instant::now() < end {
        match c.inputhook_poll(64, 500) {
            Ok(v) => {
                for e in v["events"].as_array().into_iter().flatten() {
                    println!("{e}");
                }
                if v["state"] == "ended" {
                    println!("hook ended: {}", v["reason"]);
                    break;
                }
            }
            Err(e) => {
                println!("poll: {e:?}");
                break;
            }
        }
    }
    println!("stop: {:?}", c.inputhook_stop());
    drop(c);
    if let Some((mut ch, base)) = child {
        #[cfg(unix)]
        unsafe {
            libc::kill(ch.id() as i32, libc::SIGTERM);
        }
        #[cfg(not(unix))]
        let _ = ch.kill();
        let _ = ch.wait();
        let _ = std::fs::remove_dir_all(base);
    }
}
