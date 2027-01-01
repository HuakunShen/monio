//! Security & correctness tests for Item 547 Batch 2 (`P1-2`):
//! - Dynamic per-target `TargetPolicy` precedence & panic fail-closed
//! - `--target-approval-cmd` strict JSON stdin/stdout contract, mutex flags, symlink/mode checks
//! - Batch refusal (`batch.run` & `batch.script` refuse consent-requiring picks with `notBatchable`)
//! - Post-Allow TOCTOU re-validation for window (`incarnation` + `app`, not `geometry_revision`),
//!   display (`layoutGeneration` + `pixel_size`), `launchApp` (canonical path), `focus`/`killApp` (pid)
//! - Shared `DialogGate` serialization (session + target never overlap)
//! - Overlay hiding (cursor + annotation) and host-wide `consentDialogActive` suspension + grace period
//! - Per-peer cooldown (cycling targets blocked), per-session rate cap, no cooldown on queue/busy refusals
#![cfg(unix)]
#![allow(clippy::result_large_err)]

use monio_native_client::Client;
use monio_native_core::capture::{Provider, RawFrame, Sink, SourceDesc, SyntheticProvider};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_host::approval::{target_command_policy_with, validate_approver_path};
use monio_native_host::{
    Approve, DesktopBackends, HostConfig, RunningHost, TargetApprovalSubject, TargetPolicy,
    start_with,
};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::time::{Duration, Instant};

fn scratch(tag: &str) -> PathBuf {
    let base = std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into());
    let d = PathBuf::from(base).join(format!(
        "tp-{tag}-{}-{}",
        std::process::id(),
        monio_native_core::protocol::random_hex(4)
    ));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_script(dir: &Path, name: &str, body: &str) -> PathBuf {
    let p = dir.join(name);
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}

fn start_host(
    dir: &Path,
    approve: Approve,
    caps: &[&str],
    session_policy: Option<monio_native_host::SessionPolicy>,
    target_policy: Option<TargetPolicy>,
    provider: Arc<dyn Provider>,
    desktop: DesktopBackends,
) -> RunningHost {
    start_with(
        HostConfig {
            runtime_dir: dir.join("rt"),
            approve,
            granted_capabilities: caps.iter().map(|s| s.to_string()).collect(),
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy,
            target_policy,
            require_challenge: false,
            peer_requirement: None,
        },
        provider,
        desktop,
    )
    .unwrap()
}

fn refused(r: Result<Value, monio_native_client::ClientError>) -> RpcError {
    match r {
        Err(monio_native_client::ClientError::Rpc(e)) => e,
        other => panic!("expected typed host refusal, got {other:?}"),
    }
}

#[derive(Clone)]
struct MutableWindowProvider {
    sources: Arc<Mutex<Vec<SourceDesc>>>,
}

impl MutableWindowProvider {
    fn new(sources: Vec<SourceDesc>) -> Self {
        Self {
            sources: Arc::new(Mutex::new(sources)),
        }
    }
}

impl Provider for MutableWindowProvider {
    fn name(&self) -> &'static str {
        "mutable-test"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    fn list(&self) -> Vec<SourceDesc> {
        self.sources.lock().unwrap().clone()
    }
    fn start(
        &self,
        _id: &str,
        _incarnation: u64,
        _sink: Sink,
    ) -> Result<Box<dyn std::any::Any + Send>, RpcError> {
        Ok(Box::new(()))
    }
}

fn make_source(id: &str, inc: u64, app: &str, title: &str, geom: u64) -> SourceDesc {
    SourceDesc {
        id: id.into(),
        incarnation: inc,
        app: app.into(),
        title: title.into(),
        size: [320, 240],
        geometry_revision: geom,
        pid: None,
        proc_start_time: None,
    }
}

