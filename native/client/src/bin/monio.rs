//! `monio`: a command-line client for a running `monio-host`. The simplest way to test a sidecar by hand:
//!
//!   monio --runtime-dir DIR status
//!   monio --runtime-dir DIR permissions `[capability]`   (default screen.read)
//!   monio [--runtime-dir DIR] permissions guide [--json] [--simulate SPEC] [--platform macos|windows|linux]
//!         G12 first-run report: every group, which OS permission, which process holds it, how a person grants it.
//!         With --runtime-dir the HOST measures itself (right attribution); without, this CLI process reads the OS
//!         with preflight/status APIs only (the grant it sees is the terminal's). --simulate (or env
//!         MONIO_PERMISSIONS_SIMULATE) uses fixed SIMULATED states, e.g. `screenRecording=granted,camera=denied`.
//!   monio permissions open <screenRecording|accessibility|inputMonitoring|microphone|camera>
//!         Opens that System Settings pane, ONLY when a person runs it in a terminal: refused when stdin is not a
//!         TTY or MONIO_VIA_MCP / MONIO_VIA_HOST is set. Never requests a permission; not reachable over RPC or MCP.
//!   monio --runtime-dir DIR targets
//!   monio --runtime-dir DIR mcp `[--http [PORT]]` `[--tools a,b]` `[--allow-foreground]`  (native MCP server, read-only; see src/mcp.rs)
//!   monio --runtime-dir DIR batch FILE.json   (G11: one `batch.run`; FILE = {"request": [capabilities to ask for],
//!                                              "steps": [{"method", "params"}], "stopOnError", "maxSteps"};
//!                                              exit 1 when any step failed)
//!   monio --runtime-dir DIR script FILE.json  (G11: one `batch.script`; bounded control-flow script with
//!                                              call/if/repeat; exit 1 when any executed call step failed)
//!   monio --runtime-dir DIR read <index|target-id> [--out FILE] [--count N] [--timeout-ms MS]
//!   monio --runtime-dir DIR --token-env NAME <status|targets|...>   (host started with --token-fd: the hex token
//!                                                                   is read from environment variable NAME)
//!
//! It is only a client: it can read what the host and its approval policy allow, nothing more. Frames go to
//! `--out` (raw bytes of the first frame; with `--count N` the files are `FILE.0`, `FILE.1`, ...), never to the
//! terminal. Exit status: 0 ok, 1 the host refused or failed, 2 usage.
use monio_native_client::Client;
use serde_json::json;
use std::path::PathBuf;

fn usage() -> ! {
    eprintln!(
        "usage: monio --runtime-dir DIR [--token-env NAME] <mcp [--http [PORT]] [--tools a,b] [--allow-foreground]|status|permissions [capability]|targets|batch FILE.json|script FILE.json|read <index|target-id> [--out FILE] [--count N] [--timeout-ms MS]>\n       (--allow-foreground is disabled in release builds pending R16-1/R16-2 foreground isolation hardening)\n       monio [--runtime-dir DIR] permissions guide [--json] [--simulate SPEC] [--platform macos|windows|linux]\n       monio permissions open <screenRecording|accessibility|inputMonitoring|microphone|camera>"
    );
    std::process::exit(2)
}

fn fail(what: &str, e: impl std::fmt::Display) -> ! {
    eprintln!("{what}: {e}");
    std::process::exit(1)
}

