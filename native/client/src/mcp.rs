//! Native MCP server for a running `monio-host`: `monio mcp --runtime-dir DIR [--http [PORT]]`.
//! No JavaScript runtime, no async runtime: JSON-RPC 2.0 on stdio (newline-delimited) or on loopback HTTP.
//! Read-only by construction: the only tools are `monio_list_targets` and `monio_read_frame`. There is no input
//! injection, camera, microphone, recording or OBS tool here, and the session only asks for the read-only
//! capabilities; whatever the host refuses stays refused. The HTTP transport binds 127.0.0.1, requires a random
//! bearer token (printed once on stderr), refuses any request that carries an `Origin` header or a wrong `Host`
//! (browser pages and DNS rebinding), and caps the body at 1 MiB.
use crate::Client;
use monio_native_core::protocol::{TargetRef, b64};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

const MAX_BODY: usize = 1 << 20;

pub struct Server {
    dir: PathBuf,
    client: Mutex<Option<Client>>,
}

fn tools() -> Value {
    json!([
        {"name":"monio_list_targets","description":"List the windows this monio host has approved for reading.",
         "inputSchema":{"type":"object","properties":{},"additionalProperties":false}},
        {"name":"monio_read_frame","description":"Read one current frame of an approved window. Returns an image.",
         "inputSchema":{"type":"object","properties":{"target":{"type":"string","description":"target id from monio_list_targets"}},
                        "required":["target"],"additionalProperties":false}}
    ])
}

fn text(s: String, is_error: bool) -> Value {
    json!({"content":[{"type":"text","text":s}],"isError":is_error})
}