#[test]
fn target_policy_precedence_and_panic_fail_closed() {
    let dir = scratch("prec");

    // 1. Approve::None + None target_policy denies with ConsentNeeded + showHostConsent.
    let h = start_host(
        &dir.join("h1"),
        Approve::None,
        &[],
        None,
        None,
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h1/rt"), "c1").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let t = c.call("targets.list", json!({})).unwrap();
    let t0 = t["targets"][0]["target"].as_str().unwrap().to_string();
    let e = refused(c.call("targets.pick", json!({ "target": t0 })));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    assert_eq!(e.next_action.as_deref(), Some("showHostConsent"));
    drop(c);
    h.shutdown();

    // 2. Approve::None + target_policy receives sanitized client_label + host peer info.
    let seen = Arc::new(Mutex::new(Vec::<(String, Option<i32>, String)>::new()));
    let seen_cb = seen.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        let app = match &req.subject {
            TargetApprovalSubject::Window { app, .. } => app.to_string(),
            _ => String::new(),
        };
        seen_cb
            .lock()
            .unwrap()
            .push((req.client_label.to_string(), req.peer.pid, app.clone()));
        app == "FixtureOne"
    });
    let h = start_host(
        &dir.join("h2"),
        Approve::None,
        &[],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h2/rt"), "agent\n\x07bot").unwrap();
    c.call(
        "session.open",
        json!({"purpose":"test","client":"agent\n\x07bot","request":["metadata.list","target.select"]}),
    )
    .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let ts = list["targets"].as_array().unwrap();
    let one = ts.iter().find(|x| x["app"] == "FixtureOne").unwrap()["target"]
        .as_str()
        .unwrap();
    let two = ts.iter().find(|x| x["app"] == "FixtureTwo").unwrap()["target"]
        .as_str()
        .unwrap();
    assert!(c.call("targets.pick", json!({ "target": one })).is_ok());
    let e = refused(c.call("targets.pick", json!({ "target": two })));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    let got = seen.lock().unwrap().clone();
    assert_eq!(got.len(), 2);
    assert_eq!(got[0].0, "agentbot"); // control chars stripped
    assert_eq!(got[0].1, Some(std::process::id() as i32));
    drop(c);
    h.shutdown();

    // 3. Approve::Apps NEVER widens via target_policy (even if policy always returns true).
    let called = Arc::new(AtomicUsize::new(0));
    let called_cb = called.clone();
    let allow_all_cb: TargetPolicy = Arc::new(move |_| {
        called_cb.fetch_add(1, Ordering::SeqCst);
        true
    });
    let h = start_host(
        &dir.join("h3"),
        Approve::Apps(vec!["FixtureOne".into()]),
        &[],
        None,
        Some(allow_all_cb),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h3/rt"), "c3").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let two = list["targets"]
        .as_array()
        .unwrap()
        .iter()
        .find(|x| x["app"] == "FixtureTwo")
        .unwrap()["target"]
        .as_str()
        .unwrap();
    let e = refused(c.call("targets.pick", json!({ "target": two })));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    assert_eq!(called.load(Ordering::SeqCst), 0);
    drop(c);
    h.shutdown();

    // 4. Panic inside target_policy fails closed.
    let panic_cb: TargetPolicy = Arc::new(|_| panic!("boom inside policy"));
    let h = start_host(
        &dir.join("h4"),
        Approve::None,
        &[],
        None,
        Some(panic_cb),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h4/rt"), "c4").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap();
    let e = refused(c.call("targets.pick", json!({ "target": t0 })));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    drop(c);
    h.shutdown();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn target_command_policy_strict_contract_cooldown_and_rate_cap() {
    let dir = scratch("cmd");
    let log = dir.join("stdin.log");
    let count = dir.join("count");
    std::fs::write(&count, "0").unwrap();
    // Script echoes valid strict JSON matching stdin nonce and targetKey.
    let ok_script = write_script(
        &dir,
        "ok.sh",
        &format!(
            r#"if [ "$1" != "--mode" ] || [ "$2" != "target" ]; then exit 2; fi
cat > "{}"
n=$(cat "{}")
echo $((n + 1)) > "{}"
python3 -c 'import json,sys; r=json.load(open(sys.argv[1])); print(json.dumps({{"allow":True,"nonce":r["nonce"],"targetKey":r["targetKey"]}}))' "{}""#,
            log.display(),
            count.display(),
            count.display(),
            log.display()
        ),
    );
    assert!(validate_approver_path(&ok_script).is_ok());

    let prov = MutableWindowProvider::new(vec![
        make_source("w0", 1, "App0", "T0", 1),
        make_source("w1", 1, "App1", "T1", 1),
        make_source("w2", 1, "App2", "T2", 1),
        make_source("w3", 1, "App3", "T3", 1),
        make_source("w4", 1, "App4", "T4", 1),
    ]);
    let h = start_host(
        &dir.join("h-ok"),
        Approve::None,
        &[],
        None,
        Some(target_command_policy_with(
            ok_script,
            Duration::from_secs(5),
            Duration::from_secs(30),
            4,
        )),
        Arc::new(prov),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h-ok/rt"), "cmd-client").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let ts: Vec<String> = list["targets"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x["target"].as_str().unwrap().to_string())
        .collect();
    // 4 distinct targets allowed within 1 min; re-picking an already approved target skips
    // re-prompting (P3-9); 5th distinct target hits per-session rate cap without spawning script.
    for t in &ts[..4] {
        assert!(c.call("targets.pick", json!({ "target": t })).is_ok());
    }
    assert!(c.call("targets.pick", json!({ "target": ts[0] })).is_ok());
    assert_eq!(std::fs::read_to_string(&count).unwrap().trim(), "4");
    let e5 = refused(c.call("targets.pick", json!({ "target": ts[4] })));
    assert_eq!(e5.code, ErrorCode::ConsentNeeded);
    assert_eq!(std::fs::read_to_string(&count).unwrap().trim(), "4");
    let req_json: Value = serde_json::from_str(&std::fs::read_to_string(&log).unwrap()).unwrap();
    assert_eq!(req_json["mode"], "target");
    assert_eq!(req_json["kind"], "window");
    assert_eq!(req_json["peerPid"], std::process::id() as i64);
    assert!(req_json["nonce"].as_str().is_some_and(|s| s.len() == 32));
    drop(c);
    h.shutdown();

    // Old approver outputting {"allow":["target"]} MUST fail closed (F8), and cycling targets
    // afterwards must hit the peer-level cooldown without spawning the script again (F7).
    let old_count = dir.join("old_count");
    std::fs::write(&old_count, "0").unwrap();
    let old_script = write_script(
        &dir,
        "old.sh",
        &format!(
            r#"n=$(cat "{}")
echo $((n + 1)) > "{}"
echo '{{"allow":["target"]}}'"#,
            old_count.display(),
            old_count.display()
        ),
    );
    let h = start_host(
        &dir.join("h-old"),
        Approve::None,
        &[],
        None,
        Some(target_command_policy_with(
            old_script,
            Duration::from_secs(5),
            Duration::from_secs(30),
            4,
        )),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("h-old/rt"), "old-client").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let ts = list["targets"].as_array().unwrap();
    let t0 = ts[0]["target"].as_str().unwrap();
    let t1 = ts[1]["target"].as_str().unwrap();
    assert_eq!(
        refused(c.call("targets.pick", json!({ "target": t0 }))).code,
        ErrorCode::ConsentNeeded
    );
    // Cycling to target t1 must hit peer cooldown -> script NOT invoked a second time.
    assert_eq!(
        refused(c.call("targets.pick", json!({ "target": t1 }))).code,
        ErrorCode::ConsentNeeded
    );
    assert_eq!(std::fs::read_to_string(&old_count).unwrap().trim(), "1");
    drop(c);
    h.shutdown();

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cli_target_approval_cmd_mutex_and_path_validation() {
    let dir = scratch("cli");
    let host_bin = env!("CARGO_BIN_EXE_monio-host");
    let good = write_script(&dir, "good.sh", "exit 1");
    let sym = dir.join("sym.sh");
    std::os::unix::fs::symlink(&good, &sym).unwrap();
    let bad_mode = write_script(&dir, "writable.sh", "exit 1");
    std::fs::set_permissions(&bad_mode, std::fs::Permissions::from_mode(0o777)).unwrap();

    let cases: Vec<(&str, Vec<String>)> = vec![
        (
            "mutex-all",
            vec![
                "--synthetic".into(),
                "--approve".into(),
                "all".into(),
                "--target-approval-cmd".into(),
                good.to_string_lossy().into(),
            ],
        ),
        (
            "mutex-apps",
            vec![
                "--synthetic".into(),
                "--approve".into(),
                "Safari".into(),
                "--target-approval-cmd".into(),
                good.to_string_lossy().into(),
            ],
        ),
        (
            "target-symlink",
            vec![
                "--synthetic".into(),
                "--target-approval-cmd".into(),
                sym.to_string_lossy().into(),
            ],
        ),
        (
            "target-writable",
            vec![
                "--synthetic".into(),
                "--target-approval-cmd".into(),
                bad_mode.to_string_lossy().into(),
            ],
        ),
        (
            "session-symlink",
            vec![
                "--synthetic".into(),
                "--approval-cmd".into(),
                sym.to_string_lossy().into(),
            ],
        ),
        (
            "session-writable",
            vec![
                "--synthetic".into(),
                "--approval-cmd".into(),
                bad_mode.to_string_lossy().into(),
            ],
        ),
        (
            "target-relative",
            vec![
                "--synthetic".into(),
                "--target-approval-cmd".into(),
                "relative.sh".into(),
            ],
        ),
    ];

    for (name, extra) in cases {
        let rt = dir.join(format!("rt-{name}"));
        let out = std::process::Command::new(host_bin)
            .arg("--runtime-dir")
            .arg(&rt)
            .args(&extra)
            .output()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(2),
            "case {name} expected exit 2, got {:?}: {}",
            out.status.code(),
            String::from_utf8_lossy(&out.stderr)
        );
    }

    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn batch_run_and_script_refuse_consent_requiring_picks() {
    let dir = scratch("batch");
    let called = Arc::new(AtomicUsize::new(0));
    let called_cb = called.clone();
    let pol: TargetPolicy = Arc::new(move |_| {
        called_cb.fetch_add(1, Ordering::SeqCst);
        true
    });
    let h = start_host(
        &dir,
        Approve::None,
        &[],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("rt"), "batch-c").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap();

    let br = c
        .call(
            "batch.run",
            json!({ "steps": [{ "method": "targets.pick", "params": { "target": t0 } }] }),
        )
        .unwrap();
    let step = &br["steps"][0];
    assert_eq!(step["ok"], false);
    assert_eq!(step["error"]["code"], "consentNeeded");
    assert_eq!(step["error"]["reason"], "notBatchable");

    let sr = c
        .call(
            "batch.script",
            json!({
                "steps": [{ "op": "call", "method": "targets.pick", "params": { "target": t0 } }]
            }),
        )
        .unwrap();
    let sstep = &sr["steps"][0];
    assert_eq!(sstep["ok"], false);
    assert_eq!(sstep["error"]["code"], "consentNeeded");
    assert_eq!(sstep["error"]["reason"], "notBatchable");
    assert_eq!(called.load(Ordering::SeqCst), 0);

    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn toctou_window_incarnation_and_geometry_revision_semantics() {
    let dir = scratch("toctou-win");
    let prov = MutableWindowProvider::new(vec![make_source("w1", 1, "Editor", "Doc", 1)]);
    let srcs = prov.sources.clone();
    let bump_inc = Arc::new(AtomicBool::new(false));
    let bump_inc_cb = bump_inc.clone();
    let pol: TargetPolicy = Arc::new(move |_| {
        let mut g = srcs.lock().unwrap();
        if bump_inc_cb.load(Ordering::SeqCst) {
            g[0].incarnation += 1;
        } else {
            g[0].geometry_revision += 99; // F22: geometry change alone MUST still succeed
        }
        true
    });
    let h = start_host(
        &dir,
        Approve::None,
        &[],
        None,
        Some(pol),
        Arc::new(prov),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("rt"), "toctou-c").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap().to_string();

    // Geometry revision changed during prompt -> still succeeds!
    assert!(c.call("targets.pick", json!({ "target": t0 })).is_ok());

    // Simulate a new incarnation (different TargetRef since Hub keys refs by incarnation) and
    // verify changing incarnation during prompt refuses with StaleTarget!
    let t0_b = {
        let mut c2 = Client::connect(&dir.join("rt"), "toctou-c2").unwrap();
        c2.open_session_with(&["metadata.list", "target.select"])
            .unwrap();
        let list2 = c2.call("targets.list", json!({})).unwrap();
        let t_ref = list2["targets"][0]["target"].as_str().unwrap().to_string();
        bump_inc.store(true, Ordering::SeqCst);
        let e = refused(c2.call("targets.pick", json!({ "target": t_ref })));
        assert_eq!(e.code, ErrorCode::StaleTarget);
        t_ref
    };
    let _ = t0_b;

    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "window")]
#[test]
fn toctou_launch_app_symlink_swap_is_refused() {
    let dir = scratch("toctou-launch");
    let app_a = dir.join("RealA.app");
    let app_b = dir.join("EvilB.app");
    let link = dir.join("Link.app");
    std::fs::create_dir_all(&app_a).unwrap();
    std::fs::create_dir_all(&app_b).unwrap();
    std::os::unix::fs::symlink(&app_a, &link).unwrap();

    let link_cb = link.clone();
    let app_b_cb = app_b.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        if let TargetApprovalSubject::AppLaunch {
            resolved_app_path, ..
        } = &req.subject
        {
            assert!(resolved_app_path.ends_with("RealA.app"));
            let _ = std::fs::remove_file(&link_cb);
            std::os::unix::fs::symlink(&app_b_cb, &link_cb).unwrap();
            return true;
        }
        false
    });
    let synth_win = Arc::new(monio_native_core::window::SyntheticWindows::lab());
    let desktop = DesktopBackends {
        windows: Some(synth_win.clone()),
        window_manage: Some(Arc::new(
            monio_native_core::window::SyntheticWindowManage::with_windows(synth_win),
        )),
        ..Default::default()
    };
    let h = start_host(
        &dir,
        Approve::None,
        &["window.manage"],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );
    let mut c = Client::connect(&dir.join("rt"), "launch-c").unwrap();
    c.open_session_with(&["window.manage"]).unwrap();
    let e = refused(c.call(
        "window.manage",
        json!({ "op": "launchApp", "appPath": link.to_string_lossy() }),
    ));
    assert_eq!(e.code, ErrorCode::StaleTarget);
    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn dialog_hides_overlays_suspends_rpcs_and_serializes_session_and_target() {
    let dir = scratch("gate");
    let active_now = Arc::new(AtomicUsize::new(0));
    let max_seen = Arc::new(AtomicUsize::new(0));
    let (entered_tx, entered_rx) = mpsc::channel::<()>();
    let (release_tx, release_rx) = mpsc::channel::<()>();
    let release_rx = Arc::new(Mutex::new(release_rx));
    let entered_tx = Arc::new(Mutex::new(Some(entered_tx)));

    let a1 = active_now.clone();
    let m1 = max_seen.clone();
    let sess_pol: monio_native_host::SessionPolicy = Arc::new(move |_, _, req| {
        let cur = a1.fetch_add(1, Ordering::SeqCst) + 1;
        m1.fetch_max(cur, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(50));
        a1.fetch_sub(1, Ordering::SeqCst);
        req.to_vec()
    });

    let a2 = active_now.clone();
    let m2 = max_seen.clone();
    let target_pol: TargetPolicy = Arc::new(move |_| {
        let cur = a2.fetch_add(1, Ordering::SeqCst) + 1;
        m2.fetch_max(cur, Ordering::SeqCst);
        if let Some(tx) = entered_tx.lock().unwrap().take() {
            let _ = tx.send(());
        }
        let _ = release_rx
            .lock()
            .unwrap()
            .recv_timeout(Duration::from_secs(5));
        a2.fetch_sub(1, Ordering::SeqCst);
        false
    });

    #[allow(unused_mut)]
    let mut desktop = DesktopBackends::default();
    #[cfg(feature = "cursor")]
    {
        desktop.cursor = Some(Arc::new(monio_native_core::cursor::SyntheticCursor::new()));
    }
    #[cfg(feature = "annotation")]
    {
        desktop.annotation = Some(Arc::new(
            monio_native_core::annotation::SyntheticAnnotation::new(),
        ));
    }
    #[cfg(feature = "input-control")]
    {
        desktop.input = Some(Arc::new(monio_native_core::input::SyntheticInput::lab()));
    }
    #[cfg(feature = "window")]
    {
        let sw = Arc::new(monio_native_core::window::SyntheticWindows::lab());
        desktop.windows = Some(sw.clone());
        desktop.window_manage = Some(Arc::new(
            monio_native_core::window::SyntheticWindowManage::with_windows(sw),
        ));
    }
    #[cfg(feature = "input-inject")]
    {
        desktop.input_hook = Some(monio_native_host::input_hook::InputHookConfig::default());
    }
    #[cfg(feature = "menu")]
    {
        desktop.menu = Some(Arc::new(monio_native_core::menu::SyntheticMenu::lab()));
    }

    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select"];
    #[cfg(feature = "cursor")]
    caps.push("cursor.control");
    #[cfg(feature = "annotation")]
    caps.push("screen.annotate");
    #[cfg(feature = "input-control")]
    caps.push("input.control");
    #[cfg(feature = "input-inject")]
    caps.push("input.inject");
    #[cfg(feature = "window")]
    caps.push("window.manage");
    #[cfg(feature = "menu")]
    caps.push("menu.invoke");

    let h = start_host(
        &dir,
        Approve::None,
        &caps,
        Some(sess_pol),
        Some(target_pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );

    let rt = dir.join("rt");
    let mut c_overlay = Client::connect(&rt, "overlay").unwrap();
    c_overlay.open_session_with(&caps).unwrap();
    // Opening the session ran `session_policy`, arming the 1.5 s post-dialog grace window (F3/A1/N6).
    #[cfg(feature = "cursor")]
    {
        let e = refused(c_overlay.call("cursor.show", json!({ "x": 100, "y": 100 })));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }

    let mut c_ask = Client::connect(&rt, "ask").unwrap();
    c_ask
        .open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c_ask.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap().to_string();
    // Wait once for both session-open grace windows to expire before placing overlays.
    std::thread::sleep(Duration::from_millis(1650));

    #[cfg(feature = "cursor")]
    {
        let shown = c_overlay
            .call("cursor.show", json!({ "x": 100, "y": 100 }))
            .unwrap();
        assert_eq!(shown["visible"], true);
    }
    #[cfg(feature = "annotation")]
    let drawn_ann_id = {
        let drawn = c_overlay
            .call(
                "annotation.draw",
                json!({
                    "shape": "rectangle",
                    "geometry": { "x": 0.0, "y": 0.0, "w": 1.0, "h": 1.0 }
                }),
            )
            .unwrap();
        drawn["annotationId"].as_str().unwrap().to_string()
    };

    // Trigger target prompt on background thread.
    let asker = std::thread::spawn(move || c_ask.call("targets.pick", json!({ "target": t0 })));

    entered_rx.recv_timeout(Duration::from_secs(3)).unwrap();

    // While dialog is pending, suspendable RPCs MUST return Busy + consentDialogActive + retryable.
    #[cfg(feature = "cursor")]
    {
        let e = refused(c_overlay.call("cursor.state", json!({})));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }
    #[cfg(feature = "annotation")]
    {
        let e = refused(c_overlay.call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.1, "y": 0.1, "w": 0.2, "h": 0.2 }
            }),
        ));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }
    #[cfg(feature = "input-control")]
    {
        let e = refused(c_overlay.call(
            "input.act",
            json!({ "op": "click", "target": "fake", "x": 10, "y": 10 }),
        ));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }
    #[cfg(feature = "input-inject")]
    {
        let e = refused(c_overlay.call("inputinject.send", json!({})));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }
    #[cfg(feature = "window")]
    {
        let e = refused(c_overlay.call("window.manage", json!({ "op": "focus", "pid": 4101 })));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }
    #[cfg(feature = "menu")]
    {
        let e = refused(c_overlay.call(
            "menu.invoke",
            json!({ "target": "fake", "path": ["File", "New"] }),
        ));
        assert_eq!(e.code, ErrorCode::Busy);
        assert_eq!(e.reason.as_deref(), Some("consentDialogActive"));
        assert!(e.retryable);
    }

    // Attempt a concurrent session.open while target dialog is open: must serialize, never overlap.
    let rt2 = rt.clone();
    let opener = std::thread::spawn(move || {
        let mut c2 = Client::connect(&rt2, "s2").unwrap();
        c2.open_session_with(&["metadata.list"]).unwrap();
    });
    std::thread::sleep(Duration::from_millis(40));

    release_tx.send(()).unwrap();
    let ask_res = asker.join().unwrap();
    assert_eq!(refused(ask_res).code, ErrorCode::ConsentNeeded);

    // Wait for grace period to elapse, then verify cursor was hidden host-wide by A1!
    let start_wait = Instant::now();
    std::thread::sleep(Duration::from_millis(1650));
    opener.join().unwrap();
    assert!(start_wait.elapsed() >= Duration::from_millis(1500));
    assert_eq!(
        max_seen.load(Ordering::SeqCst),
        1,
        "session and target dialogs must never overlap"
    );

    #[cfg(feature = "cursor")]
    {
        let st = c_overlay.call("cursor.state", json!({})).unwrap();
        assert_eq!(
            st["visible"], false,
            "cursor must have been hidden when dialog opened"
        );
    }
    // P3-11(b): assert annotations were explicitly cleared by force_hide_all() when dialog opened.
    #[cfg(feature = "annotation")]
    {
        let rem = c_overlay
            .call("annotation.remove", json!({ "annotationId": drawn_ann_id }))
            .unwrap();
        assert_eq!(
            rem["removed"], false,
            "annotation must have been cleared when dialog opened"
        );
    }

    drop(c_overlay);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn target_queue_overflow_does_not_start_denial_cooldown() {
    let dir = scratch("queue");
    let (enter_tx, enter_rx) = mpsc::channel::<()>();
    let (rel_tx, rel_rx) = mpsc::channel::<()>();
    let enter_tx = Arc::new(Mutex::new(Some(enter_tx)));
    let rel_rx = Arc::new(Mutex::new(rel_rx));
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = calls.clone();
    let pol: TargetPolicy = Arc::new(move |_| {
        let n = calls_cb.fetch_add(1, Ordering::SeqCst);
        if n == 0 {
            if let Some(tx) = enter_tx.lock().unwrap().take() {
                let _ = tx.send(());
            }
            let _ = rel_rx.lock().unwrap().recv_timeout(Duration::from_secs(5));
        }
        true
    });
    let h = start_host(
        &dir,
        Approve::None,
        &[],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let rt = dir.join("rt");
    let mut threads = Vec::new();
    for i in 0..6 {
        let rt_i = rt.clone();
        threads.push(std::thread::spawn(move || {
            let mut c = Client::connect(&rt_i, &format!("q-{i}")).unwrap();
            c.open_session_with(&["metadata.list", "target.select"])
                .unwrap();
            let list = c.call("targets.list", json!({})).unwrap();
            let t0 = list["targets"][0]["target"].as_str().unwrap().to_string();
            c.call("targets.pick", json!({ "target": t0 })).is_ok()
        }));
        if i == 0 {
            enter_rx.recv_timeout(Duration::from_secs(3)).unwrap();
        }
    }
    std::thread::sleep(Duration::from_millis(120));
    rel_tx.send(()).unwrap();
    let results: Vec<bool> = threads.into_iter().map(|t| t.join().unwrap()).collect();
    let denied = results.iter().filter(|ok| !**ok).count();
    assert!(
        denied >= 2,
        "expected queue overflow refusals beyond MAX_WAITING=4, got {results:?}"
    );
    // Subsequent call must still succeed (no denial cooldown started by overflow!).
    let mut c_after = Client::connect(&rt, "after").unwrap();
    c_after
        .open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c_after.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap();
    assert!(
        c_after
            .call("targets.pick", json!({ "target": t0 }))
            .is_ok()
    );

    drop(c_after);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "display")]
#[test]
fn toctou_display_pixel_size_change_refuses_pick_and_apps_stays_denied() {
    use monio_native_core::display::{DisplayInfo, DisplayProvider, Format, Region, Shot};

    #[derive(Clone)]
    struct MutableDisplay {
        info: Arc<Mutex<DisplayInfo>>,
    }
    impl DisplayProvider for MutableDisplay {
        fn name(&self) -> &'static str {
            "mut-display"
        }
        fn is_simulated(&self) -> bool {
            true
        }
        fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
            Ok(vec![self.info.lock().unwrap().clone()])
        }
        fn capture(
            &self,
            _d: &DisplayInfo,
            _r: Region,
            _f: Format,
            _max: u64,
        ) -> Result<Shot, RpcError> {
            Err(RpcError::new(
                ErrorCode::Unsupported,
                "display.capture",
                "unused",
            ))
        }
    }

    let dir = scratch("toctou-disp");
    let info = Arc::new(Mutex::new(DisplayInfo {
        id: "1".into(),
        primary: true,
        frame: [0.0, 0.0, 1440.0, 900.0],
        pixel_size: [2880, 1800],
        scale: 2.0,
    }));
    let info_cb = info.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        if let TargetApprovalSubject::Display { display_id, .. } = &req.subject {
            assert_eq!(*display_id, "1");
            info_cb.lock().unwrap().pixel_size = [1920, 1080];
            return true;
        }
        false
    });
    let h = start_host(
        &dir.join("h1"),
        Approve::None,
        &["screen.display.read"],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            display: Some(Arc::new(MutableDisplay { info: info.clone() })),
            ..Default::default()
        },
    );
    let mut c = Client::connect(&dir.join("h1/rt"), "dc").unwrap();
    c.open_session_with(&["screen.display.read"]).unwrap();
    let e = refused(c.call("display.pick", json!({ "displayId": "1" })));
    assert_eq!(e.code, ErrorCode::StaleTarget);
    drop(c);
    h.shutdown();

    // Approve::Apps MUST stay denied on display.pick even when target_policy returns true!
    let called = Arc::new(AtomicUsize::new(0));
    let called_cb = called.clone();
    let h2 = start_host(
        &dir.join("h2"),
        Approve::Apps(vec!["FixtureOne".into()]),
        &["screen.display.read"],
        None,
        Some(Arc::new(move |_| {
            called_cb.fetch_add(1, Ordering::SeqCst);
            true
        })),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends {
            display: Some(Arc::new(MutableDisplay { info })),
            ..Default::default()
        },
    );
    let mut c2 = Client::connect(&dir.join("h2/rt"), "dc2").unwrap();
    c2.open_session_with(&["screen.display.read"]).unwrap();
    let e2 = refused(c2.call("display.pick", json!({ "displayId": "1" })));
    assert_eq!(e2.code, ErrorCode::ConsentNeeded);
    assert_eq!(called.load(Ordering::SeqCst), 0);
    drop(c2);
    h2.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "window")]
