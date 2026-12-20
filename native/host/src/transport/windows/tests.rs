use super::admit::{AdmitRefusal, admit_with_facts, evaluate_client_token};
use super::pipe::{PIPE_BUFFER_BYTES, PIPE_POOL, PipeStream};
use super::pool::{PipePoolListener, SlotDropAudit};
use super::security::{
    HostTokenFacts, apply_hardened_pipe_dacl, build_pipe_init_sddl, build_pipe_sddl,
    create_non_inheritable_event, create_pipe_instance, create_pipe_instance_with_flags,
    host_facts_from_current_process, parse_sddl, read_pipe_dacl_sddl, sid_to_string,
};
use super::{OwnedHandle, wide};
use monio_native_core::wire;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, mpsc};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_IO_PENDING, ERROR_PIPE_BUSY,
    ERROR_PIPE_CONNECTED, ERROR_SHARING_VIOLATION, ERROR_SUCCESS, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HANDLE, HANDLE_FLAG_INHERIT, HLOCAL, LocalFree, STATUS_INVALID_HANDLE,
    STATUS_PENDING, SetHandleInformation, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Security::Authorization::{
    ConvertStringSidToSidW, GetSecurityInfo, SE_KERNEL_OBJECT, SetSecurityInfo,
};
use windows::Win32::Security::{
    ACL, CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, CreateWellKnownSid,
    DACL_SECURITY_INFORMATION, DuplicateToken, DuplicateTokenEx, GetAce, GetAclInformation,
    GetSecurityDescriptorControl, GetSecurityDescriptorSacl, LABEL_SECURITY_INFORMATION, LUA_TOKEN,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE, SecurityIdentification, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel, TokenPrimary, WRITE_RESTRICTED, WinBuiltinUsersSid,
    WinLowLabelSid, WinWorldSid,
};
use windows::Win32::Storage::FileSystem::{
    CREATE_ALWAYS, CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAG_FIRST_PIPE_INSTANCE,
    FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_DELETE, FILE_SHARE_NONE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, OPEN_EXISTING, PIPE_ACCESS_DUPLEX, SECURITY_ANONYMOUS,
    SECURITY_SQOS_PRESENT, WRITE_DAC,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{
    ConnectNamedPipe, CreateNamedPipeW, GetNamedPipeInfo, NAMED_PIPE_MODE, PIPE_READMODE_BYTE,
    PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CREATE_UNICODE_ENVIRONMENT, CreateProcessAsUserW, CreateProcessW,
    GetCurrentProcess, GetExitCodeProcess, OpenProcess, OpenProcessToken, PROCESS_INFORMATION,
    PROCESS_QUERY_LIMITED_INFORMATION, PROCESS_TERMINATE, ProcessStrictHandleCheckPolicy,
    STARTF_USESHOWWINDOW, STARTUPINFOW, SetProcessMitigationPolicy, TerminateProcess,
    WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

#[link(name = "kernel32")]
unsafe extern "system" {
    fn SetErrorMode(u_mode: u32) -> u32;
}

static PIPE_SEQ: AtomicU64 = AtomicU64::new(1);

fn unique_test_pipe(tag: &str) -> String {
    let n = PIPE_SEQ.fetch_add(1, Ordering::Relaxed);
    format!(r"\\.\pipe\monio-ws1a-test-{tag}-{}-{n}", std::process::id())
}

fn connect_pipe_server(h: &OwnedHandle) {
    let ev = create_non_inheritable_event(true, false).unwrap();
    let mut ov = OVERLAPPED {
        hEvent: ev.raw(),
        ..Default::default()
    };
    unsafe {
        if ConnectNamedPipe(h.raw(), Some(&mut ov)).is_err() {
            let err = GetLastError();
            if err == ERROR_IO_PENDING {
                let w = WaitForSingleObject(ev.raw(), 5000);
                assert_eq!(w, WAIT_OBJECT_0, "ConnectNamedPipe wait timed out");
                let mut tr = 0u32;
                GetOverlappedResult(h.raw(), &ov, &mut tr, true).unwrap();
            } else {
                assert_eq!(err, ERROR_PIPE_CONNECTED, "ConnectNamedPipe err={err:?}");
            }
        }
    }
}

fn open_client_handle(pipe_name: &str, extra_flags: u32) -> OwnedHandle {
    let w = wide(pipe_name);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: false.into(),
    };
    let h = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&sa),
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | extra_flags),
            None,
        )
        .expect("CreateFileW client")
    };
    OwnedHandle::new(h)
}

fn write_all_sync_handle(h: HANDLE, bytes: &[u8]) {
    let mut off = 0usize;
    while off < bytes.len() {
        let mut w = 0u32;
        unsafe {
            windows::Win32::Storage::FileSystem::WriteFile(
                h,
                Some(&bytes[off..]),
                Some(&mut w),
                None,
            )
            .expect("WriteFile client");
        }
        off += w as usize;
    }
}

fn read_all_sync_handle(h: HANDLE, buf: &mut [u8]) -> usize {
    let mut total = 0usize;
    while total < buf.len() {
        let mut n = 0u32;
        let r = unsafe {
            windows::Win32::Storage::FileSystem::ReadFile(
                h,
                Some(&mut buf[total..]),
                Some(&mut n),
                None,
            )
        };
        if r.is_err() || n == 0 {
            break;
        }
        total += n as usize;
    }
    total
}

fn spawn_pipe_pair(tag: &str, sddl: &str, client_flags: u32) -> (String, PipeStream, OwnedHandle) {
    let name = unique_test_pipe(tag);
    let srv_h = create_pipe_instance(&name, true, PIPE_POOL, sddl, PIPE_BUFFER_BYTES).unwrap();
    let name_c = name.clone();
    let cli_th = std::thread::spawn(move || open_client_handle(&name_c, client_flags));
    connect_pipe_server(&srv_h);
    let cli_h = cli_th.join().unwrap();
    let stream = PipeStream::new_standalone(srv_h).unwrap();
    (name, stream, cli_h)
}

fn bind_pool_two_phase(
    pipe_name: &str,
    hardened_sddl: &str,
    pool_size: u32,
    lock_file: Option<OwnedHandle>,
) -> std::io::Result<(PipePoolListener, super::pool::PoolLock)> {
    let facts = host_facts_from_current_process().unwrap();
    let init_sddl = build_pipe_init_sddl(&facts);
    PipePoolListener::bind(pipe_name, &init_sddl, hardened_sddl, pool_size, lock_file)
}

#[test]
fn ws1a_host_facts_has_logon_sid_and_sddl_omits_group() {
    let facts = host_facts_from_current_process().unwrap();
    assert!(facts.user_sid.starts_with("S-1-5-"));
    assert!(facts.logon_sid.starts_with("S-1-5-5-"));
    let sddl = build_pipe_sddl(&facts);
    assert!(sddl.contains(&format!("O:{}D:P", facts.user_sid)));
    assert!(sddl.contains(&format!("(A;;0x0012019B;;;{})", facts.logon_sid)));
    assert!(sddl.contains("(A;;RC;;;OW)S:(ML;;NWNR;;;ME)"));
    assert!(!sddl.contains("0x0012019F"));
    assert!(!sddl.contains("G:"));
    let init_sddl = build_pipe_init_sddl(&facts);
    assert!(init_sddl.contains(&format!("O:{}D:P", facts.user_sid)));
    assert!(init_sddl.contains(&format!("(A;;0x0012019F;;;{})", facts.logon_sid)));
    assert!(!init_sddl.contains("(A;;RC;;;OW)"));
    assert!(!init_sddl.contains("G:"));
}

#[test]
fn ws1a_sd_has_protected_logon_sid_owner_rights_and_me_label() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("sd");
    let srv = create_pipe_instance(&name, true, PIPE_POOL, &sddl, PIPE_BUFFER_BYTES).unwrap();
    assert!(srv.is_non_inheritable());

    unsafe {
        let mut powner = PSID::default();
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut psacl: *mut ACL = std::ptr::null_mut();
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let rc = GetSecurityInfo(
            srv.raw(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION | LABEL_SECURITY_INFORMATION,
            Some(&mut powner),
            None,
            Some(&mut pdacl),
            Some(&mut psacl),
            Some(&mut psd),
        );
        assert_eq!(rc.0, 0);
        assert_eq!(sid_to_string(powner).unwrap(), facts.user_sid);

        let mut ctrl = 0u16;
        let mut rev = 0u32;
        GetSecurityDescriptorControl(psd, &mut ctrl, &mut rev).unwrap();
        assert_ne!(ctrl & 0x1000, 0, "SE_DACL_PROTECTED must be set");

        let mut dacl_info = windows::Win32::Security::ACL_SIZE_INFORMATION::default();
        GetAclInformation(
            pdacl,
            (&mut dacl_info as *mut windows::Win32::Security::ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of_val(&dacl_info) as u32,
            windows::Win32::Security::AclSizeInformation,
        )
        .unwrap();
        assert_eq!(dacl_info.AceCount, 2, "exactly logon-SID + OW ACEs");

        let mut sacl_info = windows::Win32::Security::ACL_SIZE_INFORMATION::default();
        GetAclInformation(
            psacl,
            (&mut sacl_info as *mut windows::Win32::Security::ACL_SIZE_INFORMATION).cast(),
            std::mem::size_of_val(&sacl_info) as u32,
            windows::Win32::Security::AclSizeInformation,
        )
        .unwrap();
        assert_eq!(sacl_info.AceCount, 1, "exactly one mandatory label ACE");
        let mut pace: *mut std::ffi::c_void = std::ptr::null_mut();
        GetAce(psacl, 0, &mut pace).unwrap();
        let ml = &*(pace as *const SYSTEM_MANDATORY_LABEL_ACE);
        assert_eq!(ml.Header.AceType, 0x11, "SYSTEM_MANDATORY_LABEL_ACE_TYPE");
        assert_eq!(ml.Mask, 0x3, "NW | NR");
        let label_sid =
            sid_to_string(PSID((&ml.SidStart as *const u32).cast_mut().cast())).unwrap();
        assert_eq!(label_sid, "S-1-16-8192", "Medium mandatory label");

        let mut mode = NAMED_PIPE_MODE(0);
        let mut max_inst = 0u32;
        GetNamedPipeInfo(srv.raw(), Some(&mut mode), None, None, Some(&mut max_inst)).unwrap();
        assert_eq!(max_inst, PIPE_POOL);
        assert_ne!(mode.0 & 0x0000_0008, 0, "PIPE_REJECT_REMOTE_CLIENTS");

        let _ = LocalFree(Some(HLOCAL(psd.0)));
    }

    // NC-11: second first-instance create on the same name fails with AddrInUse
    let dup = create_pipe_instance(&name, true, PIPE_POOL, &sddl, PIPE_BUFFER_BYTES)
        .err()
        .expect("duplicate first-instance must fail");
    assert_eq!(dup.kind(), ErrorKind::AddrInUse);
}

#[test]
fn ws1a_admit_accepts_uac_filtered_token_and_preserves_4byte_prefix() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let (_name, mut srv, cli) = spawn_pipe_pair("admit-ok", &sddl, 0);

    // Client writes a complete framed payload in a single WriteFile (TS/Node style).
    let body = br#"{"jsonrpc":"2.0","id":"1","method":"host.challenge","params":{}}"#;
    let mut framed = Vec::with_capacity(4 + body.len());
    framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
    framed.extend_from_slice(body);
    write_all_sync_handle(cli.raw(), &framed);

    let due = Instant::now() + Duration::from_secs(2);
    assert_eq!(admit_with_facts(&mut srv, due, &facts), Ok(()));

    let got = wire::read_frame(&mut srv)
        .expect("read_frame after admit")
        .expect("non-EOF frame");
    assert_eq!(got.as_slice(), body);
}

#[test]
fn ws1a_admit_preauth_deadline_cuts_off_silent_partial_and_shutdown() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);

    // 1) NC-24a: silent client (0 bytes)
    let (_n1, mut s1, _c1) = spawn_pipe_pair("silent", &sddl, 0);
    let t0 = Instant::now();
    let r1 = admit_with_facts(&mut s1, t0 + Duration::from_millis(120), &facts);
    assert_eq!(r1, Err(AdmitRefusal::PreauthTimeout));
    assert!(t0.elapsed() < Duration::from_millis(500));

    // 2) NC-24b: partial 3-byte client
    let (_n2, mut s2, c2) = spawn_pipe_pair("partial3", &sddl, 0);
    write_all_sync_handle(c2.raw(), b"\x00\x00\x00");
    let t1 = Instant::now();
    let r2 = admit_with_facts(&mut s2, t1 + Duration::from_millis(120), &facts);
    assert_eq!(r2, Err(AdmitRefusal::PreauthTimeout));
    assert!(t1.elapsed() < Duration::from_millis(500));

    // 3) NC-24b-trickle: byte-by-byte slow client (1 byte every 40 ms for 600 ms) cannot reset single `due`
    let (_n_tr, mut s_tr, c_tr) = spawn_pipe_pair("trickle", &sddl, 0);
    let trickle_th = std::thread::spawn(move || {
        for _ in 0..15 {
            std::thread::sleep(Duration::from_millis(40));
            let mut w = 0u32;
            let ok = unsafe {
                windows::Win32::Storage::FileSystem::WriteFile(
                    c_tr.raw(),
                    Some(b"\x00"),
                    Some(&mut w),
                    None,
                )
            };
            if ok.is_err() {
                break;
            }
        }
    });
    let t_tr = Instant::now();
    let r_tr = admit_with_facts(&mut s_tr, t_tr + Duration::from_millis(120), &facts);
    assert_eq!(r_tr, Err(AdmitRefusal::PreauthTimeout));
    assert!(
        t_tr.elapsed() < Duration::from_millis(350),
        "trickle client pushed deadline out to {:?}",
        t_tr.elapsed()
    );
    trickle_th.join().unwrap();

    // 4) NC-24d: shutdown while waiting in admit
    let (_n3, mut s3, _c3) = spawn_pipe_pair("stop-admit", &sddl, 0);
    let s3_clone = s3.try_clone().unwrap();
    let killer = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(60));
        s3_clone.shutdown(std::net::Shutdown::Both).unwrap();
    });
    let t2 = Instant::now();
    let r3 = admit_with_facts(&mut s3, t2 + Duration::from_secs(5), &facts);
    killer.join().unwrap();
    assert_eq!(r3, Err(AdmitRefusal::ReadPrefixFailed));
    assert!(t2.elapsed() < Duration::from_millis(500));
}

#[test]
fn ws1a_admit_refuses_anonymous_sqos() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let (_n, mut srv, cli) = spawn_pipe_pair(
        "anon",
        &sddl,
        SECURITY_SQOS_PRESENT.0 | SECURITY_ANONYMOUS.0,
    );
    write_all_sync_handle(cli.raw(), b"\x00\x00\x00\x01");
    let res = admit_with_facts(&mut srv, Instant::now() + Duration::from_secs(2), &facts);
    assert!(
        matches!(
            res,
            Err(AdmitRefusal::OpenThreadTokenFailed | AdmitRefusal::AnonymousOrLowImpersonation)
        ),
        "unexpected result for anonymous client: {res:?}"
    );
}

