#![cfg(windows)]
#![allow(unsafe_op_in_unsafe_fn)]

use monio_native_client::{Client, ClientError, DataChannel};
use monio_native_core::capture::SyntheticProvider;
use monio_native_core::error::ErrorCode;
use monio_native_core::wire;
use monio_native_host::transport::connect_raw;
use monio_native_host::{Approve, HostConfig, RunningHost, start};
use serde_json::json;
use std::ffi::OsStr;
use std::io::{Read, Write};
use std::os::windows::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW,
    GetNamedSecurityInfoW, SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
};
use windows::Win32::Security::{
    ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation, DACL_SECURITY_INFORMATION,
    EqualSid, GetAce, GetAclInformation, GetSecurityDescriptorDacl, GetTokenInformation,
    PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_QUERY, TOKEN_USER, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_SHARE_NONE, MOVEFILE_REPLACE_EXISTING,
    MoveFileExW,
};
use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

struct Work(PathBuf);
impl Drop for Work {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn work_dir(tag: &str) -> (Work, PathBuf) {
    let w = std::env::temp_dir().join(format!("monio-ws1b-{tag}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&w);
    std::fs::create_dir_all(&w).unwrap();
    let rt = w.join("rt");
    (Work(w), rt)
}

fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

fn host_cfg(rt: &Path, preauth_ms: u64) -> HostConfig {
    HostConfig {
        runtime_dir: rt.to_path_buf(),
        approve: Approve::All,
        granted_capabilities: vec!["screen.read".into(), "audio.system".into(), "ui.act".into()],
        token: None,
        preauth_ms,
        lease_ms: 0,
        session_policy: None,
        target_policy: None,
        require_challenge: true,
        peer_requirement: None,
    }
}

fn start_lab(rt: &Path, preauth_ms: u64) -> RunningHost {
    start(
        host_cfg(rt, preauth_ms),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .unwrap()
}

fn rpc_code(e: ClientError) -> ErrorCode {
    match e {
        ClientError::Rpc(r) => r.code,
        other => panic!("expected Rpc error, got {other}"),
    }
}

fn current_user_sid() -> String {
    unsafe {
        let mut raw = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw).unwrap();
        let mut len = 0u32;
        let _ = GetTokenInformation(raw, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(raw, TokenUser, Some(buf.as_mut_ptr().cast()), len, &mut len).unwrap();
        let _ = CloseHandle(raw);
        let tu = &*(buf.as_ptr() as *const TOKEN_USER);
        let mut p = PWSTR::null();
        ConvertSidToStringSidW(tu.User.Sid, &mut p).unwrap();
        let mut n = 0usize;
        while *p.0.add(n) != 0 {
            n += 1;
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, n));
        let _ = LocalFree(Some(HLOCAL(p.0.cast())));
        s
    }
}

fn set_sddl_dacl_on_path(path: &Path, sddl: &str) {
    let w_sddl = wide(sddl);
    let w_path = wide(&path.to_string_lossy());
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(w_sddl.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .unwrap();
        let mut present = windows::Win32::Foundation::BOOL(0);
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = windows::Win32::Foundation::BOOL(0);
        GetSecurityDescriptorDacl(sd, &mut present, &mut pdacl, &mut defaulted).unwrap();
        let rc = SetNamedSecurityInfoW(
            PCWSTR(w_path.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(pdacl),
            None,
        );
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        assert_eq!(rc.0, 0, "SetNamedSecurityInfoW failed: {}", rc.0);
    }
}

#[ignore = "child-process helper invoked by win_ws1b tests"]
#[test]
fn win_ws1b_child_helper() {
    let role = std::env::var("MONIO_WS1B_ROLE").unwrap();
    match role.as_str() {
        "nc23_client_hang" => {
            let rt = PathBuf::from(std::env::var("MONIO_WS1B_RT").unwrap());
            let ready = PathBuf::from(std::env::var("MONIO_WS1B_READY").unwrap());
            let mut c = Client::connect(&rt, "nc23-child").unwrap();
            c.open_session().unwrap();
            let t = c.targets().unwrap().remove(0).target;
            c.pick(&t).unwrap();
            c.subscribe(&t, 30).unwrap();
            std::fs::write(&ready, b"subscribed").unwrap();
            std::thread::sleep(Duration::from_secs(30));
        }
        "ws5b_steal_ticket" => {
            let rt = PathBuf::from(std::env::var("MONIO_WS1B_RT").unwrap());
            let sub = std::env::var("MONIO_WS1B_SUB").unwrap();
            let ticket = std::env::var("MONIO_WS1B_TICKET").unwrap();
            let proof = std::env::var("MONIO_WS1B_PROOF").unwrap();
            let err = DataChannel::attach_with_proof(
                &rt.join("host.sock"),
                "capture",
                &sub,
                &ticket,
                &proof,
                64 * 1024 * 1024,
            )
            .err()
            .expect("different PID must not attach parent's subscription ticket");
            match err {
                ClientError::Rpc(r) => {
                    assert_eq!(r.code, ErrorCode::NotAuthorized);
                    assert_eq!(r.reason.as_deref(), Some("peerMismatch"));
                }
                other => panic!("expected Rpc NotAuthorized/peerMismatch, got {other:?}"),
            }
        }
        "ws5b_steal_snapshot" => {
            let rt = PathBuf::from(std::env::var("MONIO_WS1B_RT").unwrap());
            let snap_id = std::env::var("MONIO_WS1B_SNAP_ID").unwrap();
            let ticket = std::env::var("MONIO_WS1B_TICKET").unwrap();
            let proof = std::env::var("MONIO_WS1B_PROOF").unwrap();
            let err = monio_native_client::SnapshotChannel::attach_with_proof(
                &rt.join("host.sock"),
                &snap_id,
                &ticket,
                &proof,
            )
            .err()
            .expect("different PID must not attach parent's snapshot ticket even with valid proof");
            match err {
                ClientError::Rpc(r) => {
                    assert_eq!(r.code, ErrorCode::NotAuthorized);
                    assert_eq!(r.reason.as_deref(), Some("peerMismatch"));
                }
                other => panic!("expected Rpc NotAuthorized/peerMismatch, got {other:?}"),
            }
        }
        other => panic!("unknown MONIO_WS1B_ROLE: {other}"),
    }
}

#[test]
fn ws1b_nc_24a_40_silent_connections_and_valid_client_served() {
    let (_w, rt) = work_dir("nc24a");
    let _h = start_lab(&rt, 1000);

    let t0 = Instant::now();
    let mut conns = Vec::with_capacity(40);
    for _ in 0..40 {
        conns.push(connect_raw(&rt).unwrap());
    }

    // All 40 silent connections must be closed by 1.3 s (admit bounded by 1000 ms preauth).
    for (i, mut s) in conns.into_iter().enumerate() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(1400)));
        let mut buf = [0u8; 8];
        let r = s.read(&mut buf);
        assert!(
            matches!(r, Ok(0) | Err(_)),
            "silent connection {i} stayed open: {r:?}"
        );
        assert!(
            t0.elapsed() < Duration::from_millis(1450),
            "silent connection {i} closed too late: {:?}",
            t0.elapsed()
        );
    }

