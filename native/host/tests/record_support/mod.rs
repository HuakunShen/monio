//! Shared helpers for the `record_*` tests (group `record`, slice R2). In-process hosts use core's SIMULATED
//! `SyntheticRecorder` with an injected `FakeClock` shared by host and recorder, so pause arithmetic is exact.
#![allow(dead_code)]
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::RpcError;
use monio_native_core::record::{
    FakeClock, IndicatorEvent, IndicatorHook, RecordLimits, SyntheticRecorder,
};
use monio_native_host::{
    Approve, DesktopBackends, HostConfig, RecordConfig, RunningHost, SharedRecorder, start_with,
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

/// Fresh scratch dir under `$TMPDIR` (short: the socket path must stay under 104 bytes).
pub fn scratch(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("rec-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn private_dir(p: &Path) {
    std::fs::create_dir_all(p).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
}

pub struct Opts {
    pub grant: Vec<&'static str>,
    pub provider: bool,
    pub dir: bool,
    pub indicator: bool,
    pub lease_ms: u64,
    pub limits: RecordLimits,
    /// Use this recordings dir instead of `<base>/recs` (created 0700 when `dir` is true).
    pub rec_dir: Option<PathBuf>,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            grant: vec!["screen.read", "screen.record", "audio.system"],
            provider: true,
            dir: true,
            indicator: true,
            lease_ms: 0,
            limits: RecordLimits {
                max_duration_s: 600,
                max_bytes: 1 << 30,
                min_free_bytes: 1,
                max_concurrent: 1,
            },
            rec_dir: None,
        }
    }
}

pub struct H {
    pub host: Option<RunningHost>,
    pub base: PathBuf,
    pub rt: PathBuf,
    pub rec: PathBuf,
    pub clock: FakeClock,
    pub synth: Arc<Mutex<SyntheticRecorder>>,
    pub events: Arc<Mutex<Vec<IndicatorEvent>>>,
    /// Test hook: when set, the indicator panics (fail-closed path).
    pub panic_indicator: Arc<AtomicBool>,
}

impl H {
    pub fn client(&self, name: &str) -> Client {
        Client::connect(&self.rt, name).unwrap()
    }
    pub fn events(&self) -> Vec<IndicatorEvent> {
        self.events.lock().unwrap().clone()
    }
    pub fn shutdown(&mut self) {
        if let Some(h) = self.host.take() {
            h.shutdown();
        }
    }
}

impl Drop for H {
    fn drop(&mut self) {
        self.shutdown();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

pub fn host(tag: &str, o: Opts) -> H {
    let base = scratch(tag);
    host_in(base, o)
}

pub fn host_in(base: PathBuf, o: Opts) -> H {
    let rt = base.join("rt");
    let rec = o.rec_dir.clone().unwrap_or_else(|| base.join("recs"));
    if o.dir && o.rec_dir.is_none() {
        private_dir(&rec);
    }
    let clock = FakeClock::default();
    let synth = Arc::new(Mutex::new(SyntheticRecorder::new(Arc::new(clock.clone()))));
    let events = Arc::new(Mutex::new(vec![]));
    let panic_indicator = Arc::new(AtomicBool::new(false));
    let (ev, pf) = (events.clone(), panic_indicator.clone());
    let hook: IndicatorHook = Arc::new(move |e| {
        if pf.load(Ordering::SeqCst) {
            panic!("test indicator failure");
        }
        ev.lock().unwrap().push(e);
    });
    let cfg = RecordConfig {
        dir: o.dir.then(|| rec.clone()),
        limits: o.limits,
        indicator: o.indicator.then_some(hook),
        detailed_indicator: None,
        provider: o.provider.then(|| synth.clone() as SharedRecorder),
        backend: None,
        provider_name: "synthetic",
        simulated: true,
        clock: Arc::new(clock.clone()),
    };
    let h = start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: o.grant.iter().map(|s| s.to_string()).collect(),
            token: None,
            preauth_ms: 0,
            lease_ms: o.lease_ms,
            session_policy: None,
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            record: Some(cfg),
            ..Default::default()
        },
    )
    .unwrap();
    H {
        host: Some(h),
        base,
        rt,
        rec,
        clock,
        synth,
        events,
        panic_indicator,
    }
}

pub fn rpc_err(r: Result<Value, ClientError>) -> RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

/// Open a session asking for `caps` and return the session.open result.
pub fn open(c: &mut Client, caps: &[&str]) -> Value {
    c.call("session.open", json!({ "request": caps })).unwrap()
}

/// Session with metadata/target/screen.record, first synthetic target picked; returns that target.
pub fn ready(c: &mut Client) -> String {
    let r = open(
        c,
        &[
            "metadata.list",
            "target.select",
            "screen.record",
            "audio.system",
        ],
    );
    assert!(
        r["granted"]
            .as_array()
            .unwrap()
            .contains(&json!("screen.record")),
        "{r}"
    );
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("targets.pick", json!({ "target": t })).unwrap();
    t
}

pub fn start_rec(c: &mut Client, target: &str) -> String {
    let r = c.call("record.start", json!({ "target": target })).unwrap();
    assert_eq!(r["state"], "recording", "{r}");
    r["recordingId"].as_str().unwrap().to_string()
}

pub fn state(c: &mut Client, id: &str) -> Value {
    c.call("record.state", json!({ "recordingId": id }))
        .unwrap()
}

pub fn manifest(dir: &Path) -> monio_record_manifest::Manifest {
    let s = std::fs::read_to_string(dir.join("manifest.json")).unwrap();
    monio_record_manifest::Manifest::decode(&s).unwrap()
}

pub fn raw_manifest(dir: &Path) -> Value {
    serde_json::from_slice(&std::fs::read(dir.join("manifest.json")).unwrap()).unwrap()
}

/// Entries of the recordings dir by extension (`rec`, `partial`).
pub fn entries(dir: &Path, ext: &str) -> Vec<PathBuf> {
    let mut v: Vec<PathBuf> = std::fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().path())
        .filter(|p| p.extension().is_some_and(|x| x == ext))
        .collect();
    v.sort();
    v
}

/// Bounded wait for a condition the host reaches on its own threads (reaper, disconnect handling).
pub fn eventually(what: &str, mut f: impl FnMut() -> bool) {
    let end = std::time::Instant::now() + Duration::from_secs(10);
    while std::time::Instant::now() < end {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    panic!("timed out waiting for: {what}");
}

pub fn group<'a>(d: &'a Value, id: &str) -> &'a Value {
    d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap()
}