fn main() {
    let mut dir: Option<PathBuf> = None;
    let mut token_env: Option<String> = None;
    let mut rest: Vec<String> = vec![];
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        if x == "--runtime-dir" {
            dir = a.next().map(PathBuf::from);
        } else if x == "--token-env" {
            token_env = a.next().filter(|n| !n.is_empty());
            if token_env.is_none() {
                usage()
            }
        } else if x == "--help" || x == "-h" {
            usage()
        } else {
            rest.push(x)
        }
    }
    if rest.first().map(String::as_str) == Some("permissions")
        && matches!(rest.get(1).map(String::as_str), Some("guide" | "open"))
    {
        permissions_g12(dir.as_deref(), token_env.as_deref(), &rest[1..]);
        return;
    }
    let Some(dir) = dir else { usage() };
    let Some(cmd) = rest.first().cloned() else {
        usage()
    };
    #[cfg(feature = "mcp")]
    if cmd == "mcp" && token_env.is_some() {
        fail(
            "--token-env",
            "mcp connects with the token file only (unsupported for --token-fd / handle-spawned hosts)",
        );
    }
    #[cfg(feature = "mcp")]
    if cmd == "mcp" {
        // Native MCP server (stdio by default; `--http [PORT]` for loopback HTTP). Connects lazily on the first tool call.
        let mut s = monio_native_client::mcp::Server::new(&dir);
        if let Some(i) = rest.iter().position(|x| x == "--tools") {
            let names: Vec<String> = rest
                .get(i + 1)
                .map(|v| {
                    v.split(',')
                        .filter(|x| !x.is_empty())
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            s = s.select_tools(&names).unwrap_or_else(|e| fail("tools", e));
        }
        if rest.iter().any(|x| x == "--allow-foreground") {
            if !cfg!(debug_assertions) {
                eprintln!(
                    "allow-foreground: foreground input mode is disabled in release builds pending R16-1/R16-2 foreground isolation hardening"
                );
                std::process::exit(2);
            }
            s = s
                .allow_foreground()
                .unwrap_or_else(|e| fail("allow-foreground", e));
        }
        match rest.iter().position(|x| x == "--http") {
            Some(i) => {
                let port = rest.get(i + 1).and_then(|p| p.parse().ok()).unwrap_or(0);
                s.serve_http(port).unwrap_or_else(|e| fail("http", e));
            }
            None => s.serve_stdio().unwrap_or_else(|e| fail("stdio", e)),
        }
        return;
    }
    let connected = match &token_env {
        Some(name) => {
            // The token never goes in argv; the value is not echoed anywhere.
            let token = std::env::var(name).unwrap_or_else(|_| {
                fail("token", format!("environment variable {name} is not set"))
            });
            Client::connect_with_token(&dir, "monio-cli", &token)
        }
        None => Client::connect(&dir, "monio-cli"),
    };
    let mut c = connected.unwrap_or_else(|e| fail("connect", e));
    match cmd.as_str() {
        "status" => {
            let h = c
                .call("host.health", json!({}))
                .unwrap_or_else(|e| fail("health", e));
            println!("{h}");
        }
        "permissions" => {
            let cap = rest.get(1).map(String::as_str).unwrap_or("screen.read");
            let r = c
                .call("permissions.check", json!({"capability": cap}))
                .unwrap_or_else(|e| fail("permissions", e));
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
        }
        "targets" => {
            c.open_session().unwrap_or_else(|e| fail("session", e));
            for (i, t) in c
                .targets()
                .unwrap_or_else(|e| fail("targets", e))
                .iter()
                .enumerate()
            {
                println!(
                    "{i}\t{}\t{}\t{}",
                    t.target.0,
                    t.app,
                    t.title
                        .as_deref()
                        .unwrap_or("(title hidden until approved)")
                );
            }
        }
        "batch" => {
            let Some(file) = rest.get(1) else { usage() };
            let spec: serde_json::Value = std::fs::read_to_string(file)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
                .unwrap_or_else(|e| fail("batch file", e));
            let request: Vec<String> = match spec.get("request") {
                None => vec!["metadata.list".into(), "target.select".into()],
                Some(v) => serde_json::from_value(v.clone())
                    .unwrap_or_else(|e| fail("batch file: request", e)),
            };
            let request: Vec<&str> = request.iter().map(String::as_str).collect();
            let opened = c
                .open_session_with(&request)
                .unwrap_or_else(|e| fail("session", e));
            let mut p = json!({"steps": spec.get("steps").cloned().unwrap_or(json!(null))});
            for k in ["stopOnError", "maxSteps"] {
                if let Some(v) = spec.get(k) {
                    p[k] = v.clone();
                }
            }
            let r = c.call("batch.run", p).unwrap_or_else(|e| fail("batch", e));
            let _ = opened;
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
            if r["steps"]
                .as_array()
                .is_some_and(|a| a.iter().any(|s| s["ok"] != json!(true)))
            {
                std::process::exit(1);
            }
        }
        "script" => {
            let Some(file) = rest.get(1) else { usage() };
            let spec: serde_json::Value = std::fs::read_to_string(file)
                .map_err(|e| e.to_string())
                .and_then(|t| serde_json::from_str(&t).map_err(|e| e.to_string()))
                .unwrap_or_else(|e| fail("script file", e));
            let request: Vec<String> = match spec.get("request") {
                None => vec!["metadata.list".into(), "target.select".into()],
                Some(v) => serde_json::from_value(v.clone())
                    .unwrap_or_else(|e| fail("script file: request", e)),
            };
            let request: Vec<&str> = request.iter().map(String::as_str).collect();
            let opened = c
                .open_session_with(&request)
                .unwrap_or_else(|e| fail("session", e));
            let mut p = json!({"steps": spec.get("steps").cloned().unwrap_or(json!(null))});
            for k in ["stopOnError", "maxSteps"] {
                if let Some(v) = spec.get(k) {
                    p[k] = v.clone();
                }
            }
            let r = c
                .call("batch.script", p)
                .unwrap_or_else(|e| fail("script", e));
            let _ = opened;
            println!("{}", serde_json::to_string_pretty(&r).unwrap());
            if r["steps"]
                .as_array()
                .is_some_and(|a| a.iter().any(|s| s["ok"] != json!(true)))
            {
                std::process::exit(1);
            }
        }
        "read" => {
            let Some(which) = rest.get(1).cloned() else {
                usage()
            };
            let (mut out, mut count, mut timeout) = (None::<PathBuf>, 1usize, 2000u64);
            let mut it = rest.iter().skip(2);
            while let Some(f) = it.next() {
                match f.as_str() {
                    "--out" => out = it.next().map(PathBuf::from),
                    "--count" => {
                        count = it
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or_else(|| usage())
                    }
                    "--timeout-ms" => {
                        timeout = it
                            .next()
                            .and_then(|v| v.parse().ok())
                            .unwrap_or_else(|| usage())
                    }
                    _ => usage(),
                }
            }
            c.open_session().unwrap_or_else(|e| fail("session", e));
            let all = c.targets().unwrap_or_else(|e| fail("targets", e));
            let t = match which.parse::<usize>() {
                Ok(i) => all.get(i),
                Err(_) => all.iter().find(|t| t.target.0 == which),
            }
            .unwrap_or_else(|| fail("target", "no such target (run `monio targets`)"));
            c.pick(&t.target)
                .unwrap_or_else(|e| fail("pick (not approved by the host policy?)", e));
            let sub = c
                .subscribe(&t.target, 30)
                .unwrap_or_else(|e| fail("subscribe", e));
            for n in 0..count {
                let (meta, bytes) = c
                    .next_frame(&sub, timeout)
                    .unwrap_or_else(|e| fail("frame", e));
                println!(
                    "frame {n}: seq={} status={} ageMs={} format={} pixels={}x{} bytes={}",
                    meta.seq,
                    meta.status,
                    meta.age_ms,
                    meta.format,
                    meta.pixel_size[0],
                    meta.pixel_size[1],
                    bytes.len()
                );
                if let Some(o) = &out {
                    let p = if count == 1 {
                        o.clone()
                    } else {
                        PathBuf::from(format!("{}.{n}", o.display()))
                    };
                    std::fs::write(&p, &bytes).unwrap_or_else(|e| fail("write", e));
                }
            }
        }
        _ => usage(),
    }
}

/// G12 `permissions guide` / `permissions open`. Read-only except `open`, which only opens a Settings pane for a person.
fn permissions_g12(dir: Option<&std::path::Path>, token_env: Option<&str>, args: &[String]) {
    use monio_native_core::permissions_guide::{
        AttributionContext, OpenRefusal, PermissionsReport, Platform, SimulatedReader,
        build_report, open_target, render_guide,
    };
    use std::io::IsTerminal;
    if args[0] == "open" {
        let [_, pane] = args else { usage() };
        let via = ["MONIO_VIA_MCP", "MONIO_VIA_HOST"]
            .iter()
            .any(|k| std::env::var_os(k).is_some());
        match open_target(
            pane,
            Platform::current(),
            std::io::stdin().is_terminal(),
            via,
        ) {
            Ok(url) => {
                let st = std::process::Command::new("/usr/bin/open")
                    .arg(&url)
                    .status()
                    .unwrap_or_else(|e| fail("open", e));
                if !st.success() {
                    fail("open", format!("/usr/bin/open exited with {st}"));
                }
                println!(
                    "opened {url}\nTurn the switch on for the app that launches monio, then quit and reopen it."
                );
            }
            Err(r) => {
                eprintln!(
                    "permissions open: refused: {}",
                    match r {
                        OpenRefusal::NotATerminal =>
                            "stdin is not a terminal; a person must run this command themselves",
                        OpenRefusal::ViaMcpOrHost =>
                            "MONIO_VIA_MCP or MONIO_VIA_HOST is set; never opened on behalf of an agent or host",
                        OpenRefusal::UnknownPane =>
                            "unknown pane (screenRecording, accessibility, inputMonitoring, microphone, camera)",
                        OpenRefusal::NotMacos => "System Settings panes exist only on macOS",
                    }
                );
                std::process::exit(2)
            }
        }
        return;
    }
    let (mut json_out, mut sim, mut plat) = (false, None::<String>, None::<Platform>);
    let mut it = args.iter().skip(1);
    while let Some(f) = it.next() {
        match f.as_str() {
            "--json" => json_out = true,
            "--simulate" => sim = Some(it.next().cloned().unwrap_or_else(|| usage())),
            "--platform" => {
                plat = Some(match it.next().map(String::as_str) {
                    Some("macos") => Platform::Macos,
                    Some("windows") => Platform::Windows,
                    Some("linux") => Platform::Linux,
                    _ => usage(),
                })
            }
            _ => usage(),
        }
    }
    if sim.is_none() {
        sim = std::env::var("MONIO_PERMISSIONS_SIMULATE").ok();
    }
    if plat.is_some() && sim.is_none() {
        fail(
            "--platform",
            "only together with --simulate (a real read is always this OS)",
        );
    }
    let responsible = std::env::var("__CFBundleIdentifier")
        .ok()
        .filter(|b| !b.is_empty() && b.len() <= 255);
    let report: PermissionsReport = if let Some(spec) = sim {
        let reader = SimulatedReader::parse(&spec).unwrap_or_else(|e| fail("--simulate", e));
        let ctx = AttributionContext {
            measured_by: "SIMULATED provider (monio CLI --simulate)".into(),
            paths: Default::default(),
            responsible_bundle_id: responsible,
        };
        build_report(plat.unwrap_or(Platform::current()), &reader, &ctx)
    } else if let Some(dir) = dir {
        let connected = match token_env {
            Some(name) => {
                let token = std::env::var(name).unwrap_or_else(|_| {
                    fail("token", format!("environment variable {name} is not set"))
                });
                Client::connect_with_token(dir, "monio-cli", &token)
            }
            None => Client::connect(dir, "monio-cli"),
        };
        let mut c = connected.unwrap_or_else(|e| fail("connect", e));
        let v = c
            .call("permissions.check", json!({}))
            .unwrap_or_else(|e| fail("permissions", e));
        serde_json::from_value(v).unwrap_or_else(|e| fail("permissions report", e))
    } else {
        let exe = std::env::current_exe()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|_| "monio".into());
        let ctx = AttributionContext {
            measured_by: format!(
                "monio CLI {exe} (this process: the grant it sees belongs to the app that launched this terminal, not to your embedder; pass --runtime-dir to ask the host)"
            ),
            paths: Default::default(),
            responsible_bundle_id: responsible,
        };
        build_report(Platform::current(), &os_reader::Reader, &ctx)
    };
    if json_out {
        println!("{}", serde_json::to_string_pretty(&report).unwrap());
    } else {
        print!("{}", render_guide(&report));
    }
}

