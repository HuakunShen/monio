use super::admit::{AdmitRefusal, admit_with_facts, evaluate_client_token};
use super::pipe::{PIPE_BUFFER_BYTES, PIPE_POOL, PipeStream};
use super::security::{
    HostTokenFacts, build_pipe_sddl, create_non_inheritable_event, create_pipe_instance,
    create_pipe_instance_with_flags, host_facts_from_current_process, parse_sddl, sid_to_string,
};
use super::{OwnedHandle, wide};
use monio_native_core::wire;
use std::io::{ErrorKind, Read, Write};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    CloseHandle, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, GENERIC_READ, GENERIC_WRITE, GetLastError,
    HANDLE, HLOCAL, LocalFree, WAIT_OBJECT_0,
};
use windows::Win32::Security::Authorization::{GetSecurityInfo, SE_KERNEL_OBJECT};
use windows::Win32::Security::{
    ACL, CREATE_RESTRICTED_TOKEN_FLAGS, CreateRestrictedToken, CreateWellKnownSid,
    DACL_SECURITY_INFORMATION, DuplicateToken, DuplicateTokenEx, GetAce, GetAclInformation,
    GetSecurityDescriptorControl, LABEL_SECURITY_INFORMATION, LUA_TOKEN,
    OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    SID_AND_ATTRIBUTES, SYSTEM_MANDATORY_LABEL_ACE, SecurityIdentification, SetTokenInformation,
    TOKEN_ADJUST_DEFAULT, TOKEN_ASSIGN_PRIMARY, TOKEN_DUPLICATE, TOKEN_MANDATORY_LABEL,
    TOKEN_QUERY, TokenIntegrityLevel, TokenPrimary, WinLowLabelSid, WinWorldSid,
};
use windows::Win32::Storage::FileSystem::{
    CreateFileW, FILE_ATTRIBUTE_NORMAL, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ,
    FILE_SHARE_WRITE, OPEN_EXISTING, SECURITY_ANONYMOUS, SECURITY_SQOS_PRESENT,
};
use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, GetNamedPipeInfo, NAMED_PIPE_MODE};
use windows::Win32::System::Threading::{
    CREATE_NO_WINDOW, CreateProcessAsUserW, GetCurrentProcess, GetExitCodeProcess,
    OpenProcessToken, PROCESS_INFORMATION, STARTF_USESHOWWINDOW, STARTUPINFOW, WaitForSingleObject,
};
use windows::core::{PCWSTR, PWSTR};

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

#[test]
fn ws1a_host_facts_has_logon_sid_and_sddl_omits_group() {
    let facts = host_facts_from_current_process().unwrap();
    assert!(facts.user_sid.starts_with("S-1-5-"));
    assert!(facts.logon_sid.starts_with("S-1-5-5-"));
    let sddl = build_pipe_sddl(&facts);
    assert!(sddl.contains(&format!("O:{}D:P", facts.user_sid)));
    assert!(sddl.contains(&format!("(A;;0x0012019F;;;{})", facts.logon_sid)));
    assert!(sddl.contains("(A;;RC;;;OW)S:(ML;;NWNR;;;ME)"));
    assert!(!sddl.contains("G:"));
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
    assert!(t0.elapsed() < Duration::from_secs(2));

    // 2) NC-24b: partial 3-byte client
    let (_n2, mut s2, c2) = spawn_pipe_pair("partial3", &sddl, 0);
    write_all_sync_handle(c2.raw(), b"\x00\x00\x00");
    let t1 = Instant::now();
    let r2 = admit_with_facts(&mut s2, t1 + Duration::from_millis(120), &facts);
    assert_eq!(r2, Err(AdmitRefusal::PreauthTimeout));
    assert!(t1.elapsed() < Duration::from_secs(2));

    // 3) NC-24d: shutdown while waiting in admit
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
    assert!(t2.elapsed() < Duration::from_secs(2));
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
fn ws1a_admit_refuses_restricting_sid_and_wrong_user_and_wrong_logon() {
    let facts = host_facts_from_current_process().unwrap();

    // Token check unit controls (O-01 + LUA_TOKEN + synthetic wrong user/logon)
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

    // NC-1s-sim: wrong logon SID in host facts -> LogonSidMismatch over real pipe
    let real_sddl = build_pipe_sddl(&facts);
    let (_n1, mut s1, c1) = spawn_pipe_pair("logon-nc", &real_sddl, 0);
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

    // Wrong user SID in host facts -> UserSidMismatch over real pipe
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

#[test]
fn ws1a_low_il_child_helper() {
    let Ok(pipe_name) = std::env::var("MONIO_WS1A_LOW_PIPE") else {
        return;
    };
    let h = open_client_handle(&pipe_name, 0);
    write_all_sync_handle(h.raw(), b"\x00\x00\x00\x01");
    std::thread::sleep(Duration::from_millis(150));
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

    // Build Low-IL primary token and spawn child running `ws1a_low_il_child_helper`.
    let child_pi = unsafe {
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
            Label: windows::Win32::Security::SID_AND_ATTRIBUTES {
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

        let _sd_keep = parse_sddl("S:(ML;;NW;;;LW)").unwrap();
        let exe = std::env::current_exe().unwrap();
        let cmd = format!(
            "\"{}\" --exact transport::windows::tests::ws1a_low_il_child_helper --nocapture",
            exe.display()
        );
        let mut wcmd = wide(&cmd);
        let env_block = wide(&format!("MONIO_WS1A_LOW_PIPE={name}\0"));
        let si = STARTUPINFOW {
            cb: std::mem::size_of::<STARTUPINFOW>() as u32,
            dwFlags: STARTF_USESHOWWINDOW,
            ..Default::default()
        };
        let mut pi = PROCESS_INFORMATION::default();
        CreateProcessAsUserW(
            Some(primary.raw()),
            None,
            Some(PWSTR(wcmd.as_mut_ptr())),
            None,
            None,
            false,
            CREATE_NO_WINDOW | windows::Win32::System::Threading::CREATE_UNICODE_ENVIRONMENT,
            Some(env_block.as_ptr().cast()),
            None,
            &si,
            &mut pi,
        )
        .expect("CreateProcessAsUserW Low IL");
        pi
    };

    connect_pipe_server(&srv_h);
    let mut stream = PipeStream::new_standalone(srv_h).unwrap();
    let res = admit_with_facts(&mut stream, Instant::now() + Duration::from_secs(3), &facts);

    unsafe {
        WaitForSingleObject(child_pi.hProcess, 5000);
        let mut code = 1u32;
        let _ = GetExitCodeProcess(child_pi.hProcess, &mut code);
        let _ = CloseHandle(child_pi.hThread);
        let _ = CloseHandle(child_pi.hProcess);
        assert_eq!(code, 0);
    }

    assert_eq!(res, Err(AdmitRefusal::LowIntegrity));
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

    // Only assert differential if non-reject SMB loopback succeeds on this host (LanmanServer up).
    if test_smb(false).is_ok() {
        assert_eq!(
            test_smb(true),
            Err(5),
            "PIPE_REJECT_REMOTE_CLIENTS must refuse SMB loopback with ERROR_ACCESS_DENIED (5)"
        );
    }
}