#[test]
fn toctou_focus_and_kill_pid_fail_closed_when_process_exits() {
    let dir = scratch("toctou-pid");
    let child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let child_cell = Arc::new(Mutex::new(Some(child)));
    let child_cb = child_cell.clone();
    let seen_exe = Arc::new(Mutex::new(String::new()));
    let seen_exe_cb = seen_exe.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        if let TargetApprovalSubject::ProcessFocus {
            exe_path,
            identity_token,
            ..
        } = &req.subject
        {
            assert!(!identity_token.is_empty());
            *seen_exe_cb.lock().unwrap() = exe_path.to_string();
            if let Some(mut c) = child_cb.lock().unwrap().take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return true;
        }
        false
    });
    let synth_win = Arc::new(monio_native_core::window::SyntheticWindows::lab());
    let desktop = DesktopBackends {
        windows: Some(synth_win.clone()),
        window_manage: Some(Arc::new(
            monio_native_core::window::SyntheticWindowManage::with_windows(synth_win),
        )),
        ..Default::default()
    };
    let h = start_host(
        &dir,
        Approve::None,
        &["window.manage"],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );
    let mut c = Client::connect(&dir.join("rt"), "pid-c").unwrap();
    c.open_session_with(&["window.manage"]).unwrap();
    let e = refused(c.call("window.manage", json!({ "op": "focus", "pid": pid })));
    assert_eq!(e.code, ErrorCode::NotFound);
    assert!(
        seen_exe.lock().unwrap().ends_with("/sleep"),
        "expected resolved /bin/sleep path, got {:?}",
        *seen_exe.lock().unwrap()
    );
    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "window")]
