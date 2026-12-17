//! Native MCP server (`monio mcp`) against a synthetic host (SIMULATED provider): stdio and loopback HTTP.
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::process::{Child, Command, Stdio};

fn start_host() -> (Child, std::path::PathBuf, std::path::PathBuf) {
    let host_bin = std::path::PathBuf::from(env!("CARGO_BIN_EXE_monio-host"));
    let cli = host_bin.with_file_name("monio");
    assert!(cli.exists(), "monio not built next to monio-host: {cli:?}");
    let dir = std::path::PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("mcp-{}-{}", std::process::id(), rand_suffix()));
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
        .spawn()
        .unwrap();
    let mut r = BufReader::new(host.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(
            r.read_line(&mut line).unwrap() > 0,
            "host exited before ready"
        );
    }
    std::mem::forget(r);
    (host, cli, rt)
}
fn rand_suffix() -> u128 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos()
}

#[test]
fn mcp_stdio_lists_reads_and_refuses() {
    let (mut host, cli, rt) = start_host();
    let mut mcp = Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut stdin = mcp.stdin.take().unwrap();
    let mut out = BufReader::new(mcp.stdout.take().unwrap());
    let mut id = 0;
    let mut rpc = |method: &str, params: Value| -> Value {
        id += 1;
        writeln!(
            stdin,
            "{}",
            json!({"jsonrpc":"2.0","id":id,"method":method,"params":params})
        )
        .unwrap();
        let mut l = String::new();
        out.read_line(&mut l).unwrap();
        serde_json::from_str(&l).unwrap()
    };
    assert_eq!(
        rpc("initialize", json!({"protocolVersion":"2025-06-18"}))["result"]["serverInfo"]["name"],
        "monio-mcp"
    );
    let names: Vec<String> = rpc("tools/list", json!({}))["result"]["tools"]
        .as_array()
        .unwrap()
        .iter()
        .map(|t| t["name"].as_str().unwrap().to_string())
        .collect();
    assert_eq!(
        names,
        ["monio_list_targets", "monio_read_frame"],
        "no write/camera/mic/OBS tools exist"
    );
    let t = rpc(
        "tools/call",
        json!({"name":"monio_list_targets","arguments":{}}),
    );
    let targets: Vec<Value> =
        serde_json::from_str(t["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(targets.len(), 3);
    let r = rpc(
        "tools/call",
        json!({"name":"monio_read_frame","arguments":{"target":targets[0]["target"]}}),
    );
    assert_eq!(r["result"]["content"][0]["type"], "image");
    let bytes =
        monio_native_core::protocol::unb64(r["result"]["content"][0]["data"].as_str().unwrap())
            .unwrap();
    assert!(
        String::from_utf8_lossy(&bytes).contains("SRC-"),
        "frame carries a synthetic marker"
    );
    assert_eq!(
        rpc(
            "tools/call",
            json!({"name":"monio_read_frame","arguments":{"target":"nope"}})
        )["result"]["isError"],
        true
    );
    assert_eq!(
        rpc("tools/call", json!({"name":"type_text","arguments":{}}))["result"]["isError"],
        true
    );
    assert_eq!(rpc("no/such", json!({}))["error"]["code"], -32601);
    drop(stdin);
    let _ = mcp.wait();
    let _ = host.kill();
    let _ = host.wait();
}

fn http(port: u16, headers: &[(&str, &str)], body: &str) -> (u16, String) {
    let mut s = TcpStream::connect(("127.0.0.1", port)).unwrap();
    let mut req = format!("POST /mcp HTTP/1.1\r\nContent-Length: {}\r\n", body.len());
    for (k, v) in headers {
        req.push_str(&format!("{k}: {v}\r\n"));
    }
    req.push_str("\r\n");
    req.push_str(body);
    s.write_all(req.as_bytes()).unwrap();
    let mut resp = String::new();
    s.read_to_string(&mut resp).unwrap();
    let code = resp.split(' ').nth(1).unwrap().parse().unwrap();
    (
        code,
        resp.split("\r\n\r\n").nth(1).unwrap_or("").to_string(),
    )
}

#[test]
fn mcp_http_needs_token_and_refuses_browsers() {
    let (mut host, cli, rt) = start_host();
    let mut mcp = Command::new(&cli)
        .args(["--runtime-dir", rt.to_str().unwrap(), "mcp", "--http"])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut e = BufReader::new(mcp.stderr.take().unwrap());
    let mut ready = String::new();
    e.read_line(&mut ready).unwrap();
    let url = ready
        .split("url=")
        .nth(1)
        .unwrap()
        .split_whitespace()
        .next()
        .unwrap()
        .to_string();
    let token = ready.split("token=").nth(1).unwrap().trim().to_string();
    let port: u16 = url
        .rsplit(':')
        .next()
        .unwrap()
        .trim_end_matches("/mcp")
        .parse()
        .unwrap();
    let hostv = format!("127.0.0.1:{port}");
    let call = json!({"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"monio_list_targets","arguments":{}}}).to_string();
    let bearer = format!("Bearer {token}");
    assert_eq!(http(port, &[("Host", &hostv)], &call).0, 401, "no token");
    assert_eq!(
        http(
            port,
            &[("Host", &hostv), ("Authorization", "Bearer wrong")],
            &call
        )
        .0,
        401,
        "wrong token"
    );
    assert_eq!(
        http(
            port,
            &[
                ("Host", &hostv),
                ("Authorization", &bearer),
                ("Origin", "https://evil.example")
            ],
            &call
        )
        .0,
        403,
        "browser origin"
    );
    assert_eq!(
        http(
            port,
            &[("Host", "evil.example"), ("Authorization", &bearer)],
            &call
        )
        .0,
        403,
        "bad host"
    );
    let (code, body) = http(port, &[("Host", &hostv), ("Authorization", &bearer)], &call);
    assert_eq!(code, 200);
    let v: Value = serde_json::from_str(&body).unwrap();
    let targets: Vec<Value> =
        serde_json::from_str(v["result"]["content"][0]["text"].as_str().unwrap()).unwrap();
    assert_eq!(targets.len(), 3);
    let note = json!({"jsonrpc":"2.0","method":"notifications/initialized"}).to_string();
    assert_eq!(
        http(port, &[("Host", &hostv), ("Authorization", &bearer)], &note).0,
        202
    );
    let _ = mcp.kill();
    let _ = mcp.wait();
    let _ = host.kill();
    let _ = host.wait();
}
