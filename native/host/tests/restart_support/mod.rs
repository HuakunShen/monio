//! Shared helpers for the `restart_*` tests: REAL `monio-host` children (SIMULATED provider, `--synthetic`) started
//! one after another on the SAME runtime dir, and a raw JSON-RPC client that can say any version.
#![allow(dead_code)]
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::protocol::proof;
use monio_native_core::wire;
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

pub fn scratch(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("rst-{tag}-{}-{n}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// One real host child. Killed (SIGKILL) and reaped on drop, so a failing test leaks no process.
pub struct Host {
    pub child: Child,
    pub rt: PathBuf,
}

impl Host {
    pub fn pid(&self) -> i32 {
        self.child.id() as i32
    }
    /// SIGKILL and reap (what `HostHandle::restart` does to the old child).
    pub fn kill9(mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

/// Starts `monio-host --runtime-dir <rt> --synthetic --approve all --grant <grant> <extra..>` and waits for "ready".
pub fn spawn_host(rt: &Path, grant: &str, extra: &[&str]) -> Host {
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", "all", "--grant", grant])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    // Keep draining stderr so the host never blocks on a full pipe.
    std::thread::spawn(move || {
        let mut sink = String::new();
        while r.read_line(&mut sink).unwrap_or(0) > 0 {
            sink.clear();
        }
    });
    Host {
        child,
        rt: rt.to_path_buf(),
    }
}

/// Raw JSON-RPC connection (challenge handshake) that declares any `major.minor` at hello.
pub struct Raw {
    pub s: UnixStream,
    next: u64,
    pub hello: Value,
}

impl Raw {
    /// Connects and says hello; returns the hello reply (result or error object) in `hello`.
    pub fn hello(rt: &Path, major: u32, minor: u32, extra: Value) -> Raw {
        let token = std::fs::read_to_string(rt.join("host.token")).unwrap();
        let s = UnixStream::connect(rt.join("host.sock")).unwrap();
        s.set_read_timeout(Some(std::time::Duration::from_secs(10)))
            .unwrap();
        let mut r = Raw {
            s,
            next: 1,
            hello: Value::Null,
        };
        let sn = r.call("host.challenge", json!({}))["result"]["serverNonce"]
            .as_str()
            .unwrap()
            .to_string();
        let cn = "c0ffee";
        let mut p = json!({"major": major, "minor": minor, "clientName": "raw", "clientNonce": cn,
            "proof": proof(&token, "client", &[&sn, cn, "raw"])});
        for (k, v) in extra.as_object().unwrap() {
            p[k] = v.clone();
        }
        r.hello = r.call("host.hello", p);
        r
    }
    /// The full JSON-RPC reply (`result` or `error`); `Value::Null` when the host closed the connection.
    pub fn call(&mut self, method: &str, params: Value) -> Value {
        let id = self.next.to_string();
        self.next += 1;
        let body = json!({"jsonrpc":"2.0","id":id,"method":method,"params":params});
        if wire::write_frame(&mut self.s, &serde_json::to_vec(&body).unwrap()).is_err() {
            return Value::Null;
        }
        match wire::read_frame(&mut self.s) {
            Ok(Some(f)) => serde_json::from_slice(&f).unwrap(),
            _ => Value::Null,
        }
    }
    pub fn ok(&mut self, method: &str, params: Value) -> Value {
        let v = self.call(method, params);
        assert!(v.get("result").is_some(), "{method}: {v}");
        v["result"].clone()
    }
    pub fn err(&mut self, method: &str, params: Value) -> RpcError {
        let v = self.call(method, params);
        rpc(&v).unwrap_or_else(|| panic!("{method}: expected an error, got {v}"))
    }
}

pub fn rpc(reply: &Value) -> Option<RpcError> {
    serde_json::from_value(reply.get("error")?["data"].clone()).ok()
}

/// Asserts the typed `stopped` + `hostRestarted` refusal.
pub fn assert_restarted(e: &RpcError) {
    assert_eq!(
        (e.code, e.reason.as_deref()),
        (ErrorCode::Stopped, Some("hostRestarted")),
        "{e:?}"
    );
    assert!(!e.retryable, "a restart refusal is not retryable");
}

/// `pid` is alive and not a zombie.
pub fn alive(pid: i32) -> bool {
    let out = Command::new("ps")
        .args(["-o", "stat=", "-p", &pid.to_string()])
        .output()
        .unwrap();
    let s = String::from_utf8_lossy(&out.stdout).trim().to_string();
    !s.is_empty() && !s.starts_with('Z')
}