#[test]
fn ws1a_admit_refuses_restricting_sid_and_wrong_user() {
    let facts = host_facts_from_current_process().unwrap();

    // Token check unit controls (O-01 + LUA_TOKEN + synthetic wrong user)
    unsafe {
        let mut ptok = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut ptok,
        )
        .unwrap();
        let ptok = OwnedHandle::new(ptok);

        // Positive control: LUA_TOKEN is accepted (no restricting SIDs)
        let mut lua_raw = HANDLE::default();
        CreateRestrictedToken(ptok.raw(), LUA_TOKEN, None, None, None, &mut lua_raw).unwrap();
        let lua_raw = OwnedHandle::new(lua_raw);
        let mut lua_imp = HANDLE::default();
        DuplicateToken(lua_raw.raw(), SecurityIdentification, &mut lua_imp).unwrap();
        let lua_imp = OwnedHandle::new(lua_imp);
        assert_eq!(evaluate_client_token(lua_imp.raw(), &facts), Ok(()));

        // Negative control (O-01): token with restricting SID S-1-1-0 is refused
        let mut world = [0u8; 64];
        let mut wlen = world.len() as u32;
        CreateWellKnownSid(
            WinWorldSid,
            None,
            Some(PSID(world.as_mut_ptr().cast())),
            &mut wlen,
        )
        .unwrap();
        let sids = [SID_AND_ATTRIBUTES {
            Sid: PSID(world.as_mut_ptr().cast()),
            Attributes: 0,
        }];
        let mut rtok = HANDLE::default();
        CreateRestrictedToken(
            ptok.raw(),
            CREATE_RESTRICTED_TOKEN_FLAGS(0),
            None,
            None,
            Some(&sids),
            &mut rtok,
        )
        .unwrap();
        let rtok = OwnedHandle::new(rtok);
        let mut rimp = HANDLE::default();
        DuplicateToken(rtok.raw(), SecurityIdentification, &mut rimp).unwrap();
        let rimp = OwnedHandle::new(rimp);
        assert_eq!(
            evaluate_client_token(rimp.raw(), &facts),
            Err(AdmitRefusal::RestrictedToken)
        );
    }

    // Wrong user SID in host facts -> UserSidMismatch over real pipe
    let real_sddl = build_pipe_sddl(&facts);
    let (_n2, mut s2, c2) = spawn_pipe_pair("user-nc", &real_sddl, 0);
    write_all_sync_handle(c2.raw(), b"\x00\x00\x00\x01");
    let wrong_user = HostTokenFacts {
        user_sid: "S-1-5-21-1-2-3-9999".into(),
        logon_sid: facts.logon_sid.clone(),
        session_id: facts.session_id,
    };
    assert_eq!(
        admit_with_facts(
            &mut s2,
            Instant::now() + Duration::from_secs(2),
            &wrong_user
        ),
        Err(AdmitRefusal::UserSidMismatch)
    );
}

/// SIMULATED+LOCAL-KERNEL (v0.4 §2.1 NC-1s-sim): real pipe and real client token, with an
/// invented host logon SID in `HostTokenFacts`. Must NOT be reported as a two-logon measurement.
#[test]
fn nc_1s_sim_other_logon_is_refused() {
    let facts = host_facts_from_current_process().unwrap();
    let real_sddl = build_pipe_sddl(&facts);
    let (_n1, mut s1, c1) = spawn_pipe_pair("nc1s-sim", &real_sddl, 0);
    write_all_sync_handle(c1.raw(), b"\x00\x00\x00\x01");
    let wrong_logon = HostTokenFacts {
        user_sid: facts.user_sid.clone(),
        logon_sid: "S-1-5-5-0-99999999".into(),
        session_id: facts.session_id,
    };
    assert_eq!(
        admit_with_facts(
            &mut s1,
            Instant::now() + Duration::from_secs(2),
            &wrong_logon
        ),
        Err(AdmitRefusal::LogonSidMismatch)
    );
    println!("NC-1s-sim: SIMULATED+LOCAL-KERNEL refused with LogonSidMismatch");
}

/// LOCAL-KERNEL positive control for NC-1s-sim (v0.4 §2.1 NC-1s-simp).
#[test]
fn nc_1s_simp_same_logon_is_accepted() {
    let facts = host_facts_from_current_process().unwrap();
    let real_sddl = build_pipe_sddl(&facts);
    let (_n1, mut s1, c1) = spawn_pipe_pair("nc1s-simp", &real_sddl, 0);
    write_all_sync_handle(c1.raw(), b"\x00\x00\x00\x01");
    assert_eq!(
        admit_with_facts(&mut s1, Instant::now() + Duration::from_secs(2), &facts),
        Ok(())
    );
    println!("NC-1s-simp: LOCAL-KERNEL accepted same logon");
}

fn spawn_child_with_primary_token(
    primary: HANDLE,
    role: &str,
    extra_env: &[(&str, &str)],
) -> PROCESS_INFORMATION {
    let exe = std::env::current_exe().unwrap();
    let cmd = format!(
        "\"{}\" --ignored --exact transport::windows::tests::ws1a_child_helper --nocapture",
        exe.display()
    );
    let mut wcmd = wide(&cmd);
    let mut env_str = format!("MONIO_WS1A_CHILD_ROLE={role}\0");
    for (k, v) in extra_env {
        env_str.push_str(&format!("{k}={v}\0"));
    }
    let env_block = wide(&env_str);
    let si = STARTUPINFOW {
        cb: std::mem::size_of::<STARTUPINFOW>() as u32,
        dwFlags: STARTF_USESHOWWINDOW,
        ..Default::default()
    };
    let mut pi = PROCESS_INFORMATION::default();
    unsafe {
        CreateProcessAsUserW(
            Some(primary),
            None,
            Some(PWSTR(wcmd.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr().cast()),
            None,
            &si,
            &mut pi,
        )
        .expect("CreateProcessAsUserW child")
    };
    pi
}

fn wait_and_assert_child_exit(pi: PROCESS_INFORMATION, expected_code: u32) {
    unsafe {
        let w = WaitForSingleObject(pi.hProcess, 10_000);
        assert_eq!(w, WAIT_OBJECT_0, "child process wait timed out");
        let mut code = 0xDEAD_BEEFu32;
        GetExitCodeProcess(pi.hProcess, &mut code).unwrap();
        let _ = CloseHandle(pi.hThread);
        let _ = CloseHandle(pi.hProcess);
        assert_eq!(code, expected_code, "unexpected child exit code {code:#x}");
    }
}

fn make_low_il_primary_token() -> OwnedHandle {
    unsafe {
        let mut ptok = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut ptok,
        )
        .unwrap();
        let ptok = OwnedHandle::new(ptok);
        let mut rtok = HANDLE::default();
        CreateRestrictedToken(
            ptok.raw(),
            CREATE_RESTRICTED_TOKEN_FLAGS(0),
            None,
            None,
            None,
            &mut rtok,
        )
        .unwrap();
        let rtok = OwnedHandle::new(rtok);
        let mut primary = HANDLE::default();
        DuplicateTokenEx(
            rtok.raw(),
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY | TOKEN_ADJUST_DEFAULT,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut primary,
        )
        .unwrap();
        let primary = OwnedHandle::new(primary);

        let mut low_sid = [0u8; 64];
        let mut low_len = low_sid.len() as u32;
        CreateWellKnownSid(
            WinLowLabelSid,
            None,
            Some(PSID(low_sid.as_mut_ptr().cast())),
            &mut low_len,
        )
        .unwrap();
        let tml = TOKEN_MANDATORY_LABEL {
            Label: SID_AND_ATTRIBUTES {
                Sid: PSID(low_sid.as_mut_ptr().cast()),
                Attributes: 0x0000_0020,
            },
        };
        SetTokenInformation(
            primary.raw(),
            TokenIntegrityLevel,
            (&tml as *const TOKEN_MANDATORY_LABEL).cast(),
            std::mem::size_of::<TOKEN_MANDATORY_LABEL>() as u32,
        )
        .unwrap();
        primary
    }
}

fn make_lua_primary_token() -> OwnedHandle {
    unsafe {
        let mut ptok = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut ptok,
        )
        .unwrap();
        let ptok = OwnedHandle::new(ptok);
        let mut lua_raw = HANDLE::default();
        CreateRestrictedToken(ptok.raw(), LUA_TOKEN, None, None, None, &mut lua_raw).unwrap();
        let lua_raw = OwnedHandle::new(lua_raw);
        let mut primary = HANDLE::default();
        DuplicateTokenEx(
            lua_raw.raw(),
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut primary,
        )
        .unwrap();
        OwnedHandle::new(primary)
    }
}

fn make_restricted_primary_token(
    facts: &HostTokenFacts,
    flags: CREATE_RESTRICTED_TOKEN_FLAGS,
) -> OwnedHandle {
    unsafe {
        let mut ptok = HANDLE::default();
        OpenProcessToken(
            GetCurrentProcess(),
            TOKEN_QUERY | TOKEN_DUPLICATE,
            &mut ptok,
        )
        .unwrap();
        let ptok = OwnedHandle::new(ptok);

        let w_user = wide(&facts.user_sid);
        let mut user_psid = PSID::default();
        ConvertStringSidToSidW(PCWSTR(w_user.as_ptr()), &mut user_psid).unwrap();

        let w_logon = wide(&facts.logon_sid);
        let mut logon_psid = PSID::default();
        ConvertStringSidToSidW(PCWSTR(w_logon.as_ptr()), &mut logon_psid).unwrap();

        let mut world = [0u8; 64];
        let mut wlen = world.len() as u32;
        CreateWellKnownSid(
            WinWorldSid,
            None,
            Some(PSID(world.as_mut_ptr().cast())),
            &mut wlen,
        )
        .unwrap();

        let mut users = [0u8; 64];
        let mut ulen = users.len() as u32;
        CreateWellKnownSid(
            WinBuiltinUsersSid,
            None,
            Some(PSID(users.as_mut_ptr().cast())),
            &mut ulen,
        )
        .unwrap();

        let sids = [
            SID_AND_ATTRIBUTES {
                Sid: user_psid,
                Attributes: 0,
            },
            SID_AND_ATTRIBUTES {
                Sid: logon_psid,
                Attributes: 0,
            },
            SID_AND_ATTRIBUTES {
                Sid: PSID(world.as_mut_ptr().cast()),
                Attributes: 0,
            },
            SID_AND_ATTRIBUTES {
                Sid: PSID(users.as_mut_ptr().cast()),
                Attributes: 0,
            },
        ];
        let mut rtok = HANDLE::default();
        let res = CreateRestrictedToken(ptok.raw(), flags, None, None, Some(&sids), &mut rtok);
        let _ = LocalFree(Some(HLOCAL(user_psid.0)));
        let _ = LocalFree(Some(HLOCAL(logon_psid.0)));
        res.unwrap();
        let rtok = OwnedHandle::new(rtok);

        let mut primary = HANDLE::default();
        DuplicateTokenEx(
            rtok.raw(),
            TOKEN_ASSIGN_PRIMARY | TOKEN_DUPLICATE | TOKEN_QUERY,
            None,
            SecurityIdentification,
            TokenPrimary,
            &mut primary,
        )
        .unwrap();
        OwnedHandle::new(primary)
    }
}

