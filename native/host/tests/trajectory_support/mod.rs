//! Shared helpers for the `trajectory_*` tests (group `trajectory`, slice R7). In-process hosts use SIMULATED
//! providers only: synthetic capture sources, `SyntheticWindows`, `SyntheticUiTree::lab` (window A has a `Name`
//! text field and a secure `Password` field) and `SyntheticInput`.
#![allow(dead_code)]
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::RpcError;
use monio_native_core::input::SyntheticInput;
use monio_native_core::trajectory::Limits;
use monio_native_core::uitree::SyntheticUiTree;
use monio_native_core::window::SyntheticWindows;
use monio_native_host::{
    Approve, DesktopBackends, ExportPolicy, HostConfig, Retain, RunningHost, TrajectoryConfig,
    start_with,
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU32, AtomicUsize, Ordering};
use std::time::Duration;

/// Fresh scratch dir under `$TMPDIR` (short: the socket path must stay under 104 bytes).
pub fn scratch(tag: &str) -> PathBuf {
    static N: AtomicU32 = AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("tj-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

pub fn private_dir(p: &Path) {
    std::fs::create_dir_all(p).unwrap();
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700)).unwrap();
}

pub const ALL: &[&str] = &[
    "metadata.list",
    "target.select",
    "screen.read",
    "ui.read",
    "input.control",
    "window.list",
    "trajectory.record",
    "artifact.export",
];

pub struct Opts {
    pub grant: Vec<&'static str>,
    /// Configure the group at all (`DesktopBackends.trajectory`).
    pub configured: bool,
    /// Create `<base>/traj` 0700 and name it.
    pub dir: bool,
    /// Name this directory instead (not created).
    pub traj_dir: Option<PathBuf>,
    pub limits: Limits,
    pub retain: Retain,
    /// None: no policy installed (deny). Some(b): a policy answering b.
    pub policy: Option<bool>,
    /// Overrides `policy` with this hook.
    pub policy_fn: Option<ExportPolicy>,
    pub lease_ms: u64,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            grant: ALL.to_vec(),
            configured: true,
            dir: true,
            traj_dir: None,
            limits: Limits::default(),
            retain: Retain::Session,
            policy: Some(true),
            policy_fn: None,
            lease_ms: 0,
        }
    }
}

pub struct H {
    pub host: Option<RunningHost>,
    pub base: PathBuf,
    pub rt: PathBuf,
    pub dir: PathBuf,
    pub input: Arc<SyntheticInput>,
    /// How many times the export policy was asked.
    pub policy_calls: Arc<AtomicUsize>,
}

impl H {
    pub fn client(&self, name: &str) -> Client {
        Client::connect(&self.rt, name).unwrap()
    }
    pub fn shutdown(&mut self) {
        if let Some(h) = self.host.take() {
            h.shutdown();
        }
    }
    /// Names in the trajectory dir (sorted), `owner.lock` included.
    pub fn names(&self) -> Vec<String> {
        names(&self.dir)
    }
}

