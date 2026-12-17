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

use super::pool::PipePoolListener;
use windows::Win32::Foundation::{ERROR_ACCESS_DENIED, ERROR_FILE_NOT_FOUND, ERROR_PIPE_BUSY};
use windows::Win32::Storage::FileSystem::FILE_SHARE_NONE;
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};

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
    let w = wide(pipe_name);
    let res = unsafe {
        CreateFileW(
            PCWSTR(w.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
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
    let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();
    assert_eq!(listener.open_handle_count(), PIPE_POOL as usize);

    // NC-12a: squatter fails (FIRST_PIPE_INSTANCE -> 5 ERROR_ACCESS_DENIED, ordinary -> 231 ERROR_PIPE_BUSY)
    assert_eq!(
        try_create_raw_pipe(&pname, true, PIPE_POOL),
        Err(ERROR_ACCESS_DENIED.0)
    );
    assert_eq!(
        try_create_raw_pipe(&pname, false, PIPE_POOL),
        Err(ERROR_PIPE_BUSY.0)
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
        Err(ERROR_PIPE_BUSY.0)
    );

    // I-3 / NC-12c: holding an old clone keeps its handle InUse and prevents premature re-arm;
    // dropping only one clone leaves the handle open, and `shutdown` only cancels that connection.
    let cli_hold = open_client_handle(&pname, 0);
    let s_hold = listener.accept().unwrap();
    let s_clone = s_hold.try_clone().unwrap();
    drop(s_hold);
    // Clone still held: shutdown does not close or re-arm; 48 instances remain busy.
    s_clone.shutdown(std::net::Shutdown::Both).unwrap();
    assert_eq!(listener.open_handle_count(), PIPE_POOL as usize);
    assert_eq!(
        try_create_raw_pipe(&pname, false, PIPE_POOL),
        Err(ERROR_PIPE_BUSY.0)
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
fn ws1a_t_shut_1_to_4_and_6_parking_and_endpoint_ordering() {
    let facts = host_facts_from_current_process().unwrap();
    let sddl = build_pipe_sddl(&facts);
    let tmp = std::env::temp_dir().join(format!("monio-tshut-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp).unwrap();
    let ep = tmp.join("host.endpoint");

    // T-SHUT-3: idle pool shutdown removes name and closes all 48 handles
    {
        let p_idle = unique_test_pipe("tshut3");
        let (listener, mut lock) = PipePoolListener::bind(&p_idle, &sddl, PIPE_POOL, None).unwrap();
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

    // T-SHUT-1 + T-SHUT-2 + T-SHUT-4: in-use approval stream survives stop, endpoint removed before
    // parked handles close, squatter never succeeds while endpoint exists, new host starts in same dir.
    let p_main = unique_test_pipe("tshut1");
    let (listener, mut lock) = PipePoolListener::bind(&p_main, &sddl, PIPE_POOL, None).unwrap();
    std::fs::write(&ep, p_main.as_bytes()).unwrap();
    lock.set_endpoint_path(ep.clone());
    let core_ref = lock.core().clone();

    let mut clients = Vec::new();
    for _ in 0..8 {
        clients.push(open_client_handle(&p_main, 0));
    }
    let mut active_streams = Vec::new();
    for _ in 0..8 {
        active_streams.push(listener.accept().unwrap());
    }
    // 1 blocked "approval" stream kept alive past shutdown
    let cli_blocked = open_client_handle(&p_main, 0);
    let stream_blocked = listener.accept().unwrap();

    // T-SHUT-6: put 7 streams into Closing (unread reply, client keeps pipe open)
    for mut s in active_streams.drain(..7) {
        let _ = s.write_all(b"UNREAD");
        drop(s);
    }
    active_streams.clear();
    drop(clients);

    // T-SHUT-4: race squatter while endpoint file still exists during stop
    let p_race = p_main.clone();
    let ep_race = ep.clone();
    let stop_race = std::sync::Arc::new(std::sync::atomic::AtomicBool::new(false));
    let sr2 = stop_race.clone();
    let squatter_th = std::thread::spawn(move || {
        while !sr2.load(Ordering::SeqCst) {
            let r_first = try_create_raw_pipe(&p_race, true, PIPE_POOL);
            let r_ord = try_create_raw_pipe(&p_race, false, PIPE_POOL);
            if ep_race.exists() {
                assert!(
                    r_first.is_err(),
                    "FIRST_PIPE_INSTANCE succeeded while endpoint existed"
                );
                assert!(
                    r_ord.is_err(),
                    "ordinary create succeeded while endpoint existed"
                );
            }
        }
    });

    let t0 = Instant::now();
    listener.stop(&mut lock);
    drop(listener);
    // Keep lock until blocked handler simulates approval delay, then drop lock:
    assert!(t0.elapsed() < Duration::from_secs(1));
    drop(lock);
    stop_race.store(true, Ordering::SeqCst);
    squatter_th.join().unwrap();

    assert!(!ep.exists());
    // T-SHUT-1: blocked stream is still the sole open handle (47 parked closed, 1 in-use intact)
    assert_eq!(core_ref.open_handle_count(), 1);
    assert!(stream_blocked.shutdown(std::net::Shutdown::Both).is_ok());

    // T-SHUT-2: new pool starts in same dir before blocked handler drops
    let p_new = unique_test_pipe("tshut2");
    let (l2, mut lock2) = PipePoolListener::bind(&p_new, &sddl, PIPE_POOL, None).unwrap();
    let c_new = open_client_handle(&p_new, 0);
    let _s_new = l2.accept().unwrap();
    drop(c_new);
    drop(_s_new);
    l2.stop(&mut lock2);
    drop(l2);
    drop(lock2);

    // Now blocked approval finishes and drops stream_blocked -> open_handle_count reaches 0
    drop(stream_blocked);
    drop(cli_blocked);
    assert_eq!(core_ref.open_handle_count(), 0);

    // T-SHUT-4p positive control: a 47-of-48 pool MUST allow ordinary create with nMaxInstances=48
    let p_47 = unique_test_pipe("tshut4p");
    let (l47, mut lock47) = PipePoolListener::bind_with_max(&p_47, &sddl, 47, 48, None).unwrap();
    assert_eq!(try_create_raw_pipe(&p_47, false, 48), Ok(()));
    l47.stop(&mut lock47);
    drop(l47);
    drop(lock47);

    let _ = std::fs::remove_dir_all(&tmp);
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
        let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();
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
        let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();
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
        let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();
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
        let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();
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
    let (listener, mut lock) = PipePoolListener::bind(&pname, &sddl, PIPE_POOL, None).unwrap();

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

    // T-CLOSE-6: 30 clients never read and never close; 10 subsequent normal clients succeed < 1 s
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

    let t0 = Instant::now();
    for j in 0..10u32 {
        let ch = open_client_handle(&pname, 0);
        let mut s = listener.accept().unwrap();
        let msg = format!("FAST-{j}");
        s.write_all(msg.as_bytes()).unwrap();
        s.shutdown(std::net::Shutdown::Both).unwrap();
        drop(s);
        let mut buf = vec![0u8; msg.len()];
        let n = read_all_sync_handle(ch.raw(), &mut buf);
        assert_eq!(&buf[..n], msg.as_bytes());
        drop(ch);
    }
    assert!(
        t0.elapsed() < Duration::from_secs(1),
        "30 stalled closings blocked normal clients for {:?}",
        t0.elapsed()
    );

    drop(stalled_clients);
    listener.stop(&mut lock);
    drop(listener);
    drop(lock);
}

/// P-02 SSH Session 0 server role (marked #[ignore] because plain cargo test has only one logon).
#[ignore = "needs two SSH logons"]
#[test]
fn two_logon_server() {
    let pipe_name = std::env::var("MONIO_TWO_LOGON_PIPE").expect("MONIO_TWO_LOGON_PIPE");
    let mode = std::env::var("MONIO_TWO_LOGON_MODE").unwrap_or_else(|_| "normal".into());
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
        "two_logon_server user={} logon={} session={} mode={}",
        facts.user_sid, facts.logon_sid, facts.session_id, mode
    );
    let (listener, mut lock) = PipePoolListener::bind(&pipe_name, &sddl, PIPE_POOL, None).unwrap();
    let mut s = listener.accept().unwrap();
    let res = admit_with_facts(&mut s, Instant::now() + Duration::from_secs(5), &facts);
    println!("two_logon_server admit={res:?}");
    listener.stop(&mut lock);
}

/// P-02 SSH Session 0 client role (marked #[ignore] because plain cargo test has only one logon).
#[ignore = "needs two SSH logons"]
#[test]
fn two_logon_client() {
    let pipe_name = std::env::var("MONIO_TWO_LOGON_PIPE").expect("MONIO_TWO_LOGON_PIPE");
    let facts = host_facts_from_current_process().unwrap();
    println!(
        "two_logon_client user={} logon={} session={}",
        facts.user_sid, facts.logon_sid, facts.session_id
    );
    match try_open_raw_client(&pipe_name) {
        Ok(h) => {
            write_all_sync_handle(h.raw(), b"\x00\x00\x00\x01");
            println!("two_logon_client open=OK");
        }
        Err(e) => {
            println!("two_logon_client open=ERR({e})");
        }
    }
}