#[ignore = "child-process helper invoked by ws1a tests"]
#[test]
fn ws1a_child_helper() {
    let role = std::env::var("MONIO_WS1A_CHILD_ROLE").expect("MONIO_WS1A_CHILD_ROLE");
    match role.as_str() {
        "low_il_open_and_send" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let h = open_client_handle(&pipe_name, 0);
            write_all_sync_handle(h.raw(), b"\x00\x00\x00\x01");
            std::thread::sleep(Duration::from_millis(150));
        }
        "nc3_open_expect_denied" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let err = try_open_raw_client(&pipe_name).err();
            assert_eq!(
                err,
                Some(ERROR_ACCESS_DENIED.0),
                "NC-3 expected kernel ERROR_ACCESS_DENIED (5), got {err:?}"
            );
        }
        "lua_send_frame" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let h = open_client_handle(&pipe_name, 0);
            let body = br#"{"adm":"p1"}"#;
            let mut framed = Vec::with_capacity(4 + body.len());
            framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
            framed.extend_from_slice(body);
            write_all_sync_handle(h.raw(), &framed);
            std::thread::sleep(Duration::from_millis(150));
        }
        "restricted_open_and_send" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let h = try_open_raw_client(&pipe_name)
                .expect("step 1: restricted token open must succeed");
            write_all_sync_handle(h.raw(), b"\x00\x00\x00\x01");
            std::thread::sleep(Duration::from_millis(150));
        }
        "squatter_loop" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let ep = std::path::PathBuf::from(std::env::var("MONIO_WS1A_EP").unwrap());
            let out_path = std::env::var("MONIO_WS1A_OUT").unwrap();
            let dur_ms: u64 = std::env::var("MONIO_WS1A_DURATION_MS")
                .unwrap()
                .parse()
                .unwrap();
            let ready_path = std::env::var("MONIO_WS1A_READY").unwrap();
            std::fs::write(&ready_path, b"ready").unwrap();

            let mut attempts_while_ep = 0u64;
            let mut a_ok = 0u64;
            let mut b_ok = 0u64;
            let deadline = Instant::now() + Duration::from_millis(dur_ms);
            while Instant::now() < deadline {
                let existed_before = ep.exists();
                let ra = try_create_raw_pipe(&pipe_name, true, PIPE_POOL);
                let rb = try_create_raw_pipe(&pipe_name, false, PIPE_POOL);
                let existed_after = ep.exists();
                if existed_before && existed_after {
                    attempts_while_ep += 1;
                    if ra.is_ok() {
                        a_ok += 1;
                    }
                    if rb.is_ok() {
                        b_ok += 1;
                    }
                }
            }
            std::fs::write(&out_path, format!("{attempts_while_ep} {a_ok} {b_ok}")).unwrap();
        }
        "squatter_race_cycles" => {
            let ep = std::path::PathBuf::from(std::env::var("MONIO_WS1A_EP").unwrap());
            let out_path = std::env::var("MONIO_WS1A_OUT").unwrap();
            let stop_flag =
                std::path::PathBuf::from(std::env::var("MONIO_WS1A_STOP_FLAG").unwrap());
            let ready_path = std::env::var("MONIO_WS1A_READY").unwrap();
            std::fs::write(&ready_path, b"ready").unwrap();

            let mut attempts = 0u64;
            let mut violations = 0u64;
            while !stop_flag.exists() {
                let Ok(pname) = std::fs::read_to_string(&ep) else {
                    std::thread::yield_now();
                    continue;
                };
                if pname.is_empty() {
                    continue;
                }
                let ra = try_create_raw_pipe(&pname, true, PIPE_POOL);
                let rb = try_create_raw_pipe(&pname, false, PIPE_POOL);
                if std::fs::read_to_string(&ep).ok().as_deref() == Some(pname.as_str()) {
                    attempts += 1;
                    if ra.is_ok() || rb.is_ok() {
                        violations += 1;
                    }
                }
            }
            std::fs::write(&out_path, format!("{attempts} {violations}")).unwrap();
        }
        "tshut1_strict" | "tshut1c_strict_buggy" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let buggy = role == "tshut1c_strict_buggy";
            unsafe {
                SetErrorMode(0x0001 | 0x0002);
                let flags: u32 = 0x1 | 0x2;
                SetProcessMitigationPolicy(
                    ProcessStrictHandleCheckPolicy,
                    (&flags as *const u32).cast(),
                    std::mem::size_of::<u32>(),
                )
                .unwrap();
            }
            let facts = host_facts_from_current_process().unwrap();
            let sddl = build_pipe_sddl(&facts);
            let (listener, mut lock) =
                bind_pool_two_phase(&pipe_name, &sddl, PIPE_POOL, None).unwrap();
            let cli_blocked = open_client_handle(&pipe_name, 0);
            let stream_blocked = listener.accept().unwrap();
            if buggy {
                lock.set_test_buggy_close_all_on_stop(true);
            }
            let t0 = Instant::now();
            listener.stop(&mut lock);
            drop(listener);
            drop(lock);
            assert!(t0.elapsed() < Duration::from_secs(3));

            // Verify the in-use handle is still a live named pipe handle right after stop.
            unsafe {
                let mut mode = NAMED_PIPE_MODE(0);
                GetNamedPipeInfo(stream_blocked.handle(), Some(&mut mode), None, None, None)
                    .expect("in-use handle must remain valid past shutdown");
            }

            // Open 200 new event handles, then release the blocked stream, then verify all 200 work.
            let mut evs = Vec::with_capacity(200);
            for _ in 0..200 {
                evs.push(create_non_inheritable_event(true, false).unwrap());
            }
            stream_blocked.shutdown(std::net::Shutdown::Both).unwrap();
            drop(stream_blocked);
            drop(cli_blocked);

            for ev in &evs {
                unsafe {
                    windows::Win32::System::Threading::SetEvent(ev.raw()).unwrap();
                    assert_eq!(WaitForSingleObject(ev.raw(), 0), WAIT_OBJECT_0);
                }
            }
        }
        "nc12e_host" | "nc12ec_host_inheritable" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let out_path = std::env::var("MONIO_WS1A_OUT").unwrap();
            let make_inheritable = role == "nc12ec_host_inheritable";
            let facts = host_facts_from_current_process().unwrap();
            let sddl = build_pipe_sddl(&facts);
            let (listener, lock) = bind_pool_two_phase(&pipe_name, &sddl, PIPE_POOL, None).unwrap();
            let cli = open_client_handle(&pipe_name, 0);
            let stream = listener.accept().unwrap();
            if make_inheritable {
                unsafe {
                    SetHandleInformation(
                        stream.handle(),
                        HANDLE_FLAG_INHERIT.0,
                        HANDLE_FLAG_INHERIT,
                    )
                    .unwrap();
                }
            }
            let exe = std::env::current_exe().unwrap();
            let cmd = format!(
                "\"{}\" --ignored --exact transport::windows::tests::ws1a_child_helper --nocapture",
                exe.display()
            );
            let mut wcmd = wide(&cmd);
            let env_block = wide("MONIO_WS1A_CHILD_ROLE=sleeper\0");
            let si = STARTUPINFOW {
                cb: std::mem::size_of::<STARTUPINFOW>() as u32,
                dwFlags: STARTF_USESHOWWINDOW,
                ..Default::default()
            };
            let mut pi = PROCESS_INFORMATION::default();
            unsafe {
                CreateProcessW(
                    None,
                    Some(PWSTR(wcmd.as_mut_ptr())),
                    None,
                    None,
                    true, // bInheritHandles = TRUE!
                    CREATE_NO_WINDOW | CREATE_UNICODE_ENVIRONMENT,
                    Some(env_block.as_ptr().cast()),
                    None,
                    &si,
                    &mut pi,
                )
                .expect("CreateProcessW bInheritHandles=true");
                let _ = CloseHandle(pi.hThread);
                let _ = CloseHandle(pi.hProcess);
            }
            std::fs::write(&out_path, format!("{}", pi.dwProcessId)).unwrap();
            // Keep handles open until parent terminates us with TerminateProcess.
            std::thread::sleep(Duration::from_secs(30));
            drop((stream, cli, listener, lock));
        }
        "sleeper" => {
            std::thread::sleep(Duration::from_secs(30));
        }
        "nc2_write_dac_open" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let expect = std::env::var("MONIO_WS1A_EXPECT").unwrap();
            let res = try_open_raw_client_access(&pipe_name, WRITE_DAC.0);
            match expect.as_str() {
                "denied" => assert_eq!(
                    res.err(),
                    Some(ERROR_ACCESS_DENIED.0),
                    "NC-2 expected ERROR_ACCESS_DENIED (5) for WRITE_DAC"
                ),
                "ok" => assert!(
                    res.is_ok(),
                    "NC-2c expected WRITE_DAC open Ok without OW ACE, got err={:?}",
                    res.err()
                ),
                other => panic!("unknown MONIO_WS1A_EXPECT: {other}"),
            }
        }
        "mf7_broken_stderr" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let lock_path = std::env::var("MONIO_WS1A_LOCK").unwrap();
            let ep_path = std::path::PathBuf::from(std::env::var("MONIO_WS1A_EP").unwrap());
            let out_path = std::env::var("MONIO_WS1A_OUT").unwrap();
            let facts = host_facts_from_current_process().unwrap();
            let sddl = build_pipe_sddl(&facts);

            // Confirm parent closed stderr pipe read-end so stderr writes really fail.
            let stderr_write_err = std::io::stderr().write_all(b"mf7-probe\n").is_err();
            assert!(
                stderr_write_err,
                "MF-7 test precondition: stderr write must fail on broken pipe"
            );

            // Negative control (MF-7c): reproduce e64ae113 order (eprintln! BEFORE mem::forget)
            // on this broken stderr pipe -> must panic and release the guard instead of keeping it.
            struct NcLockGuard(Arc<std::sync::atomic::AtomicBool>);
            impl Drop for NcLockGuard {
                fn drop(&mut self) {
                    self.0.store(true, Ordering::SeqCst);
                }
            }
            struct NcDropper(Option<NcLockGuard>);
            impl Drop for NcDropper {
                fn drop(&mut self) {
                    eprintln!("monio-nc-should-panic-on-broken-stderr");
                    if let Some(g) = self.0.take() {
                        std::mem::forget(g);
                    }
                }
            }
            let nc_released = Arc::new(std::sync::atomic::AtomicBool::new(false));
            let nc_res = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                drop(NcDropper(Some(NcLockGuard(nc_released.clone()))));
            }));
            assert!(
                nc_res.is_err(),
                "MF-7c: eprintln! must panic on broken stderr"
            );
            assert!(
                nc_released.load(Ordering::SeqCst),
                "MF-7c: panic before mem::forget must drop lock guard"
            );

            // Positive test: PoolLock::drop with broken stderr + undeletable endpoint + 150 ms
            // join timeout MUST NOT panic, MUST retain all 48 handles, and MUST keep lock file.
            std::fs::write(&ep_path, b"undeletable").unwrap();
            let w_ep = wide(ep_path.to_str().unwrap());
            let ep_hold = unsafe {
                CreateFileW(
                    PCWSTR(w_ep.as_ptr()),
                    GENERIC_READ.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
                .unwrap()
            };
            let ep_hold = OwnedHandle::new(ep_hold);

            let w_lock = wide(&lock_path);
            let lf = unsafe {
                CreateFileW(
                    PCWSTR(w_lock.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_DELETE,
                    None,
                    CREATE_ALWAYS,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
                .unwrap()
            };
            let lf = OwnedHandle::new(lf);

            let (listener, mut lock) =
                bind_pool_two_phase(&pipe_name, &sddl, PIPE_POOL, Some(lf)).unwrap();
            lock.set_endpoint_path(ep_path.clone());
            let (stall_tx, stall_rx) = mpsc::channel();
            lock.core().set_test_stall_rx(stall_rx);
            lock.set_join_timeout(Duration::from_millis(150));
            let core_ref = lock.core().clone();

            drop(listener);
            drop(lock); // Exercises BOTH broken-stderr log sites (remove_endpoint_path + timeout)!

            assert!(core_ref.test_join_timed_out());
            assert_eq!(core_ref.open_handle_count(), PIPE_POOL as usize);

            // Lock file MUST still be held open by this process (ERROR_SHARING_VIOLATION = 32).
            let reopen_err = unsafe {
                CreateFileW(
                    PCWSTR(w_lock.as_ptr()),
                    GENERIC_READ.0 | GENERIC_WRITE.0,
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            }
            .err()
            .map(|e| e.code().0 as u32 & 0xFFFF);
            assert_eq!(reopen_err, Some(ERROR_SHARING_VIOLATION.0));

            let _ = std::fs::remove_file(&lock_path);
            drop(ep_hold);
            let _ = std::fs::remove_file(&ep_path);
            let _ = stall_tx.send(());
            std::fs::write(&out_path, b"OK").unwrap();
        }
        "b3_1_write_dac_race" => {
            let pipe_name = std::env::var("MONIO_WS1A_PIPE").unwrap();
            let ready_path = std::env::var("MONIO_WS1A_READY").unwrap();
            let go_path = std::path::PathBuf::from(std::env::var("MONIO_WS1A_GO").unwrap());
            let out_path = std::env::var("MONIO_WS1A_OUT").unwrap();
            let restore_sddl = std::env::var("MONIO_WS1A_SDDL").unwrap();
            let w_pipe = wide(&pipe_name);
            let h = unsafe {
                CreateFileW(
                    PCWSTR(w_pipe.as_ptr()),
                    0x0004_0000, // WRITE_DAC
                    FILE_SHARE_NONE,
                    None,
                    OPEN_EXISTING,
                    FILE_ATTRIBUTE_NORMAL,
                    None,
                )
            };
            match h {
                Ok(raw) => {
                    let owned = OwnedHandle::new(raw);
                    std::fs::write(&ready_path, b"OK").unwrap();
                    let dl = Instant::now() + Duration::from_secs(10);
                    while !go_path.exists() {
                        assert!(Instant::now() < dl, "b3_1_write_dac_race go timeout");
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    let rc = apply_hardened_pipe_dacl(owned.raw(), &restore_sddl)
                        .err()
                        .and_then(|e| e.raw_os_error())
                        .unwrap_or(0);
                    std::fs::write(&out_path, format!("ATTACK_RC={rc}")).unwrap();
                }
                Err(e) => {
                    let code = e.code().0 as u32 & 0xFFFF;
                    std::fs::write(&ready_path, format!("OPEN_ERR={code}")).unwrap();
                }
            }
        }
        other => panic!("unknown MONIO_WS1A_CHILD_ROLE: {other}"),
    }
}

#[test]
fn ws1a_admit_refuses_low_il_token() {
    let facts = host_facts_from_current_process().unwrap();
    // Test-only Low-IL descriptor so the Low-IL client passes kernel open and reaches admit.
    let low_sddl = format!(
        "O:{}D:(A;;0x0012019F;;;{})S:(ML;;NW;;;LW)",
        facts.user_sid, facts.logon_sid
    );
    let name = unique_test_pipe("lowil");
    let srv_h = create_pipe_instance(&name, true, 1, &low_sddl, PIPE_BUFFER_BYTES).unwrap();

    let _sd_keep = parse_sddl("S:(ML;;NW;;;LW)").unwrap();
    let primary = make_low_il_primary_token();
    let child_pi = spawn_child_with_primary_token(
        primary.raw(),
        "low_il_open_and_send",
        &[("MONIO_WS1A_PIPE", &name)],
    );

    connect_pipe_server(&srv_h);
    let mut stream = PipeStream::new_standalone(srv_h).unwrap();
    let res = admit_with_facts(&mut stream, Instant::now() + Duration::from_secs(3), &facts);

    wait_and_assert_child_exit(child_pi, 0);
    assert_eq!(res, Err(AdmitRefusal::LowIntegrity));
}

#[test]
fn ws1a_nc_3_normal_descriptor_kernel_rejects_low_il() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("nc3");
    let (listener, mut lock) = bind_pool_two_phase(&name, &sddl, PIPE_POOL, None).unwrap();

    let primary = make_low_il_primary_token();
    let child_pi = spawn_child_with_primary_token(
        primary.raw(),
        "nc3_open_expect_denied",
        &[("MONIO_WS1A_PIPE", &name)],
    );
    wait_and_assert_child_exit(child_pi, 0);

    let accept_res = listener.accept_timeout(Duration::from_millis(120));
    assert!(
        matches!(accept_res, Err(ref e) if e.kind() == ErrorKind::TimedOut),
        "admit must never be reached when kernel rejects Low IL"
    );
    listener.stop(&mut lock);
}

#[test]
fn ws1a_adm_p1_lua_token_accepted_over_pipe() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("admp1");
    let (listener, mut lock) = bind_pool_two_phase(&name, &sddl, PIPE_POOL, None).unwrap();

    let primary = make_lua_primary_token();
    let child_pi = spawn_child_with_primary_token(
        primary.raw(),
        "lua_send_frame",
        &[("MONIO_WS1A_PIPE", &name)],
    );

    let mut stream = listener.accept_timeout(Duration::from_secs(5)).unwrap();
    let res = admit_with_facts(&mut stream, Instant::now() + Duration::from_secs(3), &facts);
    assert_eq!(res, Ok(()), "ADM-P1 LUA_TOKEN must be accepted over pipe");
    let frame = wire::read_frame(&mut stream).unwrap().unwrap();
    assert_eq!(frame.as_slice(), br#"{"adm":"p1"}"#);

    wait_and_assert_child_exit(child_pi, 0);
    listener.stop(&mut lock);
}

#[test]
fn ws1a_nc_adm_6_restricted_sids_refused_over_pipe() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("ncadm6");
    let (listener, mut lock) = bind_pool_two_phase(&name, &sddl, PIPE_POOL, None).unwrap();

    let primary = make_restricted_primary_token(&facts, CREATE_RESTRICTED_TOKEN_FLAGS(0));
    let child_pi = spawn_child_with_primary_token(
        primary.raw(),
        "restricted_open_and_send",
        &[("MONIO_WS1A_PIPE", &name)],
    );

    let mut stream = match listener.accept_timeout(Duration::from_secs(3)) {
        Ok(s) => s,
        Err(e) => unsafe {
            WaitForSingleObject(child_pi.hProcess, 2000);
            let mut code = 0u32;
            let _ = GetExitCodeProcess(child_pi.hProcess, &mut code);
            panic!("NC-ADM-6 accept failed ({e}); child exit code={code:#x}");
        },
    };
    let res = admit_with_facts(&mut stream, Instant::now() + Duration::from_secs(3), &facts);
    wait_and_assert_child_exit(child_pi, 0);
    assert_eq!(res, Err(AdmitRefusal::RestrictedToken));
    listener.stop(&mut lock);
}

#[test]
fn ws1a_nc_adm_7_write_restricted_refused_over_pipe() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("ncadm7");
    let (listener, mut lock) = bind_pool_two_phase(&name, &sddl, PIPE_POOL, None).unwrap();

    let primary = make_restricted_primary_token(&facts, WRITE_RESTRICTED);
    let child_pi = spawn_child_with_primary_token(
        primary.raw(),
        "restricted_open_and_send",
        &[("MONIO_WS1A_PIPE", &name)],
    );

    let mut stream = listener.accept_timeout(Duration::from_secs(5)).unwrap();
    let res = admit_with_facts(&mut stream, Instant::now() + Duration::from_secs(3), &facts);
    wait_and_assert_child_exit(child_pi, 0);
    assert_eq!(res, Err(AdmitRefusal::RestrictedToken));
    listener.stop(&mut lock);
}