    // At ~1.5 s a valid client connects and is served cleanly.
    if t0.elapsed() < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(1500) - t0.elapsed());
    }
    let mut c = Client::connect(&rt, "nc24a-valid").unwrap();
    c.open_session().unwrap();
    assert_eq!(c.targets().unwrap().len(), 3);
}

#[test]
fn ws1b_nc_24b_40_partial_3byte_connections_and_valid_client_served() {
    let (_w, rt) = work_dir("nc24b");
    let _h = start_lab(&rt, 1000);

    let t0 = Instant::now();
    let mut conns = Vec::with_capacity(40);
    for _ in 0..40 {
        let mut s = connect_raw(&rt).unwrap();
        let _ = s.write_all(b"\x00\x00\x00");
        conns.push(s);
    }

    for (i, mut s) in conns.into_iter().enumerate() {
        let _ = s.set_read_timeout(Some(Duration::from_millis(1400)));
        let mut buf = [0u8; 8];
        let r = s.read(&mut buf);
        assert!(
            matches!(r, Ok(0) | Err(_)),
            "partial-3 connection {i} stayed open: {r:?}"
        );
        assert!(
            t0.elapsed() < Duration::from_millis(1450),
            "partial-3 connection {i} closed too late: {:?}",
            t0.elapsed()
        );
    }

    if t0.elapsed() < Duration::from_millis(1500) {
        std::thread::sleep(Duration::from_millis(1500) - t0.elapsed());
    }
    let mut c = Client::connect(&rt, "nc24b-valid").unwrap();
    c.open_session().unwrap();
    assert_eq!(c.targets().unwrap().len(), 3);
}

