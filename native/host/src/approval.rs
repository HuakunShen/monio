//! Per-session user approval through an external approver program (DEF-authz-2b).
//! For each `session.open` the host runs `APPROVER <client label> <capability>...` and reads one JSON object
//! `{"allow":["cap",...]}` from its stdout. Exit status non-zero, a timeout, output that does not parse, or a
//! panic all mean "deny everything" (fail closed). The result can only NARROW what was requested (the host
//! intersects it with the request and its own ceiling). The client label is self-declared and untrusted:
//! it is stripped of control characters and truncated before the approver sees it, and it is passed as an
//! argument, never through a shell.
use crate::server::SessionPolicy;
use std::io::Read;
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

const MAX_LABEL: usize = 80;
const MAX_OUT: u64 = 4096;

pub fn sanitize_label(l: &str) -> String {
    let s: String = l
        .chars()
        .filter(|c| !c.is_control())
        .take(MAX_LABEL)
        .collect();
    if s.trim().is_empty() {
        "(unnamed client)".into()
    } else {
        s
    }
}

/// Build a `SessionPolicy` that asks `approver`. One prompt at a time (prompts are serialized so a client
/// cannot stack dialogs); `timeout` bounds how long a session open can be held by the user's answer.
pub fn command_policy(approver: PathBuf, timeout: Duration) -> SessionPolicy {
    let gate = Arc::new(Mutex::new(()));
    // A relative path would resolve through PATH; refuse it (deny everything).
    let absolute = approver.is_absolute();
    Arc::new(move |label: &str, requested: &[String]| -> Vec<String> {
        if !absolute {
            return vec![];
        }
        let _one_at_a_time = gate.lock().unwrap_or_else(|e| e.into_inner());
        let Ok(mut child) = Command::new(&approver)
            .arg(sanitize_label(label))
            .args(requested)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .process_group(0) // own group: a timeout kills the approver AND anything it spawned
            .spawn()
        else {
            return vec![];
        };
        let out = child.stdout.take();
        let reader = std::thread::spawn(move || {
            let mut s = String::new();
            if let Some(o) = out {
                let _ = o.take(MAX_OUT).read_to_string(&mut s);
            }
            s
        });
        let end = Instant::now() + timeout;
        let ok = loop {
            match child.try_wait() {
                Ok(Some(st)) => break st.success(),
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(30)),
                _ => {
                    // SIGKILL the whole group; a grandchild holding the stdout pipe must not outlive the timeout.
                    unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
                    let _ = child.kill();
                    let _ = child.wait();
                    break false;
                }
            }
        };
        if !ok {
            return vec![]; // do not wait for the reader: nothing it read can be trusted
        }
        // Exit 0 but a descendant may still hold stdout: kill the group so the reader cannot block the gate.
        unsafe { libc::killpg(child.id() as libc::pid_t, libc::SIGKILL) };
        let text = reader.join().unwrap_or_default();
        serde_json::from_str::<serde_json::Value>(text.trim())
            .ok()
            .and_then(|v| v.get("allow").and_then(|a| a.as_array().cloned()))
            .map(|a| {
                a.iter()
                    .filter_map(|c| c.as_str().map(String::from))
                    .collect()
            })
            .unwrap_or_default()
    })
}