#[test]
fn ws1a_nc_adm_8_token_query_failure_refused_over_pipe() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let name = unique_test_pipe("ncadm8");
    let (listener, mut lock) = bind_pool_two_phase(&name, &sddl, PIPE_POOL, None).unwrap();

    // Positive control over same pool
    let cli_ok = open_client_handle(&name, 0);
    write_all_sync_handle(cli_ok.raw(), b"\x00\x00\x00\x01");
    let mut s_ok = listener.accept_timeout(Duration::from_secs(2)).unwrap();
    assert_eq!(
        admit_with_facts(&mut s_ok, Instant::now() + Duration::from_secs(2), &facts),
        Ok(())
    );
    drop(s_ok);
    drop(cli_ok);

    // Fault injection: TokenRestrictedSids query fails -> TokenQuery
    let cli_fail = open_client_handle(&name, 0);
    write_all_sync_handle(cli_fail.raw(), b"\x00\x00\x00\x01");
    let mut s_fail = listener.accept_timeout(Duration::from_secs(2)).unwrap();
    s_fail.set_fault_fail_restricted_query(true);
    assert_eq!(
        admit_with_facts(&mut s_fail, Instant::now() + Duration::from_secs(2), &facts),
        Err(AdmitRefusal::TokenQuery)
    );
    drop(s_fail);
    drop(cli_fail);
    listener.stop(&mut lock);
}

#[test]
fn ws1a_pipe_stream_shutdown_and_buffered_reply_and_eof() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);

    // 1) Shutdown cancels pending read (T-CLOSE-2 unit)
    let (_n1, mut s1, _c1) = spawn_pipe_pair("shut-pend", &sddl, 0);
    let s1_stop = s1.try_clone().unwrap();
    let th = std::thread::spawn(move || {
        let mut buf = [0u8; 16];
        s1.read(&mut buf)
    });
    std::thread::sleep(Duration::from_millis(50));
    let t0 = Instant::now();
    s1_stop.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(th.join().unwrap().unwrap(), 0);
    assert!(t0.elapsed() < Duration::from_secs(1));

    // 2) Shutdown before read is issued returns Ok(0) immediately (T-CLOSE-3)
    let (_n2, mut s2, _c2) = spawn_pipe_pair("shut-pre", &sddl, 0);
    s2.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(s2.read(&mut [0u8; 16]).unwrap(), 0);

    // 3) Buffered final reply survives shutdown(Both) (T-CLOSE-1 unit)
    let (_n3, mut s3, c3) = spawn_pipe_pair("shut-reply", &sddl, 0);
    let msg = b"{\"error\":\"notAuthorized\"}";
    s3.write_all(msg).unwrap();
    s3.shutdown(std::net::Shutdown::Both).unwrap();
    let mut got = vec![0u8; msg.len()];
    let n = read_all_sync_handle(c3.raw(), &mut got);
    assert_eq!(&got[..n], msg);

    // 4) Client close -> server read returns Ok(0) (EOF)
    let (_n4, mut s4, c4) = spawn_pipe_pair("eof", &sddl, 0);
    drop(c4);
    assert_eq!(s4.read(&mut [0u8; 8]).unwrap(), 0);
}

#[test]
fn ws1a_pipe_stream_16kib_per_chunk_timeout_and_stall_close() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let (_n, mut srv, cli) = spawn_pipe_pair("chunk-to", &sddl, 0);
    srv.set_write_timeout(Some(Duration::from_millis(250)))
        .unwrap();

    // 1) Slow but steady reader drains 64 KiB across four 16 KiB chunks without timing out
    let payload = vec![0x5Au8; 64 * 1024];
    let expected = payload.clone();
    let cli_raw = cli.raw().0 as usize;
    let reader = std::thread::spawn(move || {
        let h = HANDLE(cli_raw as *mut _);
        let mut out = vec![0u8; 64 * 1024];
        let mut off = 0usize;
        while off < out.len() {
            std::thread::sleep(Duration::from_millis(30));
            let chunk = (out.len() - off).min(16 * 1024);
            let got = read_all_sync_handle(h, &mut out[off..off + chunk]);
            assert_eq!(got, chunk);
            off += got;
        }
        out
    });
    srv.write_all(&payload).unwrap();
    assert_eq!(reader.join().unwrap(), expected);

    // 2) Stalled reader never drains -> write times out and closes stream
    let big_stall = vec![0xA5u8; 512 * 1024];
    let t0 = Instant::now();
    let err = srv.write_all(&big_stall).unwrap_err();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert!(t0.elapsed() < Duration::from_secs(3));
    let follow = srv.write(b"after-timeout").unwrap_err();
    assert_eq!(follow.kind(), ErrorKind::BrokenPipe);
    drop(cli);
}

#[test]
fn ws1a_t_close_4c_64kib_chunk_fails_slow_reader_where_16kib_passes() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let total_bytes = 256 * 1024usize;
    let payload: Vec<u8> = (0..total_bytes).map(|i| (i % 251) as u8).collect();

    // Positive control (16 KiB chunking): 100 KiB/s reader finishes 256 KiB within 300 ms/chunk timeout.
    {
        let (_n, mut srv, cli) = spawn_pipe_pair("tclose4-16k", &sddl, 0);
        srv.set_write_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        let expected = payload.clone();
        let cli_raw = cli.raw().0 as usize;
        let reader = std::thread::spawn(move || {
            let h = HANDLE(cli_raw as *mut _);
            let mut out = vec![0u8; total_bytes];
            let mut off = 0usize;
            while off < out.len() {
                std::thread::sleep(Duration::from_millis(20));
                let step = (out.len() - off).min(2 * 1024);
                let got = read_all_sync_handle(h, &mut out[off..off + step]);
                assert_eq!(got, step);
                off += got;
            }
            out
        });
        srv.write_all(&payload).unwrap();
        assert_eq!(reader.join().unwrap(), expected);
        drop(cli);
    }

    // Negative control (T-CLOSE-4c, 64 KiB chunking): same 100 KiB/s reader exceeds 300 ms per chunk -> TimedOut + closed.
    {
        let (_n, mut srv, cli) = spawn_pipe_pair("tclose4c-64k", &sddl, 0);
        srv.set_write_timeout(Some(Duration::from_millis(300)))
            .unwrap();
        srv.set_test_write_chunk_bytes(64 * 1024);
        let cli_raw = cli.raw().0 as usize;
        let stop_reader = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let sr = stop_reader.clone();
        let reader = std::thread::spawn(move || {
            let h = HANDLE(cli_raw as *mut _);
            let mut buf = [0u8; 2 * 1024];
            while !sr.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(20));
                let mut n = 0u32;
                let ok = unsafe {
                    windows::Win32::Storage::FileSystem::ReadFile(
                        h,
                        Some(&mut buf),
                        Some(&mut n),
                        None,
                    )
                };
                if ok.is_err() || n == 0 {
                    break;
                }
            }
        });

        let err = srv.write_all(&payload).unwrap_err();
        assert_eq!(err.kind(), ErrorKind::TimedOut);
        let follow = srv.write(b"after").unwrap_err();
        assert_eq!(follow.kind(), ErrorKind::BrokenPipe);
        stop_reader.store(true, Ordering::SeqCst);
        drop(srv);
        drop(cli);
        reader.join().unwrap();
    }
}

#[test]
fn ws1a_t_close_5_stalled_reader_after_100kib_disconnects() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let (_n, mut srv, cli) = spawn_pipe_pair("tclose5", &sddl, 0);
    srv.set_write_timeout(Some(Duration::from_millis(300)))
        .unwrap();

    let cli_raw = cli.raw().0 as usize;
    let (stalled_tx, stalled_rx) = mpsc::channel();
    let reader = std::thread::spawn(move || {
        let h = HANDLE(cli_raw as *mut _);
        let mut drained = vec![0u8; 100 * 1024];
        let got = read_all_sync_handle(h, &mut drained);
        assert_eq!(got, 100 * 1024);
        // Now stall completely while keeping handle open until server times out.
        let _ = stalled_rx.recv();
    });

    let big = vec![0x3Cu8; 512 * 1024];
    let t0 = Instant::now();
    let err = srv.write_all(&big).unwrap_err();
    let elapsed = t0.elapsed();
    assert_eq!(err.kind(), ErrorKind::TimedOut);
    assert!(
        elapsed >= Duration::from_millis(250) && elapsed < Duration::from_secs(2),
        "unexpected stall disconnect elapsed {elapsed:?}"
    );
    assert_eq!(
        srv.write(b"after-stall").unwrap_err().kind(),
        ErrorKind::BrokenPipe
    );

    let _ = stalled_tx.send(());
    reader.join().unwrap();
    drop(cli);
}

#[test]
fn ws1a_smb_loopback_remote_client_rejected_differential() {
    let facts = host_facts_from_current_process().unwrap();
    let perm_sddl = format!("O:{}D:(A;;GRGW;;;{})", facts.user_sid, facts.user_sid);

    let test_smb = |reject_remote: bool| -> Result<(), u32> {
        let suffix = format!(
            "monio-ws1a-smb-{}-{}",
            std::process::id(),
            PIPE_SEQ.fetch_add(1, Ordering::Relaxed)
        );
        let local_name = format!(r"\\.\pipe\{suffix}");
        let smb_name = format!(r"\\localhost\pipe\{suffix}");
        let srv_h = create_pipe_instance_with_flags(
            &local_name,
            true,
            1,
            &perm_sddl,
            PIPE_BUFFER_BYTES,
            reject_remote,
        )
        .unwrap();
        let ev = create_non_inheritable_event(true, false).unwrap();
        let mut ov = OVERLAPPED {
            hEvent: ev.raw(),
            ..Default::default()
        };
        unsafe {
            let _ = ConnectNamedPipe(srv_h.raw(), Some(&mut ov));
        }
        let wsmb = wide(&smb_name);
        let res = unsafe {
            CreateFileW(
                PCWSTR(wsmb.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_READ | FILE_SHARE_WRITE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        match res {
            Ok(h) => {
                unsafe {
                    let _ = CloseHandle(h);
                }
                Ok(())
            }
            Err(e) => Err(e.code().0 as u32 & 0xFFFF),
        }
    };

    match test_smb(false) {
        Ok(()) => {
            assert_eq!(
                test_smb(true),
                Err(5),
                "PIPE_REJECT_REMOTE_CLIENTS must refuse SMB loopback with ERROR_ACCESS_DENIED (5)"
            );
        }
        Err(e) => {
            eprintln!("BLOCKED: SMB loopback positive control unavailable on this host (err={e})");
        }
    }
}

fn try_create_raw_pipe(pipe_name: &str, first: bool, max_instances: u32) -> Result<(), u32> {
    let w = wide(pipe_name);
    let mut open_mode = FILE_FLAG_OVERLAPPED | PIPE_ACCESS_DUPLEX;
    if first {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(w.as_ptr()),
            open_mode,
            PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
            max_instances,
            PIPE_BUFFER_BYTES,
            PIPE_BUFFER_BYTES,
            0,
            None,
        )
    };
    if h == windows::Win32::Foundation::INVALID_HANDLE_VALUE {
        Err(unsafe { GetLastError().0 })
    } else {
        unsafe {
            let _ = CloseHandle(h);
        }
        Ok(())
    }
}

fn try_open_raw_client(pipe_name: &str) -> Result<OwnedHandle, u32> {
    try_open_raw_client_access(pipe_name, GENERIC_READ.0 | GENERIC_WRITE.0)
}

fn try_open_raw_client_access(pipe_name: &str, desired_access: u32) -> Result<OwnedHandle, u32> {
    let w = wide(pipe_name);
    let res = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            desired_access,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            None,
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            None,
        )
    };
    match res {
        Ok(h) => Ok(OwnedHandle::new(h)),
        Err(e) => Err(e.code().0 as u32 & 0xFFFF),
    }
}

#[test]
fn ws1a_pool_48_rejects_squatter_and_rearms_across_500_cycles() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let pname = unique_test_pipe("pool500");
    let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
    assert_eq!(listener.open_handle_count(), PIPE_POOL as usize);

    // NC-12a / P2-8: squatter fails with ERROR_ACCESS_DENIED (5) for BOTH FIRST_PIPE_INSTANCE
    // and ordinary CreateNamedPipeW once Phase-2 strips FILE_CREATE_PIPE_INSTANCE (0x0004).
    assert_eq!(
        try_create_raw_pipe(&pname, true, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );
    assert_eq!(
        try_create_raw_pipe(&pname, false, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );

    // NC-12b: 500 connect/disconnect cycles (half write+read reply, half send header+abrupt close)
    let pname_c = pname.clone();
    let cli_th = std::thread::spawn(move || {
        for i in 0..500u32 {
            // Retry briefly if all 48 instances are momentarily busy re-arming (R2-C-08).
            let deadline = Instant::now() + Duration::from_secs(2);
            let ch = loop {
                match try_open_raw_client(&pname_c) {
                    Ok(h) => break h,
                    Err(e) if e == ERROR_PIPE_BUSY.0 && Instant::now() < deadline => {
                        std::thread::sleep(Duration::from_millis(5));
                    }
                    Err(e) => panic!("client open failed at iter {i}: err={e}"),
                }
            };
            let tag = if i % 2 == 0 { b"EVEN" } else { b"ABRT" };
            write_all_sync_handle(ch.raw(), tag);
            if i % 2 == 0 {
                let mut ack = [0u8; 2];
                let n = read_all_sync_handle(ch.raw(), &mut ack);
                assert_eq!(&ack[..n], b"OK");
            }
            drop(ch);
        }
    });
    for _ in 0..500u32 {
        let mut s = listener.accept().unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).unwrap();
        if &b == b"EVEN" {
            s.write_all(b"OK").unwrap();
        }
        s.shutdown(std::net::Shutdown::Both).unwrap();
    }
    cli_th.join().unwrap();

    // Wait briefly for last Closing entries to finish draining and re-arm
    std::thread::sleep(Duration::from_millis(300));
    assert_eq!(listener.open_handle_count(), PIPE_POOL as usize);
    assert_eq!(
        try_create_raw_pipe(&pname, true, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );
    assert_eq!(
        try_create_raw_pipe(&pname, false, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );

    // I-3 / NC-12c: holding an old clone keeps its handle InUse and prevents premature re-arm;
    // dropping only one clone leaves the handle open, and `shutdown` only cancels that connection.
    let cli_hold = open_client_handle(&pname, 0);
    let s_hold = listener.accept().unwrap();
    let s_clone = s_hold.try_clone().unwrap();
    drop(s_hold);
    // Clone still held: shutdown does not close or re-arm; 48 instances remain busy and 0x0004 absent.
    s_clone.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(listener.open_handle_count(), PIPE_POOL as usize);
    assert_eq!(
        try_create_raw_pipe(&pname, false, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );
    drop(s_clone);
    drop(cli_hold);

    listener.stop(&mut lock);
    drop(listener);
    drop(lock);
    assert_eq!(
        try_open_raw_client(&pname).err(),
        Some(ERROR_FILE_NOT_FOUND.0)
    );
}

#[test]
fn ws1a_mf1_stop_unblocks_blocked_accept_and_negative_control() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);

    // Positive control: stop() wakes blocked accept() via AcceptQueue and returns < 1 s.
    {
        let pname = unique_test_pipe("mf1-ok");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        let listener = Arc::new(listener);
        let l2 = listener.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let acc_th = std::thread::spawn(move || {
            let _ = started_tx.send(());
            l2.accept()
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(80));

        let t0 = Instant::now();
        listener.stop(&mut lock);
        assert!(t0.elapsed() < Duration::from_secs(1), "stop() hung");
        let acc_res = acc_th.join().unwrap();
        assert!(
            matches!(acc_res, Err(ref e) if e.kind() == ErrorKind::ConnectionAborted),
            "expected ConnectionAborted on stop, got {:?}",
            acc_res.err()
        );
        assert!(t0.elapsed() < Duration::from_secs(1));
        drop(listener);
        drop(lock);
    }

    // Negative control (MF-1c): if stop_pool() skips waking AcceptQueue while the pool thread
    // has not exited yet, accept() stays blocked instead of unblocking on stop().
    {
        let pname = unique_test_pipe("mf1-nc");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        lock.core().set_test_skip_accept_wake_on_stop(true);
        let (stall_tx, stall_rx) = mpsc::channel();
        lock.core().set_test_stall_before_park_rx(stall_rx);
        let listener = Arc::new(listener);
        let l2 = listener.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let acc_th = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let r = l2.accept();
            let _ = done_tx.send(r);
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(80));

        listener.stop(&mut lock);
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(250)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "MF-1c: without AcceptQueue wake, accept() must remain blocked"
        );

        let _ = stall_tx.send(());
        let core_ref = lock.core().clone();
        let acc_res = done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(acc_res, Err(ref e) if e.kind() == ErrorKind::ConnectionAborted));
        acc_th.join().unwrap();
        drop(listener);
        drop(lock);
        assert_eq!(core_ref.open_handle_count(), 0);
    }
}

