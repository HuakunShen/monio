#![cfg(all(unix, feature = "input-hook", feature = "input-inject"))]
//! G14 with real `monio-host --synthetic` child processes (SIMULATED hook whose lab generator emits a fixed script:
//! pointer, `KeyA` with character `a`, shift, button, wheel). Covers: redaction across the wire, SIGTERM releasing a
//! grab, `kill -9` (the REAL tap's release is the OS's job; here: the process is gone and a new host starts clean),
//! and policy launch errors (exit 2).
#[path = "hostguard/mod.rs"]
mod hostguard;
use hostguard::*;
use monio_native_client::Client;
use serde_json::json;
use std::io::{BufRead, BufReader, Write};
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const POLICY: &str = r#"{"classes":["pointer-move","button","wheel","key"],"keys":"none","rate":1000,
  "maxDurationSeconds":60,"indicator":true,"escapeChord":"ctrl+opt+cmd+esc","allowGrab":true,
  "inject":{"ratePerSecond":50,"maxPerSession":100}}"#;
const GRANT: &str = "input.hook.listen,input.hook.grab,input.inject,input.inject.keys";

fn scratch(tag: &str) -> PathBuf {
    let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or("/tmp".into()))
        .join(format!("ihp-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&d);
    std::fs::create_dir_all(&d).unwrap();
    d
}

fn write_policy(dir: &Path, body: &str) -> PathBuf {
    let p = dir.join("policy.json");
    std::fs::File::create(&p)
        .unwrap()
        .write_all(body.as_bytes())
        .unwrap();
    std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o600)).unwrap();
    p
}

struct Child {
    child: HostChild,
    rt: PathBuf,
    lines: Arc<Mutex<Vec<String>>>,
}

fn spawn(dir: &Path, policy: &Path) -> Child {
    let rt = dir.join("rt");
    let mut child = Command::new(env!("CARGO_BIN_EXE_monio-host"))
        .args([
            "--runtime-dir",
            rt.to_str().unwrap(),
            "--synthetic",
            "--approve",
            "all",
        ])
        .args([
            "--input-hook-policy",
            policy.to_str().unwrap(),
            "--input-hook-indicator",
            "stderr",
        ])
        .args(["--grant", GRANT])
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn_host()
        .unwrap();
    let r = BufReader::new(child.stderr.take().unwrap());
    let lines = Arc::new(Mutex::new(vec![]));
    let l2 = lines.clone();
    std::thread::spawn(move || {
        for l in r.lines() {
            match l {
                Ok(l) => l2.lock().unwrap().push(l),
                Err(_) => break,
            }
        }
    });
    let c = Child { child, rt, lines };
    wait_line(&c, "ready");
    c
}