impl Drop for H {
    fn drop(&mut self) {
        self.shutdown();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

pub fn names(dir: &Path) -> Vec<String> {
    let mut v: Vec<String> = std::fs::read_dir(dir)
        .map(|rd| {
            rd.map(|e| e.unwrap().file_name().to_string_lossy().to_string())
                .collect()
        })
        .unwrap_or_default();
    v.sort();
    v
}

#[allow(clippy::needless_update)] // `..Default::default()` is needed when `record` is compiled in too
pub fn host(tag: &str, o: Opts) -> H {
    let base = scratch(tag);
    let rt = base.join("rt");
    let dir = o.traj_dir.clone().unwrap_or_else(|| base.join("traj"));
    if o.dir && o.traj_dir.is_none() {
        private_dir(&dir);
    }
    let input = Arc::new(SyntheticInput::lab());
    let policy_calls = Arc::new(AtomicUsize::new(0));
    let pc = policy_calls.clone();
    let policy: Option<ExportPolicy> = o.policy_fn.clone().or_else(|| {
        o.policy.map(|allow| {
            Arc::new(move |_: &monio_native_host::ExportRequest| {
                pc.fetch_add(1, Ordering::SeqCst);
                allow
            }) as ExportPolicy
        })
    });
    let cfg = TrajectoryConfig {
        dir: (o.dir || o.traj_dir.is_some()).then(|| dir.clone()),
        limits: o.limits,
        retain: o.retain,
        export_policy: policy,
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
            windows: Some(Arc::new(SyntheticWindows::lab())),
            ui: Some(Arc::new(SyntheticUiTree::lab())),
            input: Some(input.clone()),
            trajectory: o.configured.then_some(cfg),
            ..Default::default()
        },
    )
    .unwrap();
    H {
        host: Some(h),
        base,
        rt,
        dir,
        input,
        policy_calls,
    }
}

pub fn rpc_err(r: Result<Value, ClientError>) -> RpcError {
    match r {
        Err(ClientError::Rpc(e)) => e,
        other => panic!("expected an RPC error, got {other:?}"),
    }
}

pub fn open(c: &mut Client, caps: &[&str]) -> Value {
    c.call("session.open", json!({ "request": caps })).unwrap()
}

/// Session with every capability; picks window A (first target) and returns its target ref.
pub fn ready(c: &mut Client) -> String {
    ready_with(c, ALL)
}

pub fn ready_with(c: &mut Client, caps: &[&str]) -> String {
    open(c, caps);
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("targets.pick", json!({ "target": t })).unwrap();
    t
}

pub fn start(c: &mut Client, p: Value) -> String {
    let r = c.call("trajectory.start", p).unwrap();
    assert_eq!(r["state"], "active", "{r}");
    r["trajId"].as_str().unwrap().to_string()
}

pub fn state(c: &mut Client, id: &str) -> Value {
    c.call("trajectory.state", json!({ "trajId": id })).unwrap()["trajectory"].clone()
}

/// Snapshot of window `t`; returns (result, element token of the element labelled `label`).
pub fn snap_token(c: &mut Client, t: &str, label: &str) -> String {
    let s = c.call("ui.snapshot", json!({ "target": t })).unwrap();
    s["elements"]
        .as_array()
        .unwrap()
        .iter()
        .find(|e| e["label"] == label)
        .unwrap_or_else(|| panic!("no element {label}: {s}"))["elementToken"]
        .as_str()
        .unwrap()
        .to_string()
}

/// Subscribe to `t` and wait until a frame exists (screenshots come from the latest frame).
pub fn subscribe_and_wait(c: &mut Client, t: &str) -> String {
    let sub = c.call("capture.subscribe", json!({ "target": t })).unwrap()["subscription"]
        .as_str()
        .unwrap()
        .to_string();
    // capture.next is not a turn method, so waiting here never adds turns.
    eventually("a first frame", || {
        c.call(
            "capture.next",
            json!({ "subscription": sub, "timeoutMs": 50 }),
        )
        .is_ok()
    });
    sub
}

/// Bounded wait for a condition the host reaches on its own threads.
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

/// Every file under `dir`, recursively.
pub fn files(dir: &Path) -> Vec<PathBuf> {
    let mut out = vec![];
    let mut stack = vec![dir.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap() {
            let p = e.unwrap().path();
            if p.is_dir() {
                stack.push(p);
            } else {
                out.push(p);
            }
        }
    }
    out.sort();
    out
}

/// True when any file under `dir` contains `needle` (bytes).
pub fn folder_contains(dir: &Path, needle: &str) -> bool {
    files(dir).iter().any(|f| {
        let b = std::fs::read(f).unwrap();
        b.windows(needle.len()).any(|w| w == needle.as_bytes())
    })
}

pub fn group<'a>(d: &'a Value, id: &str) -> &'a Value {
    d["groups"]
        .as_array()
        .unwrap()
        .iter()
        .find(|g| g["id"] == id)
        .unwrap()
}

pub fn action(dir: &Path, n: u64) -> Value {
    let p = dir.join(format!("turn-{n:04}")).join("action.json");
    serde_json::from_slice(&std::fs::read(&p).unwrap_or_else(|e| panic!("{p:?}: {e}"))).unwrap()
}

pub fn manifest(dir: &Path) -> monio_native_core::trajectory::Manifest {
    monio_native_core::trajectory::Manifest::decode(
        &std::fs::read_to_string(dir.join("trajectory.json")).unwrap(),
    )
    .unwrap()
}
