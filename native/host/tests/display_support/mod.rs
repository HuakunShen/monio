//! Shared by the `display_*` tests: a real `monio-host --synthetic` child (SIMULATED providers) with the group on.
#![allow(clippy::result_large_err)]
#![allow(dead_code)]
#[path = "../hostguard/mod.rs"]
mod hostguard;
pub use hostguard::*;
use monio_native_client::{Client, ClientError};
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Command, Stdio};

pub const CAP: &str = "screen.display.read";

pub fn scratch(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
    #[cfg(unix)]
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    #[cfg(not(unix))]
    let base = std::env::temp_dir();
    let d = base.join(format!("dsp-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub struct Host {
    pub child: HostChild,
    pub rt: PathBuf,
    pub base: PathBuf,
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

pub fn host_with(tag: &str, approve: &str, grant: &str, extra: &[&str]) -> Host {
    let base = scratch(tag);
    let rt = base.join("rt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args(["--runtime-dir", rt.to_str().unwrap(), "--synthetic"])
        .args(["--approve", approve, "--grant", grant])
        .args(extra)
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let mut r = BufReader::new(child.stderr.take().unwrap());
    let mut line = String::new();
    while !line.contains("ready") {
        line.clear();
        assert!(r.read_line(&mut line).unwrap() > 0, "host exited early");
    }
    std::thread::spawn(move || {
        let mut s = String::new();
        while r.read_line(&mut s).unwrap_or(0) > 0 {
            s.clear();
        }
    });
    Host { child, rt, base }
}

/// Approve-all host that grants the display capability.
pub fn host() -> Host {
    host_with("h", "all", CAP, &[])
}

pub fn session(h: &Host) -> Client {
    let mut c = Client::connect(&h.rt, "display-test").unwrap();
    c.open_session_with(&["metadata.list", "target.select", CAP])
        .unwrap();
    c
}

pub fn err(r: Result<Value, ClientError>) -> RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

pub fn refusal(r: Result<Value, ClientError>, code: ErrorCode, reason: &str) {
    let e = err(r);
    assert_eq!((e.code, e.reason.as_deref()), (code, Some(reason)), "{e:?}");
}

pub fn region(x: i64, y: i64, w: i64, h: i64) -> Value {
    json!({"x": x, "y": y, "w": w, "h": h})
}

/// Pick then capture, returning the decoded `(w, h, rgb)` of a synthetic PNG.
pub fn shot(c: &mut Client, id: &str, region: Option<Value>) -> (Value, u32, u32, Vec<u8>) {
    c.call("display.pick", json!({"displayId": id})).unwrap();
    let mut p = json!({"displayId": id});
    if let Some(r) = region {
        p["region"] = r;
    }
    let v = c.call("display.capture", p).unwrap();
    let bytes = monio_native_core::protocol::unb64(v["dataB64"].as_str().unwrap()).unwrap();
    let (w, h, rgb) = monio_native_core::display::decode_stored_png(&bytes).expect("png");
    (v, w, h, rgb)
}

pub fn px(rgb: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 3) as usize;
    [rgb[i], rgb[i + 1], rgb[i + 2]]
}
