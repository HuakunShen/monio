//! `monio`: a command-line client for a running `monio-host`. The simplest way to test a sidecar by hand:
//!
//!   monio --runtime-dir DIR status
//!   monio --runtime-dir DIR permissions [capability]   (default screen.read)
//!   monio --runtime-dir DIR targets
//!   monio --runtime-dir DIR mcp [--http [PORT]] [--tools a,b]      (native MCP server, read-only; see src/mcp.rs)
//!   monio --runtime-dir DIR batch FILE.json   (G11: one `batch.run`; FILE = {"request": [capabilities to ask for],
//!                                              "steps": [{"method", "params"}], "stopOnError", "maxSteps"};
//!                                              exit 1 when any step failed)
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
        "usage: monio --runtime-dir DIR [--token-env NAME] <mcp [--http [PORT]] [--tools a,b]|status|permissions [capability]|targets|batch FILE.json|read <index|target-id> [--out FILE] [--count N] [--timeout-ms MS]>"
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
    let Some(dir) = dir else { usage() };
    let Some(cmd) = rest.first().cloned() else {
        usage()
    };
    #[cfg(feature = "mcp")]
    if cmd == "mcp" && token_env.is_some() {
        fail("--token-env", "mcp connects with the token file only");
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