fn wait_line(c: &Child, needle: &str) {
    let end = Instant::now() + Duration::from_secs(10);
    while !c.lines.lock().unwrap().iter().any(|l| l.contains(needle)) {
        assert!(
            Instant::now() < end,
            "no stderr line {needle:?}: {:?}",
            c.lines.lock().unwrap()
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn session(c: &Child) -> Client {
    let mut cl = Client::connect(&c.rt, "p").unwrap();
    let r = cl
        .call(
            "session.open",
            json!({"request": ["input.hook.listen", "input.hook.grab", "input.inject"]}),
        )
        .unwrap();
    assert_eq!(r["granted"].as_array().unwrap().len(), 3, "{r}");
    cl
}

#[test]
fn lab_events_cross_the_wire_redacted() {
    let d = scratch("wire");
    let c = spawn(&d, &write_policy(&d, POLICY));
    let mut cl = session(&c);
    cl.call("inputhook.start", json!({})).unwrap();
    let mut got = vec![];
    let end = Instant::now() + Duration::from_secs(5);
    while got.len() < 20 && Instant::now() < end {
        let v = cl
            .call("inputhook.poll", json!({"timeoutMs": 500}))
            .unwrap();
        got.extend(v["events"].as_array().unwrap().iter().cloned());
    }
    assert!(got.len() >= 20, "{got:?}");
    let s = serde_json::to_string(&got).unwrap();
    assert!(
        !s.contains("KeyA") && !s.contains("\"a\""),
        "printable key content leaked: {s}"
    );
    assert!(
        s.contains("\"redacted\""),
        "key events delivered as class only"
    );
    assert!(
        got.iter().all(|e| e["provenance"] == "unknown"),
        "never upgraded to physical"
    );
    wait_line(&c, "input-hook-indicator Started");
    drop(cl);
    wait_line(&c, "SIMULATED removed");
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn sigterm_releases_the_grab_and_hides_the_indicator() {
    let d = scratch("term");
    let mut c = spawn(&d, &write_policy(&d, POLICY));
    let mut cl = session(&c);
    cl.call("inputhook.start", json!({"grab": true, "block": ["key"]}))
        .unwrap();
    wait_line(&c, "SIMULATED installed mode=Grab");
    unsafe { libc::kill(c.child.id() as i32, libc::SIGTERM) };
    let st = c.child.wait().unwrap();
    assert_eq!(st.code(), Some(0), "graceful exit");
    wait_line(&c, "SIMULATED removed");
    wait_line(&c, "input-hook-indicator Ended");
    drop(cl);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn kill_9_leaves_nothing_and_a_new_host_starts_clean() {
    let d = scratch("kill");
    let policy = write_policy(&d, POLICY);
    let mut c = spawn(&d, &policy);
    let mut cl = session(&c);
    cl.call("inputhook.start", json!({"grab": true, "block": ["key"]}))
        .unwrap();
    unsafe { libc::kill(c.child.id() as i32, libc::SIGKILL) };
    let st = c.child.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&st),
        Some(libc::SIGKILL)
    );
    // REAL: the OS removes a dead process's event tap (NOT VERIFIED here). SIMULATED: nothing of the hook survives:
    // a new host on the same runtime dir serves a fresh, idle hook group.
    let c2 = spawn(&d, &policy);
    let mut cl2 = session(&c2);
    assert_eq!(
        cl2.call("inputhook.state", json!({})).unwrap()["state"],
        "idle"
    );
    cl2.call("inputhook.start", json!({})).unwrap();
    drop(cl);
    drop(cl2);
    drop(c2);
    let _ = std::fs::remove_dir_all(&d);
}

#[test]
fn bad_policy_files_are_launch_errors() {
    let d = scratch("bad");
    let run = |args: &[&str]| {
        Command::new(env!("CARGO_BIN_EXE_monio-host"))
            .args([
                "--runtime-dir",
                d.join("rt").to_str().unwrap(),
                "--synthetic",
            ])
            .args(args)
            .output()
            .unwrap()
    };
    let good = write_policy(&d, POLICY);
    let bad_json = d.join("bad.json");
    std::fs::write(&bad_json, "{not json").unwrap();
    std::fs::set_permissions(&bad_json, std::fs::Permissions::from_mode(0o600)).unwrap();
    let no_ind = d.join("noind.json");
    std::fs::write(
        &no_ind,
        POLICY.replace(r#""indicator":true"#, r#""indicator":false"#),
    )
    .unwrap();
    std::fs::set_permissions(&no_ind, std::fs::Permissions::from_mode(0o600)).unwrap();
    let writable = d.join("w.json");
    std::fs::write(&writable, POLICY).unwrap();
    std::fs::set_permissions(&writable, std::fs::Permissions::from_mode(0o666)).unwrap();
    let link = d.join("link.json");
    std::os::unix::fs::symlink(&good, &link).unwrap();
    for (p, why) in [
        (d.join("missing.json"), "policy file"),
        (PathBuf::from("relative.json"), "ABSOLUTE"),
        (bad_json, "policy"),
        (no_ind, "indicator"),
        (writable, "writable"),
        (link, "regular file"),
    ] {
        let out = run(&["--input-hook-policy", p.to_str().unwrap()]);
        assert_eq!(out.status.code(), Some(2), "{p:?}");
        let e = String::from_utf8_lossy(&out.stderr);
        assert!(e.contains(why), "{p:?}: {e}");
    }
    let out = run(&["--input-hook-indicator", "blink"]);
    assert_eq!(out.status.code(), Some(2));
    let _ = std::fs::remove_dir_all(&d);
}
