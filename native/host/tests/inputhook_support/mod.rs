//! Shared helpers for the `inputhook_*` tests (G14). In-process hosts use core's SIMULATED `SyntheticInputHook` and
//! `SyntheticInputInject` (linked, so injected events come back to the hook tagged `synthetic`), a scriptable
//! indicator and a `FakeHookClock`. Nothing here touches the real OS hook.
#![allow(dead_code)]
use monio_native_client::{Client, ClientError};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::RpcError;
use monio_native_core::inputhook::{
    FakeHookClock, HookPolicy, InputHookProvider, InputInjectProvider, RawEvent,
    SyntheticInputHook, SyntheticInputInject, parse_policy,
};
use monio_native_host::{
    Approve, DesktopBackends, HookIndicator, HookIndicatorEvent, HostConfig, InputHookConfig,
    RunningHost, start_with,
};
use serde_json::{Value, json};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

pub const POLICY: &str = r#"{"classes":["pointer-move","button","wheel","key"],"keys":"none","rate":1000,
  "maxDurationSeconds":60,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc","allowGrab":true,
  "heartbeatSeconds":5,"bufferEvents":64,"inject":{"ratePerSecond":20,"maxPerSession":30}}"#;

pub const ALL_CAPS: &[&str] = &[
    "metadata.list",
    "target.select",
    "input.hook.listen",
    "input.hook.listen.keys",
    "input.hook.grab",
    "input.inject",
    "input.inject.keys",
];

pub fn scratch(tag: &str) -> PathBuf {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, Ordering::SeqCst);
    let base = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()));
    let d = base.join(format!("ih-{}-{n}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

/// Test indicator: records shows; `fail_show` refuses to show; `dead` makes `alive()` false; `panic` panics.
#[derive(Default)]
pub struct TestIndicator {
    pub events: Mutex<Vec<HookIndicatorEvent>>,
    pub fail_show: AtomicBool,
    pub dead: AtomicBool,
    pub panic: AtomicBool,
}
impl HookIndicator for TestIndicator {
    fn show(&self, ev: HookIndicatorEvent) -> bool {
        if self.panic.load(Ordering::SeqCst) {
            panic!("indicator panics");
        }
        self.events.lock().unwrap().push(ev);
        !self.fail_show.load(Ordering::SeqCst)
    }
    fn alive(&self) -> bool {
        !self.dead.load(Ordering::SeqCst)
    }
}

pub struct Opts {
    pub grant: Vec<&'static str>,
    pub policy: Option<String>,
    pub indicator: bool,
    pub lease_ms: u64,
    /// Replace the hook provider (e.g. `UnimplementedPlatform`).
    pub hook: Option<Arc<dyn InputHookProvider>>,
    pub inject: Option<Arc<dyn InputInjectProvider>>,
    /// Embedder-built policy (bypasses the parser).
    pub policy_obj: Option<HookPolicy>,
}
impl Default for Opts {
    fn default() -> Self {
        Self {
            grant: ALL_CAPS.to_vec(),
            policy: Some(POLICY.into()),
            indicator: true,
            lease_ms: 0,
            hook: None,
            inject: None,
            policy_obj: None,
        }
    }
}

pub struct H {
    pub host: Option<RunningHost>,
    pub base: PathBuf,
    pub rt: PathBuf,
    pub hook: Arc<SyntheticInputHook>,
    pub inject: Arc<SyntheticInputInject>,
    pub ind: Arc<TestIndicator>,
    pub clock: FakeHookClock,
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
}
impl Drop for H {
    fn drop(&mut self) {
        self.shutdown();
        let _ = std::fs::remove_dir_all(&self.base);
    }
}

#[allow(clippy::needless_update)] // all DesktopBackends fields may be cfg-ed out
pub fn host(tag: &str, o: Opts) -> H {
    let base = scratch(tag);
    let rt = base.join("rt");
    let hook = Arc::new(SyntheticInputHook::default());
    let inject = Arc::new(SyntheticInputInject::new(Some(hook.clone())));
    let ind = Arc::new(TestIndicator::default());
    let clock = FakeHookClock::default();
    clock.advance(1_000_000);
    let policy = o
        .policy_obj
        .or_else(|| o.policy.as_deref().map(|p| parse_policy(p).unwrap()))
        .map(Arc::new);
    let cfg = InputHookConfig {
        policy,
        hook: Some(
            o.hook
                .unwrap_or_else(|| hook.clone() as Arc<dyn InputHookProvider>),
        ),
        inject: Some(
            o.inject
                .unwrap_or_else(|| inject.clone() as Arc<dyn InputInjectProvider>),
        ),
        indicator: o.indicator.then(|| ind.clone() as Arc<dyn HookIndicator>),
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
            input_hook: Some(cfg),
            ..Default::default()
        },
    )
    .unwrap();
    H {
        host: Some(h),
        base,
        rt,
        hook,
        inject,
        ind,
        clock,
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

/// Session with every hook/inject capability and the first synthetic target approved; returns the target.
pub fn ready(c: &mut Client, caps: &[&str]) -> String {
    open(c, caps);
    let t = c.call("targets.list", json!({})).unwrap()["targets"][0]["target"]
        .as_str()
        .unwrap()
        .to_string();
    c.call("targets.pick", json!({ "target": t })).unwrap();
    t
}

pub fn wait_until(what: &str, f: impl Fn() -> bool) {
    let end = Instant::now() + Duration::from_secs(5);
    while !f() {
        assert!(Instant::now() < end, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// All events delivered so far (drains).
pub fn poll(c: &mut Client) -> Value {
    c.call("inputhook.poll", json!({"max": 1024})).unwrap()
}

pub fn esc_chord_down() -> RawEvent {
    use monio_native_core::inputhook::*;
    RawEvent::key(
        "keyDown",
        "Escape",
        None,
        MOD_CTRL | MOD_ALT | MOD_CMD,
        Provenance::Unknown,
    )
}
