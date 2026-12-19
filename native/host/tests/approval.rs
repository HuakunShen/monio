//! Per-session approval through an external approver program (DEF-authz-2b). The approvers here are shell
//! scripts; the real UI approver is the Swift `monio-approver`. Provider is SIMULATED.
#![cfg(unix)]
use monio_native_client::Client;
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::approval::{command_policy, sanitize_label};
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::{Value, json};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

fn work(tag: &str) -> PathBuf {
    let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("appr-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}
fn script(w: &Path, body: &str) -> PathBuf {
    let p = w.join("approver.sh");
    std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    p
}
fn host(w: &Path, approver: &Path, timeout: Duration) -> RunningHost {
    start(
        HostConfig {
            runtime_dir: w.join("rt"),
            approve: Approve::All,
            granted_capabilities: vec!["screen.read".into(), "ui.act".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: Some(command_policy(approver.to_path_buf(), timeout)),
            target_policy: None,
            require_challenge: false,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap()
}
fn open(w: &Path, label: &str, req: &[&str]) -> Value {
    let mut c = Client::connect(&w.join("rt"), label).unwrap();
    c.call(
        "session.open",
        json!({"purpose":"preview","client":label,"request":req}),
    )
    .unwrap()
}
fn granted(v: &Value) -> Vec<String> {
    v["granted"]
        .as_array()
        .unwrap()
        .iter()
        .map(|x| x.as_str().unwrap().into())
        .collect()
}

#[test]
fn user_allows_only_part_of_the_request() {
    let w = work("part");
    let a = script(&w, r#"echo '{"allow":["metadata.list"]}'"#);
    let h = host(&w, &a, Duration::from_secs(5));
    let r = open(&w, "viewer", &["metadata.list", "screen.read"]);
    assert_eq!(granted(&r), vec!["metadata.list"]);
    assert!(
        r["denied"]
            .as_array()
            .unwrap()
            .iter()
            .any(|x| x == "screen.read")
    );
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn deny_timeout_garbage_and_widening_all_fail_closed() {
    let w = work("fail");
    // exit non-zero = deny
    let a = script(&w, "exit 1");
    let h = host(&w, &a, Duration::from_secs(5));
    assert!(granted(&open(&w, "x", &["screen.read"])).is_empty());
    drop(h);
    // garbage output = deny
    let a = script(&w, "echo not json");
    let h = host(&w, &a, Duration::from_secs(5));
    assert!(granted(&open(&w, "x", &["screen.read"])).is_empty());
    drop(h);
    // an approver asking for MORE than requested cannot widen: ui.act was not requested
    let a = script(&w, r#"echo '{"allow":["screen.read","ui.act"]}'"#);
    let h = host(&w, &a, Duration::from_secs(5));
    assert_eq!(
        granted(&open(&w, "x", &["screen.read"])),
        vec!["screen.read"]
    );
    drop(h);
    // timeout = deny, and the approver process is killed (not left running)
    let a = script(&w, "sleep 30; echo '{\"allow\":[\"screen.read\"]}'");
    let h = host(&w, &a, Duration::from_millis(400));
    let t0 = Instant::now();
    assert!(granted(&open(&w, "x", &["screen.read"])).is_empty());
    assert!(
        t0.elapsed() < Duration::from_secs(5),
        "timeout bounded the wait"
    );
    drop(h);
    // a missing approver program = deny
    let h = host(&w, &w.join("does-not-exist"), Duration::from_secs(5));
    assert!(granted(&open(&w, "x", &["screen.read"])).is_empty());
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn label_is_sanitized_and_passed_as_one_argument_and_empty_requests_do_not_prompt() {
    let w = work("label");
    let log = w.join("args.log");
    let a = script(
        &w,
        &format!(
            "for a in \"$@\"; do printf '[%s]' \"$a\" >> {}; done; echo >> {}; echo '{{\"allow\":[\"screen.read\"]}}'",
            log.display(),
            log.display()
        ),
    );
    let h = host(&w, &a, Duration::from_secs(5));
    // control characters, newlines and shell metacharacters must not change the argument structure
    let evil = "Evil\n\x1b[31m; rm -rf / `x` $(y) viewer";
    let _ = open(&w, evil, &["screen.read"]);
    let text = std::fs::read_to_string(&log).unwrap();
    assert_eq!(
        text.lines().count(),
        1,
        "one invocation, one line: {text:?}"
    );
    assert!(
        text.starts_with("[Evil[31m; rm -rf / `x` $(y) viewer]"),
        "{text:?}"
    );
    assert!(text.trim_end().ends_with("[screen.read]"));
    // nothing requested => no approver call
    let before = std::fs::read_to_string(&log).unwrap();
    let _ = open(&w, "empty", &[]);
    assert_eq!(std::fs::read_to_string(&log).unwrap(), before);
    drop(h);
    assert_eq!(sanitize_label(&"a".repeat(500)).chars().count(), 80);
    assert_eq!(sanitize_label("\n\t"), "(unnamed client)");
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn prompts_are_serialized_one_at_a_time() {
    let w = work("serial");
    let log = w.join("order.log");
    // Each approver run records start and end; overlapping runs would interleave.
    let a = script(
        &w,
        &format!(
            "echo start >> {l}; sleep 0.4; echo end >> {l}; echo '{{\"allow\":[\"screen.read\"]}}'",
            l = log.display()
        ),
    );
    let h = host(&w, &a, Duration::from_secs(5));
    let w2 = w.clone();
    let t = std::thread::spawn(move || open(&w2, "a", &["screen.read"]));
    let _ = open(&w, "b", &["screen.read"]);
    t.join().unwrap();
    let order: Vec<String> = std::fs::read_to_string(&log)
        .unwrap()
        .lines()
        .map(String::from)
        .collect();
    assert_eq!(
        order,
        ["start", "end", "start", "end"],
        "dialogs never overlap"
    );
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn denial_starts_a_cooldown_and_the_waiting_queue_is_capped() {
    let w = work("cool");
    let log = w.join("calls.log");
    // Denies after a delay; every real invocation is logged.
    let a = script(
        &w,
        &format!("echo x >> {}; sleep 0.3; exit 1", log.display()),
    );
    let h = host(&w, &a, Duration::from_secs(5));
    assert!(granted(&open(&w, "spam", &["screen.read"])).is_empty());
    let calls = || std::fs::read_to_string(&log).unwrap().lines().count();
    assert_eq!(calls(), 1);
    // same label again inside the cooldown: denied at once, no new dialog
    let t0 = Instant::now();
    assert!(granted(&open(&w, "spam", &["screen.read"])).is_empty());
    assert!(
        t0.elapsed() < Duration::from_millis(250),
        "no dialog during the cooldown"
    );
    assert_eq!(calls(), 1);
    // changing the self-declared label does not escape the cooldown: it is keyed by the kernel-observed peer
    assert!(granted(&open(&w, "other", &["screen.read"])).is_empty());
    assert_eq!(
        calls(),
        1,
        "same peer process, new label: still cooling down"
    );
    drop(h);
    // queue cap: 8 distinct labels at once; at most 1 running + 4 waiting are served, the rest denied unprompted
    let a = script(
        &w,
        &format!(
            "echo y >> {}; sleep 0.5; echo '{{\"allow\":[\"screen.read\"]}}'",
            log.display()
        ),
    );
    let _ = std::fs::remove_file(&log);
    let h = host(&w, &a, Duration::from_secs(10));
    let ts: Vec<_> = (0..8)
        .map(|i| {
            let w2 = w.clone();
            std::thread::spawn(move || {
                granted(&open(&w2, &format!("c{i}"), &["screen.read"])).len()
            })
        })
        .collect();
    let allowed: usize = ts.into_iter().map(|t| t.join().unwrap()).sum();
    assert!((1..=4).contains(&allowed), "served {allowed}");
    assert!(std::fs::read_to_string(&log).unwrap().lines().count() <= 4);
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}

#[test]
fn approver_sees_the_kernel_observed_peer_not_just_the_label() {
    let w = work("peer");
    let log = w.join("env.log");
    let a = script(
        &w,
        &format!(
            "echo \"$MONIO_PEER_PID|$MONIO_PEER_PATH\" > {}; echo '{{\"allow\":[\"screen.read\"]}}'",
            log.display()
        ),
    );
    let h = host(&w, &a, Duration::from_secs(5));
    let _ = open(&w, "claims-to-be-safari", &["screen.read"]);
    let text = std::fs::read_to_string(&log).unwrap();
    let (pid, path) = text.trim().split_once('|').unwrap();
    if cfg!(any(target_os = "macos", target_os = "linux")) {
        assert_eq!(pid, std::process::id().to_string());
        assert_eq!(
            std::fs::canonicalize(path).unwrap(),
            std::fs::canonicalize(std::env::current_exe().unwrap()).unwrap()
        );
    }
    drop(h);
    let _ = std::fs::remove_dir_all(&w);
}