#[test]
fn toctou_kill_app_pid_fails_closed_when_process_exits() {
    let dir = scratch("toctou-kill");
    let child = std::process::Command::new("/bin/sleep")
        .arg("30")
        .spawn()
        .unwrap();
    let pid = child.id() as i32;
    let child_cell = Arc::new(Mutex::new(Some(child)));
    let child_cb = child_cell.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        if let TargetApprovalSubject::AppKill {
            pid: got_pid,
            exe_path,
            ..
        } = &req.subject
        {
            assert_eq!(*got_pid, Some(pid));
            assert!(exe_path.is_some_and(|e| e.ends_with("/sleep")));
            if let Some(mut c) = child_cb.lock().unwrap().take() {
                let _ = c.kill();
                let _ = c.wait();
            }
            return true;
        }
        false
    });
    let synth_win = Arc::new(monio_native_core::window::SyntheticWindows::lab());
    let desktop = DesktopBackends {
        windows: Some(synth_win.clone()),
        window_manage: Some(Arc::new(
            monio_native_core::window::SyntheticWindowManage::with_windows(synth_win),
        )),
        ..Default::default()
    };
    let h = start_host(
        &dir,
        Approve::None,
        &["window.manage"],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );
    let mut c = Client::connect(&dir.join("rt"), "kill-c").unwrap();
    c.open_session_with(&["window.manage"]).unwrap();
    let e = refused(c.call("window.manage", json!({ "op": "killApp", "pid": pid })));
    assert_eq!(e.code, ErrorCode::NotFound);
    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[cfg(feature = "window")]