/// REAL OS reads for `permissions guide` without a host: status/preflight APIs only, none of which prompts.
/// (CGPreflightScreenCaptureAccess, AXIsProcessTrusted, IOHIDCheckAccess.) Microphone and camera status live in
/// AVFoundation, which this binary does not link: reported `unknown` with that reason.
mod os_reader {
    use monio_native_core::permissions::Evidence;
    use monio_native_core::permissions_guide::{
        GrantState, OsPermission, OsPermissionReader, Reading,
    };

    pub struct Reader;

    #[cfg(target_os = "macos")]
    mod mac {
        #[link(name = "CoreGraphics", kind = "framework")]
        unsafe extern "C" {
            pub fn CGPreflightScreenCaptureAccess() -> bool;
        }
        #[link(name = "ApplicationServices", kind = "framework")]
        unsafe extern "C" {
            pub fn AXIsProcessTrusted() -> bool;
        }
        #[link(name = "IOKit", kind = "framework")]
        unsafe extern "C" {
            /// kIOHIDRequestTypeListenEvent = 1. Returns 0 granted, 1 denied, 2 unknown. Read-only.
            pub fn IOHIDCheckAccess(request_type: u32) -> u32;
        }
    }

    impl OsPermissionReader for Reader {
        #[cfg(target_os = "macos")]
        fn read(&self, _group: &str, p: OsPermission) -> Reading {
            let b = |v: bool| {
                if v {
                    GrantState::Granted
                } else {
                    GrantState::NotGranted
                }
            };
            let (state, source) = match p {
                OsPermission::ScreenRecording => (
                    b(unsafe { mac::CGPreflightScreenCaptureAccess() }),
                    "CGPreflightScreenCaptureAccess",
                ),
                OsPermission::Accessibility => (
                    b(unsafe { mac::AXIsProcessTrusted() }),
                    "AXIsProcessTrusted",
                ),
                OsPermission::InputMonitoring => (
                    match unsafe { mac::IOHIDCheckAccess(1) } {
                        0 => GrantState::Granted,
                        1 => GrantState::Denied,
                        _ => GrantState::NotDetermined,
                    },
                    "IOHIDCheckAccess(ListenEvent)",
                ),
                OsPermission::Microphone | OsPermission::Camera => {
                    return Reading {
                        state: GrantState::Unknown,
                        evidence: Evidence::Unknown,
                        source: "not read by the monio CLI (AVFoundation status; ask the host with --runtime-dir or run the Swift `monio-permissions status`)".into(),
                    };
                }
            };
            Reading {
                state,
                evidence: Evidence::OsQuery,
                source: source.into(),
            }
        }
        #[cfg(not(target_os = "macos"))]
        fn read(&self, _group: &str, _p: OsPermission) -> Reading {
            Reading {
                state: GrantState::Unsupported,
                evidence: Evidence::Unknown,
                source: "not macOS".into(),
            }
        }
    }
}