#[test]
fn ws1a_mf6_stuck_pool_with_blocked_accept_bounds_stop_and_drop() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-mf6-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Positive test (MF-6): pool thread wedges BEFORE releasing/parking slots while accept()
    // is blocked. Both `stop_pool` + `accept` join AND `PoolLock::drop` complete within the
    // bounded timeout, endpoint file is removed, handles stay unclosed, and lock file stays locked.
    {
        let pname = unique_test_pipe("mf6-ok");
        let ep = tmp.join("mf6.endpoint");
        let lock_path = tmp.join("mf6.lock");
        std::fs::write(&ep, pname.as_bytes()).unwrap();
        let wlock = wide(lock_path.to_str().unwrap());
        let lf = unsafe {
            CreateFileW(
                PCWSTR(wlock.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_DELETE,
                None,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .unwrap()
        };
        let lf = OwnedHandle::new(lf);

        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, Some(lf)).unwrap();
        lock.set_endpoint_path(ep.clone());
        lock.set_join_timeout(Duration::from_millis(150));
        let (stall_tx, stall_rx) = mpsc::channel();
        lock.core().set_test_stall_before_park_rx(stall_rx);
        let core_ref = lock.core().clone();

        let listener = Arc::new(listener);
        let l2 = listener.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let acc_th = std::thread::spawn(move || {
            let _ = started_tx.send(());
            l2.accept()
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(60));

        // Simulate `server::stop_inner` + `PoolLock::drop`: wake/stop, join accept thread, drop lock.
        let t0 = Instant::now();
        listener.stop(&mut lock);
        let acc_res = acc_th.join().unwrap();
        assert!(
            matches!(acc_res, Err(ref e) if e.kind() == ErrorKind::ConnectionAborted),
            "blocked accept must wake immediately even while pool thread is wedged"
        );
        assert!(
            t0.elapsed() < Duration::from_millis(500),
            "stop + accept join hung for {:?}",
            t0.elapsed()
        );
        drop(listener);
        drop(lock);
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "total stop + drop exceeded bound: {:?}",
            t0.elapsed()
        );

        assert!(!ep.exists(), "endpoint must be deleted even if pool stuck");
        assert!(
            core_ref.test_join_timed_out(),
            "5 s (150 ms) timeout must fire"
        );
        assert_eq!(
            core_ref.open_handle_count(),
            PIPE_POOL as usize,
            "handles must stay open while wedged pool thread may still use them"
        );
        let reopen_err = unsafe {
            CreateFileW(
                PCWSTR(wlock.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        }
        .err()
        .map(|e| e.code().0 as u32 & 0xFFFF);
        assert_eq!(
            reopen_err,
            Some(ERROR_SHARING_VIOLATION.0),
            "lock file must stay locked until process exit"
        );

        let _ = std::fs::remove_file(&lock_path);
        let _ = stall_tx.send(());
    }

    // Negative control (MF-6c): without AcceptQueue wake in `stop_pool` (e64ae113 behavior when
    // pool thread stalls before dropping tx), `accept` stays wedged past the timeout and blocks stop.
    {
        let pname = unique_test_pipe("mf6-nc");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        lock.set_join_timeout(Duration::from_millis(150));
        lock.core().set_test_skip_accept_wake_on_stop(true);
        let (stall_tx, stall_rx) = mpsc::channel();
        lock.core().set_test_stall_before_park_rx(stall_rx);
        let core_ref = lock.core().clone();

        let listener = Arc::new(listener);
        let l2 = listener.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let (acc_done_tx, acc_done_rx) = mpsc::channel();
        let acc_th = std::thread::spawn(move || {
            let _ = started_tx.send(());
            let r = l2.accept();
            let _ = acc_done_tx.send(r);
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(60));

        listener.stop(&mut lock);
        assert!(
            matches!(
                acc_done_rx.recv_timeout(Duration::from_millis(350)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "MF-6c: wedged pool without AcceptQueue wake must leave accept blocked"
        );

        // Unblock stalled pool thread so test cleans up without leaking.
        let _ = stall_tx.send(());
        let acc_res = acc_done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        assert!(matches!(acc_res, Err(ref e) if e.kind() == ErrorKind::ConnectionAborted));
        acc_th.join().unwrap();
        drop(listener);
        drop(lock);
        assert_eq!(core_ref.open_handle_count(), 0);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_mf7_broken_stderr_does_not_panic_and_keeps_lock_and_handles() {
    let exe = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir().join(format!("monio-mf7-stderr-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let pname = unique_test_pipe("mf7-stderr");
    let lock_path = tmp.join("mf7.lock");
    let ep_path = tmp.join("mf7.endpoint");
    let out_path = tmp.join("mf7.out");

    let mut child = std::process::Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "transport::windows::tests::ws1a_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1A_CHILD_ROLE", "mf7_broken_stderr")
        .env("MONIO_WS1A_PIPE", &pname)
        .env("MONIO_WS1A_LOCK", &lock_path)
        .env("MONIO_WS1A_EP", &ep_path)
        .env("MONIO_WS1A_OUT", &out_path)
        .stderr(std::process::Stdio::piped())
        .spawn()
        .unwrap();

    // Immediately close read-end of child's stderr pipe so every stderr write fails!
    drop(child.stderr.take());

    let st = child.wait().unwrap();
    assert!(st.success(), "mf7_broken_stderr child failed: {st}");
    assert_eq!(std::fs::read_to_string(&out_path).unwrap(), "OK");

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_mf7_running_panic_parks_all_48_while_endpoint_exists() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-mf7-panic-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Positive test (MF-7 item 3): pool thread panics while RunState::Running AND endpoint exists.
    // All 48 instances MUST be parked (not closed!), accept() MUST wake with Err, and squatters
    // MUST still fail both (a) and (b) while endpoint remains on disk.
    {
        let pname = unique_test_pipe("mf7-runpanic");
        let ep = tmp.join("mf7p.endpoint");
        std::fs::write(&ep, pname.as_bytes()).unwrap();

        let (listener, lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        let mut lock = lock;
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();

        let listener = Arc::new(listener);
        let l2 = listener.clone();
        let (started_tx, started_rx) = mpsc::channel();
        let acc_th = std::thread::spawn(move || {
            let _ = started_tx.send(());
            l2.accept()
        });
        started_rx.recv().unwrap();
        std::thread::sleep(Duration::from_millis(50));

        // Inject panic while Running (before stop is called, while `ep` still exists).
        core_ref.set_test_panic_while_running(true);
        let acc_res = acc_th.join().unwrap();
        assert!(
            matches!(acc_res, Err(ref e) if e.kind() == ErrorKind::ConnectionAborted),
            "accept() must wake on pool thread panic"
        );
        let deadline = Instant::now() + Duration::from_secs(2);
        while !lock.is_pool_thread_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(lock.is_pool_thread_finished());

        assert!(ep.exists(), "endpoint still exists right after pool panic");
        assert_eq!(
            core_ref.open_handle_count(),
            PIPE_POOL as usize,
            "all 48 handles must be parked while endpoint still exists"
        );
        assert_eq!(
            try_create_raw_pipe(&pname, true, PIPE_POOL),
            Err(ERROR_ACCESS_DENIED.0),
            "squatter (a) must fail while endpoint exists"
        );
        assert_eq!(
            try_create_raw_pipe(&pname, false, PIPE_POOL),
            Err(ERROR_ACCESS_DENIED.0),
            "squatter (b) must fail with ERROR_ACCESS_DENIED under P2-8 while endpoint exists"
        );

        drop(listener);
        drop(lock);
        assert!(!ep.exists());
        assert_eq!(core_ref.open_handle_count(), 0);
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // Negative control (MF-7c-panic): without PoolSlotsGuard parking handles on Running panic,
    // all 48 handles close while `ep` still exists, allowing squatter (a) to steal the pipe name!
    {
        let pname = unique_test_pipe("mf7-runpanic-nc");
        let ep = tmp.join("mf7p-nc.endpoint");
        std::fs::write(&ep, pname.as_bytes()).unwrap();

        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();
        core_ref.set_test_skip_park_on_panic(true);

        core_ref.set_test_panic_while_running(true);
        let deadline = Instant::now() + Duration::from_secs(2);
        while !lock.is_pool_thread_finished() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(lock.is_pool_thread_finished());

        assert!(ep.exists());
        assert_eq!(core_ref.open_handle_count(), 0);
        assert_eq!(
            try_create_raw_pipe(&pname, true, PIPE_POOL),
            Ok(()),
            "MF-7c-panic: closing instead of parking on panic allows squatter while endpoint exists"
        );

        drop(listener);
        drop(lock);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_nc_2_write_dac_refused_and_missing_ow_negative_control() {
    let facts = host_facts_from_current_process().unwrap();
    let exe = std::env::current_exe().unwrap();

    // NC-2 (same-logon different child process): normal SDDL has (A;;RC;;;OW) + no WRITE_DAC on
    // logon SID, so CreateFileW(WRITE_DAC) MUST fail with ERROR_ACCESS_DENIED (5).
    {
        let real_sddl = build_pipe_sddl(&facts);
        let pname = unique_test_pipe("nc2-ok");
        let (listener, mut lock) =
            bind_pool_two_phase(&pname, &real_sddl, PIPE_POOL, None).unwrap();

        let st = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "transport::windows::tests::ws1a_child_helper",
                "--nocapture",
            ])
            .env("MONIO_WS1A_CHILD_ROLE", "nc2_write_dac_open")
            .env("MONIO_WS1A_PIPE", &pname)
            .env("MONIO_WS1A_EXPECT", "denied")
            .status()
            .unwrap();
        assert!(st.success(), "NC-2 child failed: {st}");

        let acc = listener.accept_timeout(Duration::from_millis(100));
        assert!(
            matches!(acc, Err(ref e) if e.kind() == ErrorKind::TimedOut),
            "denied WRITE_DAC open must not yield a connection"
        );
        listener.stop(&mut lock);
    }

    // NC-2c negative control: test-only SDDL omitting (A;;RC;;;OW) gives the owner implicit
    // WRITE_DAC, so the same-user child's CreateFileW(WRITE_DAC) SUCCEEDS (`Ok`).
    {
        let no_ow_sddl = format!(
            "O:{}D:P(A;;0x0012019F;;;{})S:(ML;;NWNR;;;ME)",
            facts.user_sid, facts.logon_sid
        );
        let pname = unique_test_pipe("nc2-nc");
        let (listener, mut lock) =
            PipePoolListener::bind_unhardened(&pname, &no_ow_sddl, PIPE_POOL, None).unwrap();

        let st = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "transport::windows::tests::ws1a_child_helper",
                "--nocapture",
            ])
            .env("MONIO_WS1A_CHILD_ROLE", "nc2_write_dac_open")
            .env("MONIO_WS1A_PIPE", &pname)
            .env("MONIO_WS1A_EXPECT", "ok")
            .status()
            .unwrap();
        assert!(st.success(), "NC-2c negative control child failed: {st}");
        listener.stop(&mut lock);
    }
}

#[test]
fn ws1a_mf2_drop_timeout_bounds_stuck_pool_thread_and_negative_control() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-mf2-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // Positive test: stuck pool thread triggers 5 s (shortened to 150 ms) timeout, keeps handles & lock file.
    {
        let pname = unique_test_pipe("mf2-ok");
        let lock_path = tmp.join("mf2.lock");
        let wlock = wide(lock_path.to_str().unwrap());
        let lf = unsafe {
            CreateFileW(
                PCWSTR(wlock.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_DELETE,
                None,
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .unwrap()
        };
        let lf = OwnedHandle::new(lf);

        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, Some(lf)).unwrap();
        let (stall_tx, stall_rx) = mpsc::channel();
        lock.core().set_test_stall_rx(stall_rx);
        lock.set_join_timeout(Duration::from_millis(150));
        let core_ref = lock.core().clone();

        drop(listener);
        let t0 = Instant::now();
        drop(lock);
        let elapsed = t0.elapsed();
        assert!(
            elapsed < Duration::from_secs(1),
            "PoolLock::drop hung: {elapsed:?}"
        );
        assert!(core_ref.test_join_timed_out(), "timeout path must trigger");
        assert_eq!(
            core_ref.open_handle_count(),
            PIPE_POOL as usize,
            "handles must remain open while pool thread may still use them"
        );

        // Lock file must still be held (CreateFileW with FILE_SHARE_NONE fails with ERROR_SHARING_VIOLATION).
        let reopen = unsafe {
            CreateFileW(
                PCWSTR(wlock.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
        };
        let err = reopen.err().map(|e| e.code().0 as u32 & 0xFFFF);
        assert_eq!(
            err,
            Some(ERROR_SHARING_VIOLATION.0),
            "lock file must stay locked until process exit, got {err:?}"
        );

        // Mark temp lock file delete-on-close and release test thread cleanly.
        let _ = std::fs::remove_file(&lock_path);
        let _ = stall_tx.send(());
    }

    // Negative control (MF-2c): unbounded join (simulated with 5 s timeout) blocks while thread is stuck.
    {
        let pname = unique_test_pipe("mf2-nc");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        let (stall_tx, stall_rx) = mpsc::channel();
        lock.core().set_test_stall_rx(stall_rx);
        lock.set_join_timeout(Duration::from_secs(5));
        let core_ref = lock.core().clone();
        drop(listener);

        let (done_tx, done_rx) = mpsc::channel();
        let th = std::thread::spawn(move || {
            drop(lock);
            let _ = done_tx.send(());
        });
        assert!(
            matches!(
                done_rx.recv_timeout(Duration::from_millis(250)),
                Err(mpsc::RecvTimeoutError::Timeout)
            ),
            "MF-2c expected drop to remain blocked while pool thread is stalled"
        );
        let _ = stall_tx.send(());
        done_rx.recv_timeout(Duration::from_secs(2)).unwrap();
        th.join().unwrap();
        assert!(!core_ref.test_join_timed_out());
        assert_eq!(core_ref.open_handle_count(), 0);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_mf3_overlapped_cancelled_before_drop_on_spawn_fail_and_panic_and_nc() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);

    let init_sddl = build_pipe_init_sddl(&facts);

    // 1) Spawn failure after arming all 48 slots: returns Err (no panic), WaitingSlot::drop
    // cancels and waits for GetOverlappedResult before freeing Box<OVERLAPPED>.
    {
        let pname = unique_test_pipe("mf3-spawn");
        let audit = SlotDropAudit::new();
        let res = PipePoolListener::bind_with_test_hooks(
            &pname,
            &init_sddl,
            &sddl,
            PIPE_POOL,
            None,
            Some(audit.clone()),
            |_f| {
                Err(std::io::Error::new(
                    ErrorKind::WouldBlock,
                    "injected spawn fail",
                ))
            },
        );
        assert!(
            matches!(res, Err(ref e) if e.kind() == ErrorKind::WouldBlock),
            "expected WouldBlock on spawn failure"
        );
        assert_eq!(
            audit.armed_on_drop.load(Ordering::SeqCst),
            PIPE_POOL as usize
        );
        assert_eq!(
            audit.completed_on_drop.load(Ordering::SeqCst),
            PIPE_POOL as usize
        );
        assert_eq!(audit.still_pending_after_drop.load(Ordering::SeqCst), 0);
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // 2) Pool thread panic while all 48 slots are armed: WaitingSlot::drop cancels & waits on unwind.
    {
        let pname = unique_test_pipe("mf3-panic");
        let audit = SlotDropAudit::new();
        let (listener, mut lock) = PipePoolListener::bind_with_test_hooks(
            &pname,
            &init_sddl,
            &sddl,
            PIPE_POOL,
            None,
            Some(audit.clone()),
            |f| {
                std::thread::Builder::new()
                    .name("monio-mf3-panic".into())
                    .spawn(f)
            },
        )
        .unwrap();
        let core_ref = lock.core().clone();
        core_ref.set_test_skip_park_on_panic(true);
        core_ref.set_test_panic_on_stop(true);
        listener.stop(&mut lock);
        drop(listener);
        drop(lock);

        assert_eq!(
            audit.armed_on_drop.load(Ordering::SeqCst),
            PIPE_POOL as usize
        );
        assert_eq!(
            audit.completed_on_drop.load(Ordering::SeqCst),
            PIPE_POOL as usize
        );
        assert_eq!(audit.still_pending_after_drop.load(Ordering::SeqCst), 0);
        assert_eq!(core_ref.open_handle_count(), 0);
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // 3) Negative control (MF-3c): without CancelIoEx + GetOverlappedResult, an armed OVERLAPPED
    // still has STATUS_PENDING (kernel holds pointer to it). Cancel + wait clears STATUS_PENDING
    // safely before dropping the boxed OVERLAPPED.
    {
        let pname = unique_test_pipe("mf3-nc");
        let srv_h = create_pipe_instance(&pname, true, 1, &sddl, PIPE_BUFFER_BYTES).unwrap();
        let ev = create_non_inheritable_event(true, false).unwrap();
        let mut ov = Box::new(OVERLAPPED {
            hEvent: ev.raw(),
            ..Default::default()
        });
        unsafe {
            assert!(ConnectNamedPipe(srv_h.raw(), Some(&mut *ov)).is_err());
            assert_eq!(GetLastError(), ERROR_IO_PENDING);
            assert_eq!(
                ov.Internal, STATUS_PENDING.0 as usize,
                "MF-3c negative control: armed OVERLAPPED is still STATUS_PENDING if drop skips cancel+wait"
            );
            let _ = CancelIoEx(srv_h.raw(), Some(&*ov));
            let mut tr = 0u32;
            let _ = GetOverlappedResult(srv_h.raw(), &*ov, &mut tr, true);
            assert_ne!(
                ov.Internal, STATUS_PENDING.0 as usize,
                "OVERLAPPED must complete before drop"
            );
        }
    }
}

#[test]
fn ws1a_t_shut_1_strict_handles_and_t_shut_1c() {
    let exe = std::env::current_exe().unwrap();

    // T-SHUT-1: child with ProcessStrictHandleCheckPolicy keeps in-use handle valid past shutdown
    let p_ok = unique_test_pipe("tshut1-strict");
    let st_ok = std::process::Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "transport::windows::tests::ws1a_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1A_CHILD_ROLE", "tshut1_strict")
        .env("MONIO_WS1A_PIPE", &p_ok)
        .status()
        .unwrap();
    assert!(
        st_ok.success(),
        "T-SHUT-1 strict handle child failed: {st_ok}"
    );

    // T-SHUT-1c negative control: closing all 48 raw handles on stop fails with STATUS_INVALID_HANDLE
    let p_nc = unique_test_pipe("tshut1c-strict");
    let st_nc = std::process::Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "transport::windows::tests::ws1a_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1A_CHILD_ROLE", "tshut1c_strict_buggy")
        .env("MONIO_WS1A_PIPE", &p_nc)
        .status()
        .unwrap();
    assert_eq!(
        st_nc.code(),
        Some(STATUS_INVALID_HANDLE.0),
        "T-SHUT-1c negative control MUST fail with STATUS_INVALID_HANDLE (0xC0000008)"
    );
}

#[test]
fn ws1a_t_shut_2_3_and_4p_basics() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-tshut23-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let ep = tmp.join("host.endpoint");

    // T-SHUT-3: idle pool shutdown removes name and closes all 48 handles
    {
        let p_idle = unique_test_pipe("tshut3");
        let (listener, mut lock) = bind_pool_two_phase(&p_idle, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, p_idle.as_bytes()).unwrap();
        lock.set_endpoint_path(ep.clone());
        let t0 = Instant::now();
        listener.stop(&mut lock);
        drop(listener);
        drop(lock);
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert!(!ep.exists());
        assert_eq!(
            try_open_raw_client(&p_idle).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // T-SHUT-4p / P2-8: hardened 47-of-48 pool MUST refuse ordinary CreateNamedPipeW with
    // ERROR_ACCESS_DENIED (5) even though a free slot exists; un-hardened negative control confirms
    // the free slot truly exists in the kernel when 0x0004 is left in the DACL.
    {
        let init_sddl = build_pipe_init_sddl(&facts);
        let p_47 = unique_test_pipe("tshut4p-hardened");
        let (l47, mut lock47) =
            PipePoolListener::bind_with_max(&p_47, &init_sddl, &sddl, 47, 48, None).unwrap();
        assert_eq!(
            try_create_raw_pipe(&p_47, true, 48),
            Err(ERROR_ACCESS_DENIED.0)
        );
        assert_eq!(
            try_create_raw_pipe(&p_47, false, 48),
            Err(ERROR_ACCESS_DENIED.0)
        );
        l47.stop(&mut lock47);
        drop(l47);
        drop(lock47);

        let p_47_nc = unique_test_pipe("tshut4p-nc");
        let (l47_nc, mut lock47_nc) =
            PipePoolListener::bind_with_max_unhardened(&p_47_nc, &init_sddl, 47, 48, None).unwrap();
        assert_eq!(try_create_raw_pipe(&p_47_nc, false, 48), Ok(()));
        l47_nc.stop(&mut lock47_nc);
        drop(l47_nc);
        drop(lock47_nc);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_t_shut_4_and_4c_second_process_and_endpoint_ordering() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let exe = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir().join(format!("monio-tshut4-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // T-SHUT-4: 8 clients + 1 blocked approval stream; second process races (a) & (b) while ep exists.
    {
        let ep = tmp.join("ep4.txt");
        let out = tmp.join("out4.txt");
        let ready = tmp.join("ready4.txt");
        let p_main = unique_test_pipe("tshut4");
        let (listener, mut lock) = bind_pool_two_phase(&p_main, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, p_main.as_bytes()).unwrap();
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();

        let mut clients = Vec::new();
        for _ in 0..8 {
            clients.push(open_client_handle(&p_main, 0));
        }
        let mut streams = Vec::new();
        for _ in 0..8 {
            streams.push(listener.accept().unwrap());
        }
        let cli_blocked = open_client_handle(&p_main, 0);
        let stream_blocked = listener.accept().unwrap();
        drop(streams);
        drop(clients);
        std::thread::sleep(Duration::from_millis(320));

        let mut child = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "transport::windows::tests::ws1a_child_helper",
                "--nocapture",
            ])
            .env("MONIO_WS1A_CHILD_ROLE", "squatter_loop")
            .env("MONIO_WS1A_PIPE", &p_main)
            .env("MONIO_WS1A_EP", &ep)
            .env("MONIO_WS1A_OUT", &out)
            .env("MONIO_WS1A_READY", &ready)
            .env("MONIO_WS1A_DURATION_MS", "1500")
            .spawn()
            .unwrap();
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            if let Some(st) = child.try_wait().unwrap() {
                panic!("squatter_loop child exited before signalling ready: {st}");
            }
            assert!(
                Instant::now() < ready_deadline,
                "squatter_loop child ready timeout"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        listener.stop(&mut lock);
        drop(listener);
        // Keep `lock` + `ep` alive for 1.0 s while second process hammers (a) and (b).
        std::thread::sleep(Duration::from_millis(1000));
        drop(lock);
        assert!(child.wait().unwrap().success());

        let txt = std::fs::read_to_string(&out).unwrap();
        let nums: Vec<u64> = txt.split_whitespace().map(|s| s.parse().unwrap()).collect();
        assert!(
            nums[0] >= 20,
            "T-SHUT-4 must observe >= 20 squatter attempts while ep existed, got {}",
            nums[0]
        );
        assert_eq!(nums[1], 0, "FIRST_PIPE_INSTANCE succeeded while ep existed");
        assert_eq!(
            nums[2], 0,
            "ordinary nMaxInstances=48 succeeded while ep existed"
        );
        assert!(!ep.exists());
        assert_eq!(core_ref.open_handle_count(), 1);

        // T-SHUT-2: new pool starts before blocked approval finishes
        let p_new = unique_test_pipe("tshut2-from4");
        let (l2, mut lock2) = bind_pool_two_phase(&p_new, &sddl, PIPE_POOL, None).unwrap();
        let c_new = open_client_handle(&p_new, 0);
        let _s_new = l2.accept().unwrap();
        drop((c_new, _s_new));
        l2.stop(&mut lock2);
        drop((l2, lock2));

        drop((stream_blocked, cli_blocked));
        assert_eq!(core_ref.open_handle_count(), 0);
    }

    // T-SHUT-4c / P2-8: under two-phase hardening, even the v0.3 close-before-unlink order blocks
    // ordinary CreateNamedPipeW(nMaxInstances=48) while 1 approval handle remains open (nums[2] == 0).
    // The un-hardened negative control below preserves proof that the harness catches the old bug.
    for hardened in [true, false] {
        let ep = tmp.join(if hardened {
            "ep4c-hard.txt"
        } else {
            "ep4c-nc.txt"
        });
        let out = tmp.join(if hardened {
            "out4c-hard.txt"
        } else {
            "out4c-nc.txt"
        });
        let ready = tmp.join(if hardened {
            "ready4c-hard.txt"
        } else {
            "ready4c-nc.txt"
        });
        let p_bug = unique_test_pipe(if hardened {
            "tshut4c-hard"
        } else {
            "tshut4c-nc"
        });
        let init_sddl = build_pipe_init_sddl(&facts);
        let (listener, mut lock) = if hardened {
            PipePoolListener::bind(&p_bug, &init_sddl, &sddl, PIPE_POOL, None).unwrap()
        } else {
            PipePoolListener::bind_unhardened(&p_bug, &init_sddl, PIPE_POOL, None).unwrap()
        };
        std::fs::write(&ep, p_bug.as_bytes()).unwrap();
        lock.set_endpoint_path(ep.clone());
        lock.set_test_v03_close_before_unlink(true);

        let cli_blocked = open_client_handle(&p_bug, 0);
        let stream_blocked = listener.accept().unwrap();

        let mut child = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "transport::windows::tests::ws1a_child_helper",
                "--nocapture",
            ])
            .env("MONIO_WS1A_CHILD_ROLE", "squatter_loop")
            .env("MONIO_WS1A_PIPE", &p_bug)
            .env("MONIO_WS1A_EP", &ep)
            .env("MONIO_WS1A_OUT", &out)
            .env("MONIO_WS1A_READY", &ready)
            .env("MONIO_WS1A_DURATION_MS", "800")
            .spawn()
            .unwrap();
        let ready_deadline = Instant::now() + Duration::from_secs(5);
        while !ready.exists() {
            if let Some(st) = child.try_wait().unwrap() {
                panic!("squatter_loop child exited before signalling ready: {st}");
            }
            assert!(
                Instant::now() < ready_deadline,
                "squatter_loop child ready timeout"
            );
            std::thread::sleep(Duration::from_millis(10));
        }

        listener.stop(&mut lock);
        drop(listener);
        drop(lock); // v0.3 buggy order closes 47 parked handles, sleeps 250 ms, THEN unlinks ep
        assert!(child.wait().unwrap().success());

        let txt = std::fs::read_to_string(&out).unwrap();
        let nums: Vec<u64> = txt.split_whitespace().map(|s| s.parse().unwrap()).collect();
        assert!(nums[0] >= 10, "T-SHUT-4c needs attempts while ep existed");
        assert_eq!(
            nums[1], 0,
            "FIRST_PIPE_INSTANCE still fails due to held handle"
        );
        if hardened {
            assert_eq!(
                nums[2], 0,
                "P2-8 hardened DACL must block ordinary nMaxInstances=48 even in v0.3 order"
            );
        } else {
            assert!(
                nums[2] > 0,
                "T-SHUT-4c un-hardened negative control must catch ordinary nMaxInstances=48 succeeding (got 0)"
            );
        }
        drop((stream_blocked, cli_blocked));
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_t_shut_4r_200_cycles_second_process() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let exe = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir().join(format!("monio-tshut4r-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let ep = tmp.join("host.endpoint");
    let out = tmp.join("out4r.txt");
    let ready = tmp.join("ready4r.txt");
    let stop_flag = tmp.join("stop4r.flag");

    let mut child = std::process::Command::new(&exe)
        .args([
            "--ignored",
            "--exact",
            "transport::windows::tests::ws1a_child_helper",
            "--nocapture",
        ])
        .env("MONIO_WS1A_CHILD_ROLE", "squatter_race_cycles")
        .env("MONIO_WS1A_EP", &ep)
        .env("MONIO_WS1A_OUT", &out)
        .env("MONIO_WS1A_READY", &ready)
        .env("MONIO_WS1A_STOP_FLAG", &stop_flag)
        .spawn()
        .unwrap();
    let ready_deadline = Instant::now() + Duration::from_secs(5);
    while !ready.exists() {
        if let Some(st) = child.try_wait().unwrap() {
            panic!("T-SHUT-4r child exited before signalling ready: {st}");
        }
        assert!(
            Instant::now() < ready_deadline,
            "T-SHUT-4r child ready timeout"
        );
        std::thread::sleep(Duration::from_millis(10));
    }

    for _ in 0..200 {
        let pname = unique_test_pipe("tshut4r");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, pname.as_bytes()).unwrap();
        lock.set_endpoint_path(ep.clone());
        listener.stop(&mut lock);
        drop(listener);
        drop(lock);
    }

    std::fs::write(&stop_flag, b"stop").unwrap();
    assert!(child.wait().unwrap().success());
    let txt = std::fs::read_to_string(&out).unwrap();
    let nums: Vec<u64> = txt.split_whitespace().map(|s| s.parse().unwrap()).collect();
    println!("T-SHUT-4r: attempts={} violations={}", nums[0], nums[1]);
    assert!(
        nums[0] >= 20,
        "T-SHUT-4r second process must observe >= 20 unchanged endpoints during 200 cycles, got {}",
        nums[0]
    );
    assert_eq!(
        nums[1], 0,
        "T-SHUT-4r detected {} endpoint-ordering violations across 200 cycles",
        nums[1]
    );

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_t_shut_6_closing_instances_parked_and_never_rearmed() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-tshut6-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let ep = tmp.join("ep6.txt");

    let pname = unique_test_pipe("tshut6");
    let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
    std::fs::write(&ep, pname.as_bytes()).unwrap();
    lock.set_endpoint_path(ep.clone());
    let core_ref = lock.core().clone();

    // Open 10 clients and KEEP them open so PeekNamedPipe does not complete Closing before stop().
    let mut clients = Vec::new();
    for _ in 0..10 {
        clients.push(open_client_handle(&pname, 0));
    }
    for _ in 0..10 {
        let mut s = listener.accept().unwrap();
        s.write_all(b"UNREAD-REPLY").unwrap();
        drop(s);
    }
    std::thread::sleep(Duration::from_millis(50));
    let (closing_len, rearm_len, parked_len) = core_ref.test_counts();
    assert_eq!(
        closing_len, 10,
        "all 10 instances must be in Closing at stop time"
    );
    assert_eq!(rearm_len, 0);
    assert_eq!(parked_len, 0);
    let rearm_before = core_ref.test_rearm_count();

    listener.stop(&mut lock);
    drop(listener);
    let deadline = Instant::now() + Duration::from_secs(1);
    while !lock.is_pool_thread_finished() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(
        lock.is_pool_thread_finished(),
        "pool thread must exit on stop"
    );

    // Closing instances must be disconnected and parked, NEVER re-armed.
    assert_eq!(core_ref.test_rearm_count(), rearm_before);
    let (closing_after, rearm_after, parked_after) = core_ref.test_counts();
    assert_eq!(closing_after, 0);
    assert_eq!(rearm_after, 0);
    assert_eq!(parked_after, PIPE_POOL as usize);
    assert_eq!(core_ref.open_handle_count(), PIPE_POOL as usize);

    // Kept-open clients observe disconnect immediately once parked.
    for ch in &clients {
        let mut b = [0u8; 32];
        let mut n = 0u32;
        let rr = unsafe {
            windows::Win32::Storage::FileSystem::ReadFile(
                ch.raw(),
                Some(&mut b),
                Some(&mut n),
                None,
            )
        };
        assert!(
            rr.is_err(),
            "T-SHUT-6 kept-open client read must fail on disconnect"
        );
        let e = unsafe { GetLastError().0 };
        assert!(e == 109 || e == 233, "unexpected client read error {e}");
    }

    drop(lock);
    assert!(!ep.exists());
    assert_eq!(core_ref.open_handle_count(), 0);
    assert_eq!(
        try_open_raw_client(&pname).err(),
        Some(ERROR_FILE_NOT_FOUND.0)
    );
    drop(clients);
    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_nc_12e_non_inheritable_handles_and_negative_control() {
    let exe = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir().join(format!("monio-nc12e-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    let run_case = |role: &str, expect_gone_while_grandchild_alive: bool| {
        let pname = unique_test_pipe(role);
        let out = tmp.join(format!("{role}.pid"));
        let mut host_child = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "transport::windows::tests::ws1a_child_helper",
                "--nocapture",
            ])
            .env("MONIO_WS1A_CHILD_ROLE", role)
            .env("MONIO_WS1A_PIPE", &pname)
            .env("MONIO_WS1A_OUT", &out)
            .spawn()
            .unwrap();

        let deadline = Instant::now() + Duration::from_secs(5);
        while !out.exists() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        let grandchild_pid: u32 = std::fs::read_to_string(&out)
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let grandchild_h = unsafe {
            OpenProcess(
                PROCESS_TERMINATE
                    | PROCESS_QUERY_LIMITED_INFORMATION
                    | windows::Win32::System::Threading::PROCESS_SYNCHRONIZE,
                false,
                grandchild_pid,
            )
            .unwrap()
        };
        let grandchild_h = OwnedHandle::new(grandchild_h);

        let _ = host_child.kill();
        let _ = host_child.wait();
        assert_eq!(
            unsafe { WaitForSingleObject(grandchild_h.raw(), 0) },
            WAIT_TIMEOUT,
            "grandchild must still be alive after host kill"
        );

        let open_res = try_open_raw_client(&pname);
        if expect_gone_while_grandchild_alive {
            assert_eq!(
                open_res.err(),
                Some(ERROR_FILE_NOT_FOUND.0),
                "NC-12e: pipe name must vanish when host dies even if grandchild inherited"
            );
        } else {
            assert_ne!(
                open_res.err(),
                Some(ERROR_FILE_NOT_FOUND.0),
                "NC-12ec: inheritable handle must keep pipe name alive while grandchild lives"
            );
        }

        unsafe {
            let _ = TerminateProcess(grandchild_h.raw(), 0);
            let _ = WaitForSingleObject(grandchild_h.raw(), 5000);
        }
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    };

    run_case("nc12e_host", true);
    run_case("nc12ec_host_inheritable", false);

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_two_logon_accept_timeout_bounds_missing_client() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let pname = unique_test_pipe("accept-to");
    let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
    let t0 = Instant::now();
    let res = listener.accept_timeout(Duration::from_millis(120));
    assert!(
        matches!(res, Err(ref e) if e.kind() == ErrorKind::TimedOut),
        "expected TimedOut, got {:?}",
        res.err()
    );
    assert!(t0.elapsed() < Duration::from_millis(500));
    listener.stop(&mut lock);
}

#[test]
fn ws1a_q01_failed_start_stops_pool_and_closes_all_48() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-q01-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // T-SHUT-5: failed start after publishing endpoint stops pool, removes file, closes 48 handles
    {
        let pname = unique_test_pipe("tshut5");
        let ep = tmp.join("ep5.json");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, b"{\"pipe\":\"test\"}").unwrap();
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();

        // Simulate start() returning Err after bind + endpoint publish (no listener.stop called!)
        drop(listener);
        drop(lock);
        assert!(!ep.exists(), "endpoint removed by PoolLock::drop");
        assert_eq!(core_ref.open_handle_count(), 0, "all 48 handles closed");
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // T-SHUT-5a: client connects between endpoint publish and failure -> gets EOF within 1s, 48 closed
    {
        let pname = unique_test_pipe("tshut5a");
        let ep = tmp.join("ep5a.json");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, b"{\"pipe\":\"test\"}").unwrap();
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();

        let cli = open_client_handle(&pname, 0);
        // Drop listener (carrying un-accepted or queued stream) + lock without calling stop()
        drop(listener);
        let t0 = Instant::now();
        drop(lock);
        assert!(t0.elapsed() < Duration::from_secs(1));
        assert_eq!(core_ref.open_handle_count(), 0);
        let mut buf = [0u8; 16];
        let mut n = 0u32;
        let rr = unsafe {
            windows::Win32::Storage::FileSystem::ReadFile(
                cli.raw(),
                Some(&mut buf),
                Some(&mut n),
                None,
            )
        };
        // Per review 14 §3 note 3: disconnected client observes EOF (0) or 109/233
        if rr.is_ok() {
            assert_eq!(n, 0);
        } else {
            let e = unsafe { GetLastError().0 };
            assert!(e == 109 || e == 233, "unexpected read error {e}");
        }
        drop(cli);
    }

    // T-SHUT-5c negative control: skipping stop in PoolLock::drop leaks 48 handles & keeps thread alive
    {
        let pname = unique_test_pipe("tshut5c");
        let ep = tmp.join("ep5c.json");
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        std::fs::write(&ep, b"{\"pipe\":\"test\"}").unwrap();
        lock.set_endpoint_path(ep.clone());
        lock.set_test_skip_stop_on_drop(true);
        let leaked_th = lock.test_take_thread();
        let core_ref = lock.core().clone();
        drop(listener);
        drop(lock);
        // Observe the leak that T-SHUT-5 catches: 48 handles still open, thread still running, pipe still opens!
        assert_eq!(core_ref.open_handle_count(), PIPE_POOL as usize);
        assert!(leaked_th.as_ref().is_some_and(|t| !t.is_finished()));
        assert!(try_open_raw_client(&pname).is_ok());
        // Clean up the intentionally leaked pool before returning from test.
        core_ref.test_force_stop_and_release(leaked_th);
        assert_eq!(core_ref.open_handle_count(), 0);
    }

    // T-SHUT-5d: endpoint held open without FILE_SHARE_DELETE -> handles still close, no hang
    {
        let pname = unique_test_pipe("tshut5d");
        let ep = tmp.join("ep5d.json");
        std::fs::write(&ep, b"{\"pipe\":\"locked\"}").unwrap();
        let w_ep = super::wide(ep.to_str().unwrap());
        let ep_lock = unsafe {
            CreateFileW(
                PCWSTR(w_ep.as_ptr()),
                GENERIC_READ.0,
                FILE_SHARE_NONE, // prevents deletion!
                None,
                OPEN_EXISTING,
                FILE_ATTRIBUTE_NORMAL,
                None,
            )
            .unwrap()
        };
        let ep_lock = OwnedHandle::new(ep_lock);
        let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();
        lock.set_endpoint_path(ep.clone());
        let core_ref = lock.core().clone();
        let t0 = Instant::now();
        drop(listener);
        drop(lock);
        assert!(t0.elapsed() < Duration::from_secs(2));
        assert_eq!(core_ref.open_handle_count(), 0);
        assert!(
            ep.exists(),
            "undeletable file remained as expected exception"
        );
        drop(ep_lock);
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

#[test]
fn ws1a_t_close_1_and_6_pooled_nonblocking_drain_and_200_final_replies() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let pname = unique_test_pipe("tclose16");
    let (listener, mut lock) = bind_pool_two_phase(&pname, &sddl, PIPE_POOL, None).unwrap();

    // T-CLOSE-1: 200 final error replies delivered cleanly before disconnect/re-arm
    let pname_c1 = pname.clone();
    let cli_th = std::thread::spawn(move || {
        for i in 0..200u32 {
            let ch = open_client_handle(&pname_c1, 0);
            write_all_sync_handle(ch.raw(), b"\x00\x00\x00\x01");
            let mut buf = [0u8; 32];
            let n = read_all_sync_handle(ch.raw(), &mut buf);
            let want = format!("ERR-{i:03}");
            assert_eq!(&buf[..n], want.as_bytes(), "lost reply on iter {i}");
        }
    });
    for i in 0..200u32 {
        let mut s = listener.accept().unwrap();
        let mut b = [0u8; 4];
        s.read_exact(&mut b).unwrap();
        let msg = format!("ERR-{i:03}");
        s.write_all(msg.as_bytes()).unwrap();
        s.shutdown(std::net::Shutdown::Both).unwrap();
    }
    cli_th.join().unwrap();

    // T-CLOSE-6: 30 clients never read and never close; 100 subsequent normal clients succeed < 1 s each
    let mut stalled_clients = Vec::new();
    for _ in 0..30 {
        stalled_clients.push(open_client_handle(&pname, 0));
    }
    for _ in 0..30 {
        let mut s = listener.accept().unwrap();
        s.write_all(b"UNREAD-FATAL-REPLY").unwrap();
        s.shutdown(std::net::Shutdown::Both).unwrap();
        // drop `s` -> moves into Closing (30 instances draining in parallel over 250 ms)
    }

    for j in 0..100u32 {
        let t0 = Instant::now();
        let ch = open_client_handle(&pname, 0);
        let mut s = listener.accept().unwrap();
        let msg = format!("FAST-{j}");
        s.write_all(msg.as_bytes()).unwrap();
        s.shutdown(std::net::Shutdown::Both).unwrap();
        drop(s);
        let mut buf = vec![0u8; msg.len()];
        let n = read_all_sync_handle(ch.raw(), &mut buf);
        assert_eq!(&buf[..n], msg.as_bytes());
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "30 stalled closings blocked normal client {j} for {:?}",
            t0.elapsed()
        );
        drop(ch);
    }

    drop(stalled_clients);
    listener.stop(&mut lock);
    drop(listener);
    drop(lock);
}

#[test]
fn ws1a_p2_8_two_phase_client_connect_recycle_and_free_slot_block() {
    let facts = host_facts_from_current_process().unwrap();
    let init_sddl = build_pipe_init_sddl(&facts);
    let hardened_sddl = build_pipe_sddl(&facts);

    // 1) Positive check: GENERIC_READ | GENERIC_WRITE client connects cleanly after Phase-2
    //    tightening and across DisconnectNamedPipe recycle cycles on a 4-slot pool.
    {
        let pname = unique_test_pipe("p28-pos");
        let (listener, mut lock) =
            PipePoolListener::bind(&pname, &init_sddl, &hardened_sddl, 4, None).unwrap();
        for i in 0..12u32 {
            let cli = open_client_handle(&pname, 0);
            let mut srv = listener.accept().unwrap();
            let req = format!("P28-{i:02}");
            write_all_sync_handle(cli.raw(), req.as_bytes());
            let mut got = vec![0u8; req.len()];
            srv.read_exact(&mut got).unwrap();
            assert_eq!(got, req.as_bytes());
            srv.write_all(b"OK").unwrap();
            srv.shutdown(std::net::Shutdown::Both).unwrap();
            drop(srv);
            let mut ack = [0u8; 2];
            let n = read_all_sync_handle(cli.raw(), &mut ack);
            assert_eq!(&ack[..n], b"OK");
            drop(cli);
        }
        listener.stop(&mut lock);
        drop(listener);
        drop(lock);
    }

    // 2) Negative check: with a FREE instance slot (4 of 5 created), same-logon CreateNamedPipeW
    //    fails with ERROR_ACCESS_DENIED (5) for init SDDL, NULL SD, and FIRST_PIPE_INSTANCE.
    {
        let pname = unique_test_pipe("p28-neg-free");
        let (listener, mut lock) =
            PipePoolListener::bind_with_max(&pname, &init_sddl, &hardened_sddl, 4, 5, None)
                .unwrap();
        assert_eq!(
            try_create_raw_pipe(&pname, true, 5),
            Err(ERROR_ACCESS_DENIED.0),
            "FIRST_PIPE_INSTANCE must fail with ERROR_ACCESS_DENIED"
        );
        assert_eq!(
            try_create_raw_pipe(&pname, false, 5),
            Err(ERROR_ACCESS_DENIED.0),
            "NULL-SD CreateNamedPipeW with free slot must fail with ERROR_ACCESS_DENIED"
        );
        let init_err =
            create_pipe_instance_with_flags(&pname, false, 5, &init_sddl, PIPE_BUFFER_BYTES, true)
                .err()
                .expect("init-SDDL CreateNamedPipeW with free slot must fail");
        assert_eq!(
            init_err.raw_os_error(),
            Some(ERROR_ACCESS_DENIED.0 as i32),
            "init-SDDL CreateNamedPipeW with free slot must fail with ERROR_ACCESS_DENIED"
        );

        // Hardened pool still serves clients cleanly after failed squatter attempts.
        let cli = open_client_handle(&pname, 0);
        let mut srv = listener.accept().unwrap();
        write_all_sync_handle(cli.raw(), b"HI");
        let mut got = [0u8; 2];
        srv.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"HI");
        drop((srv, cli));
        listener.stop(&mut lock);
        drop(listener);
        drop(lock);
    }

    // 3) B3-2: Phase-2 fail-closed check (Win11 Part 2 regression): use Phase-1 SDDL with
    //    0x0012019F + (A;;RC;;;OW) so Phase 1 creates BOTH instances cleanly and actually reaches
    //    Phase 2 SetSecurityInfo, which fails with ERROR_ACCESS_DENIED (5) and closes all handles.
    {
        let init_with_ow = format!(
            "O:{}D:P(A;;0x0012019F;;;{})(A;;RC;;;OW)S:(ML;;NWNR;;;ME)",
            facts.user_sid, facts.logon_sid
        );
        let audit = SlotDropAudit::new();
        let created_both_instances = Arc::new(AtomicBool::new(false));
        let created_flag = created_both_instances.clone();
        let pname = unique_test_pipe("p28-phase2-fail");
        let res = PipePoolListener::bind_with_phase_hooks(
            &pname,
            &init_with_ow,
            &hardened_sddl,
            2,
            2,
            Some(audit.clone()),
            Some(Box::new(move || {
                created_flag.store(true, Ordering::SeqCst);
            })),
            None,
        );
        let err = match res {
            Ok(_) => panic!("Phase 2 must fail when Phase-1 SDDL includes (A;;RC;;;OW)"),
            Err(e) => e,
        };
        assert!(
            created_both_instances.load(Ordering::SeqCst),
            "Phase 1 must create both instances before Phase 2 SetSecurityInfo fails"
        );
        assert_eq!(err.raw_os_error(), Some(ERROR_ACCESS_DENIED.0 as i32));
        assert_eq!(
            audit.armed_on_drop.load(Ordering::SeqCst),
            0,
            "instances must never be armed if Phase 2 fails"
        );
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }
}

#[test]
fn ws1a_b3_1_foreign_write_dac_race_and_b3_4_narrowed_handle() {
    let facts = host_facts_from_current_process().unwrap();
    let init_sddl = build_pipe_init_sddl(&facts);
    let hardened_sddl = build_pipe_sddl(&facts);
    let exe = std::env::current_exe().unwrap();
    let tmp = std::env::temp_dir().join(format!("monio-b31-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();

    // 1) B3-1 + B3-4 race test: spawn a second same-user process that opens WRITE_DAC during
    //    Phase 1 (between CreateNamedPipeW and SetSecurityInfo). After bind completes Phase 2
    //    (SetSecurityInfo -> DisconnectNamedPipe -> readback -> DuplicateHandle -> arm):
    //    - foreign post-Phase-2 SetSecurityInfo MUST fail (233 ERROR_PIPE_NOT_CONNECTED or 5)
    //    - live pool DACL still matches hardened (0x0012019B + (A;;RC;;;OW))
    //    - SetSecurityInfo on narrowed handle 0 MUST fail with ERROR_ACCESS_DENIED (5)
    //    - free-slot CreateNamedPipeW MUST fail with ERROR_ACCESS_DENIED (5)
    {
        let pname = unique_test_pipe("b31-race");
        let ready = tmp.join("ready.txt");
        let go = tmp.join("go.txt");
        let out = tmp.join("out.txt");

        let child_slot: Arc<std::sync::Mutex<Option<std::process::Child>>> =
            Arc::new(std::sync::Mutex::new(None));
        let child_slot_c = child_slot.clone();
        let pname_c = pname.clone();
        let exe_c = exe.clone();
        let ready_c = ready.clone();
        let go_c = go.clone();
        let out_c = out.clone();
        let init_c = init_sddl.clone();

        let (listener, mut lock) = PipePoolListener::bind_with_phase_hooks(
            &pname,
            &init_sddl,
            &hardened_sddl,
            4,
            5,
            None,
            Some(Box::new(move || {
                let mut child = std::process::Command::new(&exe_c)
                    .args([
                        "--ignored",
                        "--exact",
                        "transport::windows::tests::ws1a_child_helper",
                        "--nocapture",
                    ])
                    .env("MONIO_WS1A_CHILD_ROLE", "b3_1_write_dac_race")
                    .env("MONIO_WS1A_PIPE", &pname_c)
                    .env("MONIO_WS1A_READY", &ready_c)
                    .env("MONIO_WS1A_GO", &go_c)
                    .env("MONIO_WS1A_OUT", &out_c)
                    .env("MONIO_WS1A_SDDL", &init_c)
                    .spawn()
                    .unwrap();
                let dl = Instant::now() + Duration::from_secs(5);
                while !ready_c.exists() {
                    if let Some(st) = child.try_wait().unwrap() {
                        panic!("b3_1_write_dac_race exited early: {st}");
                    }
                    assert!(Instant::now() < dl, "b3_1_write_dac_race ready timeout");
                    std::thread::sleep(Duration::from_millis(5));
                }
                assert_eq!(
                    std::fs::read_to_string(&ready_c).unwrap(),
                    "OK",
                    "test precondition: foreign process must open WRITE_DAC during Phase 1"
                );
                *child_slot_c.lock().unwrap() = Some(child);
            })),
            None,
        )
        .unwrap();

        std::fs::write(&go, b"1").unwrap();
        let mut child = child_slot
            .lock()
            .unwrap()
            .take()
            .expect("child spawned in after_create hook");
        assert!(child.wait().unwrap().success());
        let attack = std::fs::read_to_string(&out).unwrap();
        let rc: i32 = attack
            .strip_prefix("ATTACK_RC=")
            .expect("ATTACK_RC prefix")
            .parse()
            .unwrap();
        assert!(
            rc == 233 || rc == ERROR_ACCESS_DENIED.0 as i32,
            "foreign WRITE_DAC SetSecurityInfo must fail after DisconnectNamedPipe, got {rc}"
        );

        let raw_h0 = HANDLE(lock.core().test_raw_handle(0) as *mut std::ffi::c_void);
        let sd = read_pipe_dacl_sddl(raw_h0).unwrap();
        let expected_owner = format!("O:{}", facts.user_sid);
        assert!(
            sd.starts_with(&expected_owner)
                && sd.contains("0x12019b")
                && sd.contains("(A;;RC;;;OW)")
                && sd.ends_with("S:AI(ML;;NWNR;;;ME)"),
            "unexpected hardened OWNER|DACL|LABEL SD after foreign attack: {sd}"
        );
        let self_ssi = apply_hardened_pipe_dacl(raw_h0, &init_sddl)
            .expect_err("narrowed handle 0 must not allow SetSecurityInfo");
        assert_eq!(
            self_ssi.raw_os_error(),
            Some(ERROR_ACCESS_DENIED.0 as i32),
            "B3-4 narrowed handle 0 must fail SetSecurityInfo with ERROR_ACCESS_DENIED"
        );
        assert_eq!(
            try_create_raw_pipe(&pname, false, 5),
            Err(ERROR_ACCESS_DENIED.0),
            "free-slot CreateNamedPipeW must fail with ERROR_ACCESS_DENIED"
        );

        // Positive client check across the narrowed handle pool.
        let cli = open_client_handle(&pname, 0);
        let mut srv = listener.accept().unwrap();
        write_all_sync_handle(cli.raw(), b"B34");
        let mut got = [0u8; 3];
        srv.read_exact(&mut got).unwrap();
        assert_eq!(&got, b"B34");
        drop((srv, cli));

        listener.stop(&mut lock);
        drop((listener, lock));
    }

    // 2) B3-1 readback-mismatch negative test: hook reverts DACL right before readback;
    //    bind MUST fail closed with InvalidData and 0 leaked/armed handles.
    {
        let pname = unique_test_pipe("b31-readback-fail");
        let audit = SlotDropAudit::new();
        let init_c = init_sddl.clone();
        let res = PipePoolListener::bind_with_phase_hooks(
            &pname,
            &init_sddl,
            &hardened_sddl,
            2,
            2,
            Some(audit.clone()),
            None,
            Some(Box::new(move |h0| {
                apply_hardened_pipe_dacl(h0, &init_c).unwrap();
            })),
        );
        let err = match res {
            Ok(_) => panic!("bind must fail closed on DACL readback mismatch"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("mismatch"));
        assert_eq!(audit.armed_on_drop.load(Ordering::SeqCst), 0);
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    // 3) B3-5 integrity-label readback-mismatch negative test: hook lowers the mandatory label
    //    to Low (`S:(ML;;NWNR;;;LW)`) while keeping the hardened OWNER + DACL intact; bind MUST
    //    fail closed with InvalidData ("mismatch"), 0 armed handles, and pipe name gone.
    {
        let pname = unique_test_pipe("b35-label-fail");
        let audit = SlotDropAudit::new();
        let hook_ran = Arc::new(AtomicBool::new(false));
        let hook_ran_c = hook_ran.clone();
        let hardened_c = hardened_sddl.clone();
        let expected_owner = format!("O:{}", facts.user_sid);
        let res = PipePoolListener::bind_with_phase_hooks(
            &pname,
            &init_sddl,
            &hardened_sddl,
            2,
            2,
            Some(audit.clone()),
            None,
            Some(Box::new(move |h0| {
                let low_sd = parse_sddl("S:(ML;;NWNR;;;LW)").unwrap();
                let mut present = false.into();
                let mut defaulted = false.into();
                let mut psacl: *mut ACL = std::ptr::null_mut();
                unsafe {
                    GetSecurityDescriptorSacl(low_sd.0, &mut present, &mut psacl, &mut defaulted)
                        .unwrap();
                    assert!(present.as_bool() && !psacl.is_null());
                    let rc = SetSecurityInfo(
                        h0,
                        SE_KERNEL_OBJECT,
                        LABEL_SECURITY_INFORMATION,
                        None,
                        None,
                        None,
                        Some(psacl),
                    );
                    assert_eq!(rc, ERROR_SUCCESS, "lowering label on h0 failed: {}", rc.0);
                }
                let live_sd = read_pipe_dacl_sddl(h0).unwrap();
                assert!(
                    live_sd.starts_with(&expected_owner)
                        && live_sd.contains("0x12019b")
                        && live_sd.contains("(A;;RC;;;OW)")
                        && live_sd.contains("(ML;;NWNR;;;LW)"),
                    "expected hardened OWNER+DACL with lowered LW label, got: {live_sd} (hardened={hardened_c})"
                );
                hook_ran_c.store(true, Ordering::SeqCst);
            })),
        );
        assert!(hook_ran.load(Ordering::SeqCst));
        let err = match res {
            Ok(_) => panic!("bind must fail closed on integrity-label readback mismatch"),
            Err(e) => e,
        };
        assert_eq!(err.kind(), ErrorKind::InvalidData);
        assert!(err.to_string().contains("mismatch"));
        assert!(err.to_string().contains("(ML;;NWNR;;;LW)"));
        assert!(err.to_string().contains("S:(ML;;NWNR;;;ME)"));
        assert_eq!(audit.armed_on_drop.load(Ordering::SeqCst), 0);
        assert_eq!(
            try_open_raw_client(&pname).err(),
            Some(ERROR_FILE_NOT_FOUND.0)
        );
    }

    let _ = std::fs::remove_dir_all(&tmp);
}

/// P-02 SSH Session 0 server role (marked #[ignore] because plain cargo test has only one logon).
/// Asserts expected admit outcome(s) and enforces an accept deadline (`MONIO_TWO_LOGON_TIMEOUT_MS`).
#[ignore = "needs two SSH logons"]
#[test]
fn two_logon_server() {
    let pipe_name = std::env::var("MONIO_TWO_LOGON_PIPE").expect("MONIO_TWO_LOGON_PIPE");
    let mode = std::env::var("MONIO_TWO_LOGON_MODE").unwrap_or_else(|_| "normal".into());
    let expect = std::env::var("MONIO_TWO_LOGON_EXPECT").unwrap_or_else(|_| {
        if mode.starts_with("widened:") {
            "logon_mismatch".into()
        } else {
            "ok".into()
        }
    });
    let timeout_ms: u64 = std::env::var("MONIO_TWO_LOGON_TIMEOUT_MS")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(15_000);
    let facts = host_facts_from_current_process().unwrap();
    let sddl = if let Some(other_logon) = mode.strip_prefix("widened:") {
        format!(
            "O:{}D:P(A;;0x0012019F;;;{})(A;;0x0012019F;;;{})(A;;RC;;;OW)S:(ML;;NWNR;;;ME)",
            facts.user_sid, facts.logon_sid, other_logon
        )
    } else {
        build_pipe_sddl(&facts)
    };
    println!(
        "two_logon_server user={} logon={} session={} mode={} expect={} timeout_ms={}",
        facts.user_sid, facts.logon_sid, facts.session_id, mode, expect, timeout_ms
    );
    let (listener, mut lock) = if mode.starts_with("widened:") {
        PipePoolListener::bind_unhardened(&pipe_name, &sddl, PIPE_POOL, None).unwrap()
    } else {
        bind_pool_two_phase(&pipe_name, &sddl, PIPE_POOL, None).unwrap()
    };
    let timeout = Duration::from_millis(timeout_ms);

    for step in expect.split('+') {
        let mut s = listener
            .accept_timeout(timeout)
            .expect("two_logon_server accept timed out");
        let res = admit_with_facts(&mut s, Instant::now() + Duration::from_secs(5), &facts);
        println!("two_logon_server step={step} admit={res:?}");
        match step {
            "ok" => assert_eq!(res, Ok(()), "expected same-logon client to be admitted"),
            "logon_mismatch" => assert_eq!(
                res,
                Err(AdmitRefusal::LogonSidMismatch),
                "expected second-logon client to be refused with LogonSidMismatch"
            ),
            other => panic!("unknown MONIO_TWO_LOGON_EXPECT step: {other}"),
        }
    }
    listener.stop(&mut lock);
}

/// P-02 SSH Session 0 client role (marked #[ignore] because plain cargo test has only one logon).
/// Requires `MONIO_TWO_LOGON_EXPECT` (`ok`, `denied`, `not_found`, `write_dac_denied`) and asserts the kernel outcome.
#[ignore = "needs two SSH logons"]
#[test]
fn two_logon_client() {
    let pipe_name = std::env::var("MONIO_TWO_LOGON_PIPE").expect("MONIO_TWO_LOGON_PIPE");
    let expect = std::env::var("MONIO_TWO_LOGON_EXPECT")
        .expect("MONIO_TWO_LOGON_EXPECT must be set to ok|denied|not_found|write_dac_denied");
    let facts = host_facts_from_current_process().unwrap();
    println!(
        "two_logon_client user={} logon={} session={} expect={}",
        facts.user_sid, facts.logon_sid, facts.session_id, expect
    );
    let desired_access = if expect == "write_dac_denied" {
        WRITE_DAC.0
    } else {
        GENERIC_READ.0 | GENERIC_WRITE.0
    };
    let res = try_open_raw_client_access(&pipe_name, desired_access);
    match &res {
        Ok(h) => {
            if desired_access != WRITE_DAC.0 {
                write_all_sync_handle(h.raw(), b"\x00\x00\x00\x01");
            }
            println!("two_logon_client open=OK");
        }
        Err(e) => {
            println!("two_logon_client open=ERR({e})");
        }
    }
    match expect.as_str() {
        "ok" => assert!(
            res.is_ok(),
            "expected CreateFileW Ok, got err={:?}",
            res.err()
        ),
        "denied" | "write_dac_denied" => assert_eq!(
            res.err(),
            Some(ERROR_ACCESS_DENIED.0),
            "expected ERROR_ACCESS_DENIED (5)"
        ),
        "not_found" => assert_eq!(
            res.err(),
            Some(ERROR_FILE_NOT_FOUND.0),
            "expected ERROR_FILE_NOT_FOUND (2)"
        ),
        other => panic!("unknown MONIO_TWO_LOGON_EXPECT: {other}"),
    }
}