#[test]
fn ws1b_nc_24c_single_deadline_across_admit_and_hello() {
    let (_w, rt) = work_dir("nc24c");
    let _h = start_lab(&rt, 1000);

    let t0 = Instant::now();
    let mut s = connect_raw(&rt).unwrap();
    std::thread::sleep(Duration::from_millis(850));
    // Send 4-byte length prefix right before 1000 ms, then nothing for hello.
    s.write_all(&16u32.to_be_bytes()).unwrap();

    let _ = s.set_read_timeout(Some(Duration::from_millis(1000)));
    let mut buf = [0u8; 8];
    let r = s.read(&mut buf);
    let elapsed = t0.elapsed();
    assert!(matches!(r, Ok(0) | Err(_)));
    assert!(
        elapsed < Duration::from_millis(1350),
        "hello must share the single 1000 ms deadline with admit, closed at {elapsed:?}"
    );
}

#[test]
fn ws1b_t_shut_5_real_start_token_file_failure_and_restart() {
    let (_w, rt) = work_dir("tshut5");
    // Ensure runtime dir exists and pre-place `host.token.tmp` as a directory so
    // `write_token_file` fails AFTER `prepare_endpoint` + `bind_listener` published `host.endpoint`!
    std::fs::create_dir_all(rt.join("host.token.tmp")).unwrap();
    let ep = rt.join("host.endpoint");

    let err = start(
        host_cfg(&rt, 0),
        SyntheticProvider::lab(Duration::from_millis(5)),
    )
    .err()
    .expect("start() must fail when host.token.tmp is blocked");
    assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    assert!(!ep.exists(), "failed start must remove host.endpoint");
    assert!(!rt.join("host.token").exists());

    // Remove the injected fault and confirm a fresh host starts in the SAME directory.
    std::fs::remove_dir(rt.join("host.token.tmp")).unwrap();
    let h = start_lab(&rt, 0);
    let mut c = Client::connect(&rt, "tshut5-ok").unwrap();
    c.open_session().unwrap();
    h.shutdown();
}