#[test]
fn launch_app_prompt_keeps_full_path_and_omits_unverified_bundle_id() {
    let dir = scratch("launch-p22");
    // Build a > 120-char path ending in RealCustom.app.
    let deep = dir
        .join("segment-one-twenty-chars")
        .join("segment-two-twenty-chars")
        .join("segment-three-twenty-chars")
        .join("segment-four-twenty-chars")
        .join("RealCustom.app");
    std::fs::create_dir_all(&deep).unwrap();
    let canon = std::fs::canonicalize(&deep).unwrap();
    let canon_str = canon.to_string_lossy().into_owned();
    assert!(canon_str.len() > 100);

    let seen = Arc::new(Mutex::new(None::<(String, Option<String>, String)>));
    let seen_cb = seen.clone();
    let pol: TargetPolicy = Arc::new(move |req| {
        if let TargetApprovalSubject::AppLaunch {
            app_name,
            bundle_id,
            resolved_app_path,
        } = &req.subject
        {
            *seen_cb.lock().unwrap() = Some((
                app_name.to_string(),
                bundle_id.map(String::from),
                resolved_app_path.to_string(),
            ));
        }
        false
    });
    let synth_win = Arc::new(monio_native_core::window::SyntheticWindows::lab());
    let desktop = DesktopBackends {
        windows: Some(synth_win.clone()),
        window_manage: Some(Arc::new(
            monio_native_core::window::SyntheticWindowManage::with_windows(synth_win),
        )),
        ..Default::default()
    };
    let h = start_host(
        &dir,
        Approve::None,
        &["window.manage"],
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );
    let mut c = Client::connect(&dir.join("rt"), "launch-p22").unwrap();
    c.open_session_with(&["window.manage"]).unwrap();
    let e = refused(c.call(
        "window.manage",
        json!({
            "op": "launchApp",
            "appPath": deep.to_string_lossy(),
            "bundleId": "com.apple.Safari"
        }),
    ));
    assert_eq!(e.code, ErrorCode::ConsentNeeded);
    let (app_name, bid, path) = seen.lock().unwrap().clone().expect("policy called");
    assert_eq!(app_name, "RealCustom.app");
    assert_eq!(
        path, canon_str,
        "full canonical path must not be truncated at 80 chars"
    );
    assert_eq!(bid, None, "unverified caller bundleId must NOT be shown");
    drop(c);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn cooldown_and_rate_cap_refusals_do_not_arm_gate_or_clear_overlays() {
    let dir = scratch("p21");
    let calls = Arc::new(AtomicUsize::new(0));
    let calls_cb = calls.clone();
    let pol: TargetPolicy = Arc::new(move |_| {
        calls_cb.fetch_add(1, Ordering::SeqCst);
        false
    });
    #[allow(unused_mut)]
    let mut desktop = DesktopBackends::default();
    #[cfg(feature = "cursor")]
    {
        desktop.cursor = Some(Arc::new(monio_native_core::cursor::SyntheticCursor::new()));
    }
    #[cfg(feature = "annotation")]
    {
        desktop.annotation = Some(Arc::new(
            monio_native_core::annotation::SyntheticAnnotation::new(),
        ));
    }
    #[allow(unused_mut)]
    let mut caps = vec!["metadata.list", "target.select"];
    #[cfg(feature = "cursor")]
    caps.push("cursor.control");
    #[cfg(feature = "annotation")]
    caps.push("screen.annotate");

    let h = start_host(
        &dir,
        Approve::None,
        &caps,
        None,
        Some(pol),
        SyntheticProvider::lab(Duration::from_millis(5)),
        desktop,
    );
    let rt = dir.join("rt");
    let mut c_spam = Client::connect(&rt, "spam").unwrap();
    c_spam
        .open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c_spam.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap().to_string();

    // First denial starts 30 s target cooldown.
    assert_eq!(
        refused(c_spam.call("targets.pick", json!({ "target": t0 }))).code,
        ErrorCode::ConsentNeeded
    );
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    std::thread::sleep(Duration::from_millis(1650));

    // Place live overlays from a second session.
    let mut c_ok = Client::connect(&rt, "ok").unwrap();
    c_ok.open_session_with(&caps).unwrap();
    #[cfg(feature = "cursor")]
    assert_eq!(
        c_ok.call("cursor.show", json!({ "x": 10, "y": 10 }))
            .unwrap()["visible"],
        true
    );
    #[cfg(feature = "annotation")]
    let ann_id = c_ok
        .call(
            "annotation.draw",
            json!({
                "shape": "rectangle",
                "geometry": { "x": 0.0, "y": 0.0, "w": 0.5, "h": 0.5 }
            }),
        )
        .unwrap()["annotationId"]
        .as_str()
        .unwrap()
        .to_string();

    // Repeated cooldown-refused requests MUST NOT arm DialogGate, suspend cursor.state, or wipe annotations!
    for _ in 0..5 {
        let e = refused(c_spam.call("targets.pick", json!({ "target": t0 })));
        assert_eq!(e.code, ErrorCode::ConsentNeeded);
        assert_ne!(e.reason.as_deref(), Some("consentDialogActive"));
    }
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    #[cfg(feature = "cursor")]
    {
        let st = c_ok.call("cursor.state", json!({})).unwrap();
        assert_eq!(st["visible"], true, "cooldown refusal must not hide cursor");
    }
    #[cfg(feature = "annotation")]
    {
        let rem = c_ok
            .call("annotation.remove", json!({ "annotationId": ann_id }))
            .unwrap();
        assert_eq!(
            rem["removed"], true,
            "cooldown refusal must leave existing annotation intact"
        );
    }

    drop(c_spam);
    drop(c_ok);
    h.shutdown();
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn timeout_starts_target_cooldown_and_drain_timeout_fails_closed() {
    let dir = scratch("timeout");
    let count = dir.join("cnt");
    std::fs::write(&count, "0").unwrap();
    let slow = write_script(
        &dir,
        "slow.sh",
        &format!(
            "n=$(cat \"{}\")\necho $((n + 1)) > \"{}\"\nsleep 10\n",
            count.display(),
            count.display()
        ),
    );
    let h = start_host(
        &dir,
        Approve::None,
        &[],
        None,
        Some(target_command_policy_with(
            slow,
            Duration::from_millis(250),
            Duration::from_secs(30),
            4,
        )),
        SyntheticProvider::lab(Duration::from_millis(5)),
        DesktopBackends::default(),
    );
    let mut c = Client::connect(&dir.join("rt"), "to-c").unwrap();
    c.open_session_with(&["metadata.list", "target.select"])
        .unwrap();
    let list = c.call("targets.list", json!({})).unwrap();
    let t0 = list["targets"][0]["target"].as_str().unwrap();
    assert_eq!(
        refused(c.call("targets.pick", json!({ "target": t0 }))).code,
        ErrorCode::ConsentNeeded
    );
    // Next call inside cooldown must not spawn slow.sh a second time.
    assert_eq!(
        refused(c.call("targets.pick", json!({ "target": t0 }))).code,
        ErrorCode::ConsentNeeded
    );
    assert_eq!(std::fs::read_to_string(&count).unwrap().trim(), "1");
    drop(c);
    h.shutdown();

    // P3-1: DialogGate drain timeout fails closed without leaving active=true.
    let gate = monio_native_host::DialogGate::new();
    let _in_flight = gate.enter_suspendable("input.act").unwrap();
    assert!(matches!(
        gate.try_acquire_dialog(),
        monio_native_host::approval::DialogAcquire::DrainTimeout
    ));
    assert!(!gate.is_suspended(), "DrainTimeout must reset active=false");
    drop(_in_flight);
    let _ = std::fs::remove_dir_all(&dir);
}

// Keep unused import silenced cleanly when features are off.
#[allow(dead_code)]
fn _keep_raw_frame(_: RawFrame) {}