impl Server {
    pub fn new(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            client: Mutex::new(None),
        }
    }

    fn with_client<T>(
        &self,
        f: impl FnOnce(&mut Client) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut g = self.client.lock().map_err(|_| "poisoned".to_string())?;
        if g.is_none() {
            let mut c = Client::connect(&self.dir, "monio-mcp").map_err(|e| e.to_string())?;
            c.open_session().map_err(|e| e.to_string())?;
            *g = Some(c);
        }
        let r = f(g.as_mut().unwrap());
        if r.is_err() {
            *g = None; // reconnect (and re-check grants) next time
        }
        r
    }

    fn call_tool(&self, name: &str, args: &Value) -> Value {
        match name {
            "monio_list_targets" => {
                match self.with_client(|c| c.targets().map_err(|e| e.to_string())) {
                    Ok(t) => text(serde_json::to_string(&t).unwrap_or_default(), false),
                    Err(e) => text(e, true),
                }
            }
            "monio_read_frame" => {
                let Some(target) = args["target"].as_str() else {
                    return text("target is required".into(), true);
                };
                let r = self.with_client(|c| {
                    let t = TargetRef(target.to_string());
                    c.pick(&t).map_err(|e| e.to_string())?;
                    let sub = c.subscribe(&t, 5).map_err(|e| e.to_string())?;
                    c.next_frame(&sub, 3000).map_err(|e| e.to_string())
                });
                match r {
                    Ok((m, bytes)) => {
                        let mime = if m.format.starts_with("image/") {
                            m.format.clone()
                        } else {
                            "application/octet-stream".into()
                        };
                        json!({"content":[
                            {"type":"image","data":b64(&bytes),"mimeType":mime},
                            {"type":"text","text":format!("{}x{} {} seq={}", m.pixel_size[0], m.pixel_size[1], m.format, m.seq)}]})
                    }
                    Err(e) => text(e, true),
                }
            }
            other => text(format!("unknown tool {other}"), true),
        }
    }

    /// One JSON-RPC message in, at most one out (notifications get none).
    pub fn handle(&self, m: &Value) -> Option<Value> {
        let id = m.get("id")?.clone();
        let ok = |r: Value| Some(json!({"jsonrpc":"2.0","id":id,"result":r}));
        let err = |c: i64, s: String| {
            Some(json!({"jsonrpc":"2.0","id":id,"error":{"code":c,"message":s}}))
        };
        match m["method"].as_str().unwrap_or("") {
            "initialize" => ok(json!({
                "protocolVersion": m["params"]["protocolVersion"].as_str().unwrap_or("2025-06-18"),
                "capabilities": {"tools": {}},
                "serverInfo": {"name":"monio-mcp","version": env!("CARGO_PKG_VERSION")}})),
            "ping" => ok(json!({})),
            "tools/list" => ok(json!({"tools": tools()})),
            "tools/call" => ok(self.call_tool(
                m["params"]["name"].as_str().unwrap_or(""),
                &m["params"]["arguments"],
            )),
            other => err(-32601, format!("method not found: {other}")),
        }
    }

    pub fn serve_stdio(&self) {
        let out = std::io::stdout();
        for line in std::io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if line.trim().is_empty() {
                continue;
            }
            let reply = match serde_json::from_str::<Value>(&line) {
                Ok(m) => self.handle(&m),
                Err(_) => Some(
                    json!({"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"parse error"}}),
                ),
            };
            if let Some(r) = reply {
                let mut o = out.lock();
                let _ = writeln!(o, "{r}");
                let _ = o.flush();
            }
        }
    }

    /// Serves `POST /mcp` on 127.0.0.1. Returns only on a listener error.
    pub fn serve_http(&self, port: u16) -> std::io::Result<()> {
        let l = TcpListener::bind(("127.0.0.1", port))?;
        let port = l.local_addr()?.port();
        let token = random_token()?;
        eprintln!("monio-mcp http ready url=http://127.0.0.1:{port}/mcp token={token}");
        for s in l.incoming().flatten() {
            let _ = s.set_read_timeout(Some(std::time::Duration::from_secs(5)));
            let _ = self.http_one(s, port, &token);
        }
        Ok(())
    }

    fn http_one(&self, s: TcpStream, port: u16, token: &str) -> std::io::Result<()> {
        let mut w = s.try_clone()?;
        let mut r = BufReader::new(s);
        let mut start = String::new();
        r.read_line(&mut start)?;
        let (mut host, mut origin, mut auth, mut len) =
            (None::<String>, false, String::new(), 0usize);
        loop {
            let mut h = String::new();
            if r.read_line(&mut h)? == 0 || h == "\r\n" || h == "\n" {
                break;
            }
            let Some((k, v)) = h.split_once(':') else {
                continue;
            };
            let v = v.trim().to_string();
            match k.to_ascii_lowercase().as_str() {
                "host" => host = Some(v),
                "origin" => origin = true,
                "authorization" => auth = v,
                "content-length" => len = v.parse().unwrap_or(usize::MAX),
                _ => {}
            }
        }
        let reply = |w: &mut TcpStream, code: u16, reason: &str, ctype: &str, body: &str| {
            write!(
                w,
                "HTTP/1.1 {code} {reason}\r\nContent-Type: {ctype}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
        };
        if origin {
            return reply(&mut w, 403, "Forbidden", "text/plain", "origin not allowed");
        }
        let ok_host = host.as_deref() == Some(&format!("127.0.0.1:{port}"))
            || host.as_deref() == Some(&format!("localhost:{port}"));
        if !ok_host {
            return reply(&mut w, 403, "Forbidden", "text/plain", "bad host");
        }
        if !ct_eq(auth.as_bytes(), format!("Bearer {token}").as_bytes()) {
            return reply(&mut w, 401, "Unauthorized", "text/plain", "unauthorized");
        }
        if !start.starts_with("POST /mcp ") {
            return reply(&mut w, 404, "Not Found", "text/plain", "POST /mcp only");
        }
        if len > MAX_BODY {
            return reply(&mut w, 413, "Payload Too Large", "text/plain", "too large");
        }
        let mut body = vec![0u8; len];
        r.read_exact(&mut body)?;
        let Ok(m) = serde_json::from_slice::<Value>(&body) else {
            return reply(&mut w, 400, "Bad Request", "text/plain", "parse error");
        };
        match self.handle(&m) {
            Some(v) => reply(&mut w, 200, "OK", "application/json", &v.to_string()),
            None => reply(&mut w, 202, "Accepted", "text/plain", ""),
        }
    }
}

/// Constant-time byte comparison (the token is a secret).
fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

fn random_token() -> std::io::Result<String> {
    let mut b = [0u8; 32];
    std::fs::File::open("/dev/urandom")?.read_exact(&mut b)?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}