#[test]
fn ws1b_nc_23_abrupt_client_process_kill_releases_session_and_rearms() {
    let (w, rt) = work_dir("nc23");
    let h = start_lab(&rt, 0);
    let exe = std::env::current_exe().unwrap();
    let ready = w.0.join("nc23.ready");

    let mut child = Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "win_ws1b_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1B_ROLE", "nc23_client_hang")
        .env("MONIO_WS1B_RT", &rt)
        .env("MONIO_WS1B_READY", &ready)
        .spawn()
        .unwrap();

    let dl = Instant::now() + Duration::from_secs(5);
    while !ready.exists() && Instant::now() < dl {
        if let Some(st) = child.try_wait().unwrap() {
            panic!("nc23 child exited unexpectedly: {st}");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    assert!(ready.exists(), "nc23 child did not subscribe in time");
    assert_eq!(h.hub.physical_captures_running(), 1);

    // Abruptly terminate client process (TerminateProcess) and verify host cleans up & stays usable.
    let _ = child.kill();
    let _ = child.wait();

    let release_dl = Instant::now() + Duration::from_secs(2);
    while h.hub.physical_captures_running() > 0 && Instant::now() < release_dl {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert_eq!(
        h.hub.physical_captures_running(),
        0,
        "abrupt client exit must release capture"
    );

    let mut c2 = Client::connect(&rt, "nc23-after").unwrap();
    c2.open_session().unwrap();
    h.shutdown();
}

#[test]
fn ws1b_client_rejects_untrusted_dir_endpoint_reparse_and_forged_identity() {
    let (w, rt) = work_dir("client-sec");
    let _h = start_lab(&rt, 0);

    // Positive control
    let c = Client::connect(&rt, "sec-ok").unwrap();
    drop(c);

    let ep_path = rt.join("host.endpoint");
    let orig_ep = std::fs::read(&ep_path).unwrap();
    let orig_json: serde_json::Value = serde_json::from_slice(&orig_ep).unwrap();

    // 1) Forged pid in host.endpoint -> refused before handshake
    let mut bad_pid = orig_json.clone();
    bad_pid["pid"] = json!(orig_json["pid"].as_u64().unwrap() + 10000);
    std::fs::write(&ep_path, serde_json::to_vec(&bad_pid).unwrap()).unwrap();
    let err = Client::connect(&rt, "bad-pid").err().unwrap();
    assert!(matches!(err, ClientError::Protocol(ref m) if m.contains("untrusted")));

    // 2) Forged createTime in host.endpoint -> refused before handshake
    let mut bad_ct = orig_json.clone();
    bad_ct["createTime"] = json!(orig_json["createTime"].as_u64().unwrap() + 1);
    std::fs::write(&ep_path, serde_json::to_vec(&bad_ct).unwrap()).unwrap();
    let err = Client::connect(&rt, "bad-ct").err().unwrap();
    assert!(matches!(err, ClientError::Protocol(ref m) if m.contains("untrusted")));

    // Restore valid endpoint
    std::fs::write(&ep_path, &orig_ep).unwrap();
    assert!(Client::connect(&rt, "restored-ok").is_ok());

    // 3) Reparse point (junction) runtime dir -> refused
    let junc = w.0.join("rt-junction");
    let mk = Command::new("cmd")
        .args([
            "/C",
            "mklink",
            "/J",
            junc.to_str().unwrap(),
            rt.to_str().unwrap(),
        ])
        .output()
        .unwrap();
    assert!(mk.status.success(), "mklink /J failed");
    let err = Client::connect(&junc, "junc").err().unwrap();
    assert!(matches!(err, ClientError::Protocol(ref m) if m.contains("reparse")));
    let _ = std::fs::remove_dir(&junc);

    let me = current_user_sid();

    // 4) Widened endpoint DACL (grants Everyone read) -> refused
    set_sddl_dacl_on_path(&ep_path, &format!("D:P(A;;FA;;;{me})(A;;GR;;;WD)"));
    let err = Client::connect(&rt, "wide-ep").err().unwrap();
    assert!(matches!(err, ClientError::Protocol(ref m) if m.contains("untrusted")));
    set_sddl_dacl_on_path(&ep_path, &format!("D:P(A;;FA;;;{me})"));

    // 5) Widened runtime_dir DACL (grants Everyone read) -> refused
    set_sddl_dacl_on_path(&rt, &format!("D:P(A;;FA;;;{me})(A;;GR;;;WD)"));
    let err = Client::connect(&rt, "wide-dir").err().unwrap();
    assert!(matches!(err, ClientError::Protocol(ref m) if m.contains("untrusted")));
    set_sddl_dacl_on_path(&rt, &format!("D:P(A;OICI;FA;;;{me})"));
}

#[test]
fn ws1b_unauthenticated_and_data_channel_fail_closed() {
    let (_w, rt) = work_dir("failclosed");
    let _h = start_lab(&rt, 0);

    // 1) Unauthenticated raw pipe cannot list targets (fatal -> closes connection)
    let mut raw = connect_raw(&rt).unwrap();
    wire::write_frame(
        &mut raw,
        br#"{"jsonrpc":"2.0","id":"1","method":"targets.list","params":{}}"#,
    )
    .unwrap();
    let r1: serde_json::Value =
        serde_json::from_slice(&wire::read_frame(&mut raw).unwrap().unwrap()).unwrap();
    assert_eq!(r1["error"]["data"]["code"], "notAuthorized");

    // 2) Fresh raw pipe cannot attach forged data-channel ticket (fails closed NotAuthorized).
    let mut raw2 = connect_raw(&rt).unwrap();
    wire::write_frame(
        &mut raw2,
        br#"{"jsonrpc":"2.0","id":"2","method":"data.attach","params":{"ticket":"forged"}}"#,
    )
    .unwrap();
    let r2: serde_json::Value =
        serde_json::from_slice(&wire::read_frame(&mut raw2).unwrap().unwrap()).unwrap();
    assert_eq!(r2["error"]["data"]["code"], "notAuthorized");

    // 3) W-S5b: authenticated same-PID client mints process-bound capture & audio data tickets,
    //    attaches once, streams data, and double-attach or forged attach fails closed NotAuthorized.
    let mut c = Client::connect(&rt, "dc-ws5b").unwrap();
    c.open_session_with(&[
        "metadata.list",
        "target.select",
        "screen.read",
        "audio.system",
    ])
    .unwrap();
    let t = c.targets().unwrap().remove(0).target;
    c.pick(&t).unwrap();
    let sub = c.subscribe(&t, 30).unwrap();
    let cap_ticket = c
        .call("capture.dataChannel", json!({"subscription": sub}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();

    let cap_proof =
        monio_native_core::protocol::proof(c.conn_key(), "capture", &[&sub, &cap_ticket]);
    let mut ch = DataChannel::attach_with_proof(
        &rt.join("host.sock"),
        "capture",
        &sub,
        &cap_ticket,
        &cap_proof,
        64 * 1024 * 1024,
    )
    .unwrap();
    let (meta, bytes) = ch.next(2000, None, false).unwrap();
    assert!(meta.seq >= 1 && !bytes.is_empty());

    // Double-attach of consumed ticket must fail closed.
    let err_dup = DataChannel::attach_with_proof(
        &rt.join("host.sock"),
        "capture",
        &sub,
        &cap_ticket,
        &cap_proof,
        64 * 1024 * 1024,
    )
    .err()
    .unwrap();
    assert_eq!(rpc_code(err_dup), ErrorCode::NotAuthorized);

    // Forged ticket fails closed.
    let err_attach = DataChannel::attach(&rt.join("host.sock"), "forged-ticket", 1024)
        .err()
        .unwrap();
    assert_eq!(rpc_code(err_attach), ErrorCode::NotAuthorized);

    // Cross-process wrong-PID negative control: a child process (different kernel PID, same user
    // and session) presenting a valid subscription ticket + proof is refused with peerMismatch AND
    // must NOT consume the parent's ticket.
    let sub_ticket2 = c
        .call("capture.dataChannel", json!({"subscription": sub}))
        .unwrap()["ticket"]
        .as_str()
        .unwrap()
        .to_string();
    let sub_proof2 =
        monio_native_core::protocol::proof(c.conn_key(), "capture", &[&sub, &sub_ticket2]);
    let exe = std::env::current_exe().unwrap();
    let steal = Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "win_ws1b_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1B_ROLE", "ws5b_steal_ticket")
        .env("MONIO_WS1B_RT", &rt)
        .env("MONIO_WS1B_SUB", &sub)
        .env("MONIO_WS1B_TICKET", &sub_ticket2)
        .env("MONIO_WS1B_PROOF", &sub_proof2)
        .output()
        .unwrap();
    assert!(
        steal.status.success(),
        "child peerMismatch negative-control helper failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&steal.stdout),
        String::from_utf8_lossy(&steal.stderr)
    );
    // Legitimate parent process can still attach the unburned ticket!
    let mut ch2 = DataChannel::attach_with_proof(
        &rt.join("host.sock"),
        "capture",
        &sub,
        &sub_ticket2,
        &sub_proof2,
        64 * 1024 * 1024,
    )
    .unwrap();
    assert!(ch2.next(2000, None, false).is_ok());

    #[cfg(feature = "audio")]
    {
        let asub = c.call("audio.subscribe", json!({})).unwrap()["subscription"]
            .as_str()
            .unwrap()
            .to_string();
        let aud_ticket = c
            .call("audio.dataChannel", json!({"subscription": asub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        let aud_proof =
            monio_native_core::protocol::proof(c.conn_key(), "audio", &[&asub, &aud_ticket]);
        let mut raw_aud = connect_raw(&rt).unwrap();
        wire::write_frame(
            &mut raw_aud,
            json!({
                "jsonrpc": "2.0",
                "id": "a1",
                "method": "data.attach",
                "params": {
                    "kind": "audio",
                    "subscription": asub,
                    "ticket": aud_ticket,
                    "proof": aud_proof,
                }
            })
            .to_string()
            .as_bytes(),
        )
        .unwrap();
        let ra: serde_json::Value =
            serde_json::from_slice(&wire::read_frame(&mut raw_aud).unwrap().unwrap()).unwrap();
        assert_eq!(ra["result"]["ok"], true);
    }
}

#[cfg(feature = "display")]
#[test]
fn ws5b_cross_process_snapshot_ticket_refused_with_peer_mismatch_even_with_valid_proof() {
    let (_w, rt) = work_dir("ws5b-snap-pid");
    let h = monio_native_host::start_with(
        HostConfig {
            runtime_dir: rt.clone(),
            approve: Approve::All,
            granted_capabilities: vec!["screen.display.read".into()],
            token: None,
            preauth_ms: 0,
            lease_ms: 0,
            session_policy: None,
            target_policy: None,
            require_challenge: true,
            peer_requirement: None,
        },
        SyntheticProvider::lab(Duration::from_millis(5)),
        monio_native_host::DesktopBackends {
            display: Some(std::sync::Arc::new(
                monio_native_core::display::SyntheticDisplays::lab(),
            )),
            ..Default::default()
        },
    )
    .unwrap();

    let mut c = Client::connect(&rt, "ws5b-snap-parent").unwrap();
    c.open_session_with(&["metadata.list", "screen.display.read"])
        .unwrap();
    c.call("display.pick", json!({"displayId": "3"})).unwrap();
    let meta = c
        .call(
            "display.snapshot",
            json!({"displayId": "3", "encoding": "bgra8-premul"}),
        )
        .unwrap();
    let snap_id = meta["snapshotId"].as_str().unwrap().to_string();
    let ticket = meta["ticket"].as_str().unwrap().to_string();
    let holder_proof =
        monio_native_core::protocol::proof(c.conn_key(), "snapshot", &[&snap_id, &ticket]);

    // Child process has a different kernel PID: even with the exact ticket + valid HMAC proof,
    // GetNamedPipeClientProcessId catches the mismatch and refuses with peerMismatch without burning.
    let exe = std::env::current_exe().unwrap();
    let steal = Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "win_ws1b_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1B_ROLE", "ws5b_steal_snapshot")
        .env("MONIO_WS1B_RT", &rt)
        .env("MONIO_WS1B_SNAP_ID", &snap_id)
        .env("MONIO_WS1B_TICKET", &ticket)
        .env("MONIO_WS1B_PROOF", &holder_proof)
        .output()
        .unwrap();
    assert!(
        steal.status.success(),
        "child snapshot peerMismatch helper failed:\nstdout: {}\nstderr: {}",
        String::from_utf8_lossy(&steal.stdout),
        String::from_utf8_lossy(&steal.stderr)
    );

    // Original owner process still attaches and reads the full payload cleanly.
    let payload = c
        .attach_snapshot(&snap_id, &ticket)
        .unwrap()
        .read(5000)
        .unwrap();
    assert_eq!(payload.bytes.len(), 160 * 100 * 4);

    // Double-attach fails closed.
    assert!(c.attach_snapshot(&snap_id, &ticket).is_err());

    drop(c);
    h.shutdown();
}

#[test]
fn ws1b_host_binary_stays_fail_closed_and_rejects_unapproved_flags() {
    let bin = env!("CARGO_BIN_EXE_monio-host");
    let (_w, rt) = work_dir("hostbin-fc");
    let rt_str = rt.to_str().unwrap();

    // Unapproved --token-handle and --allow-elevated must both be rejected as unknown args (exit 2).
    for (flag, val) in [("--token-handle", Some("12")), ("--allow-elevated", None)] {
        let mut args = vec!["--runtime-dir", rt_str, "--synthetic", flag];
        if let Some(v) = val {
            args.push(v);
        }
        let res = Command::new(bin).args(&args).output().unwrap();
        assert_eq!(res.status.code(), Some(2), "flag {flag} must exit 2");
        assert!(
            String::from_utf8_lossy(&res.stderr).contains(&format!("unknown argument {flag}")),
            "expected unknown argument for {flag}, got: {}",
            String::from_utf8_lossy(&res.stderr)
        );
    }

    // Missing --helper binary fails closed (exit 3, no artifacts).
    let out = Command::new(bin)
        .args([
            "--runtime-dir",
            rt_str,
            "--helper",
            r"C:\nonexistent\helper.exe",
        ])
        .output()
        .unwrap();
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("cannot start capture helper"));
    assert!(!rt.join("host.endpoint").exists());
    assert!(!rt.join("host.token").exists());
}

fn dacl_contains_only_sid(path: &Path, me_sid_str: &str) -> bool {
    let w_path = wide(&path.to_string_lossy());
    unsafe {
        let mut raw_tok = HANDLE::default();
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_tok).unwrap();
        let mut len = 0u32;
        let _ = GetTokenInformation(raw_tok, TokenUser, None, 0, &mut len);
        let mut buf = vec![0u8; len as usize];
        GetTokenInformation(
            raw_tok,
            TokenUser,
            Some(buf.as_mut_ptr().cast()),
            len,
            &mut len,
        )
        .unwrap();
        let _ = CloseHandle(raw_tok);
        let my_sid = (&*(buf.as_ptr() as *const TOKEN_USER)).User.Sid;

        let mut powner = PSID::default();
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let rc = GetNamedSecurityInfoW(
            PCWSTR(w_path.as_ptr()),
            SE_FILE_OBJECT,
            windows::Win32::Security::OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
            Some(&mut powner),
            None,
            Some(&mut pdacl),
            None,
            &mut psd,
        );
        assert_eq!(rc.0, 0);
        struct Guard(PSECURITY_DESCRIPTOR);
        impl Drop for Guard {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = LocalFree(Some(HLOCAL(self.0.0)));
                    }
                }
            }
        }
        let _g = Guard(psd);
        let mut op = PWSTR::null();
        ConvertSidToStringSidW(powner, &mut op).unwrap();
        let mut n = 0usize;
        while *op.0.add(n) != 0 {
            n += 1;
        }
        let owner_str = String::from_utf16_lossy(std::slice::from_raw_parts(op.0, n));
        let _ = LocalFree(Some(HLOCAL(op.0.cast())));
        if !owner_str.eq_ignore_ascii_case(me_sid_str) || pdacl.is_null() {
            return false;
        }
        let mut info = ACL_SIZE_INFORMATION::default();
        GetAclInformation(
            pdacl,
            (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
            AclSizeInformation,
        )
        .unwrap();
        if info.AceCount == 0 {
            return false;
        }
        for i in 0..info.AceCount {
            let mut pace: *mut std::ffi::c_void = std::ptr::null_mut();
            GetAce(pdacl, i, &mut pace).unwrap();
            let ace = &*(pace as *const ACCESS_ALLOWED_ACE);
            if ace.Header.AceType != 0 {
                return false;
            }
            let ace_sid = PSID((&ace.SidStart as *const u32).cast_mut().cast());
            if EqualSid(ace_sid, my_sid).is_err() {
                return false;
            }
        }
        true
    }
}

#[test]
fn ws1b_m2_preexisting_wide_temp_files_and_lock_acl_hardened_plus_nc() {
    let (_w, rt) = work_dir("m2-acl");
    std::fs::create_dir_all(&rt).unwrap();
    let me = current_user_sid();
    let wide_sddl = format!("O:{me}D:P(A;;FA;;;{me})(A;;GR;;;WD)");

    // Pre-plant Everyone-readable host.token.tmp, host.endpoint.tmp, and host.lock before start()!
    for name in ["host.token.tmp", "host.endpoint.tmp", "host.lock"] {
        let p = rt.join(name);
        std::fs::write(&p, b"preplanted-wide").unwrap();
        set_sddl_dacl_on_path(&p, &wide_sddl);
        assert!(
            !dacl_contains_only_sid(&p, &me),
            "precondition failed: {name} must start with Everyone ACE"
        );
    }

    let h = start_lab(&rt, 0);
    assert!(
        dacl_contains_only_sid(&rt.join("host.token"), &me),
        "M-2: host.token must have user-only DACL despite pre-planted host.token.tmp"
    );
    assert!(
        dacl_contains_only_sid(&rt.join("host.endpoint"), &me),
        "M-2: host.endpoint must have user-only DACL despite pre-planted host.endpoint.tmp"
    );
    assert!(
        dacl_contains_only_sid(&rt.join("host.lock"), &me),
        "M-2: host.lock must be hardened to user-only DACL"
    );
    assert!(Client::connect(&rt, "m2-ok").is_ok());
    h.shutdown();

    // Negative control (M-2c): opening a pre-existing Everyone-readable temp file with
    // CREATE_ALWAYS (old 928dd4b3 behavior) + MoveFileExW keeps the Everyone ACE on target!
    let nc_tmp = _w.0.join("nc.token.tmp");
    let nc_target = _w.0.join("nc.token");
    std::fs::write(&nc_tmp, b"old-wide").unwrap();
    set_sddl_dacl_on_path(&nc_tmp, &wide_sddl);

    let prot_sddl = format!("O:{me}D:P(A;;FA;;;{me})");
    let w_prot = wide(&prot_sddl);
    let w_nc_tmp = wide(&nc_tmp.to_string_lossy());
    let w_nc_tgt = wide(&nc_target.to_string_lossy());
    unsafe {
        let mut sd = PSECURITY_DESCRIPTOR::default();
        ConvertStringSecurityDescriptorToSecurityDescriptorW(
            PCWSTR(w_prot.as_ptr()),
            SDDL_REVISION_1,
            &mut sd,
            None,
        )
        .unwrap();
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: sd.0,
            bInheritHandle: false.into(),
        };
        let fh = CreateFileW(
            PCWSTR(w_nc_tmp.as_ptr()),
            windows::Win32::Foundation::GENERIC_WRITE.0,
            FILE_SHARE_NONE,
            Some(&sa),
            CREATE_ALWAYS,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
        .unwrap();
        let _ = CloseHandle(fh);
        let _ = LocalFree(Some(HLOCAL(sd.0)));
        MoveFileExW(
            PCWSTR(w_nc_tmp.as_ptr()),
            PCWSTR(w_nc_tgt.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
        .unwrap();
    }
    assert!(
        !dacl_contains_only_sid(&nc_target, &me),
        "M-2c: CREATE_ALWAYS on pre-existing wide file must retain Everyone ACE (caught!)"
    );
}
