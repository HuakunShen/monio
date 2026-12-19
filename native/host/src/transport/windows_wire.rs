#![allow(unsafe_op_in_unsafe_fn)]
use super::windows::admit::admit_with_facts;
use super::windows::pipe::{PIPE_POOL, PipeStream};
use super::windows::pool::{PipePoolListener, PoolLock};
use super::windows::security::{
    HostTokenFacts, build_pipe_init_sddl, build_pipe_sddl, host_facts_from_current_process,
    parse_sddl, sid_to_string,
};
use super::windows::{OwnedHandle, wide};
use serde_json::json;
use sha2::{Digest, Sha256};
use std::io;
use std::path::{Path, PathBuf};
use std::sync::OnceLock;
use std::time::Instant;
use windows::Win32::Foundation::{
    ERROR_ALREADY_EXISTS, ERROR_SHARING_VIOLATION, FILETIME, GENERIC_READ, GENERIC_WRITE,
    GetLastError, HLOCAL, LocalFree,
};
use windows::Win32::Security::Authorization::{
    GetNamedSecurityInfoW, GetSecurityInfo, SE_FILE_OBJECT, SE_KERNEL_OBJECT,
    SetNamedSecurityInfoW, SetSecurityInfo,
};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
};
use windows::Win32::Storage::FileSystem::{
    BY_HANDLE_FILE_INFORMATION, CREATE_NEW, CreateDirectoryW, CreateFileW,
    FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
    FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_NONE,
    FILE_SHARE_READ, FILE_SHARE_WRITE, GetFileAttributesW, GetFileInformationByHandle,
    INVALID_FILE_ATTRIBUTES, MOVEFILE_REPLACE_EXISTING, MoveFileExW, OPEN_ALWAYS, OPEN_EXISTING,
    READ_CONTROL, SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WRITE_DAC, WriteFile,
};
use windows::Win32::System::Threading::{GetCurrentProcess, GetCurrentProcessId, GetProcessTimes};
use windows::core::PCWSTR;

pub(crate) type Stream = PipeStream;

pub(crate) struct Listener(PipePoolListener);

pub(crate) struct Incoming<'a> {
    inner: &'a PipePoolListener,
}

impl Iterator for Incoming<'_> {
    type Item = io::Result<Stream>;

    fn next(&mut self) -> Option<Self::Item> {
        Some(self.inner.accept())
    }
}

impl Listener {
    pub(crate) fn incoming(&self) -> Incoming<'_> {
        Incoming { inner: &self.0 }
    }
}

pub(crate) struct Lock {
    pipe_name: String,
    lock_file: Option<OwnedHandle>,
    pub(crate) pool_lock: Option<PoolLock>,
}

fn cached_host_facts() -> io::Result<&'static HostTokenFacts> {
    static FACTS: OnceLock<HostTokenFacts> = OnceLock::new();
    if let Some(f) = FACTS.get() {
        return Ok(f);
    }
    let f = host_facts_from_current_process()?;
    let _ = FACTS.set(f);
    Ok(FACTS.get().expect("HostTokenFacts initialized"))
}

fn current_process_create_time_u64() -> io::Result<u64> {
    let mut create = FILETIME::default();
    let mut exit = FILETIME::default();
    let mut kernel = FILETIME::default();
    let mut user = FILETIME::default();
    unsafe {
        GetProcessTimes(
            GetCurrentProcess(),
            &mut create,
            &mut exit,
            &mut kernel,
            &mut user,
        )
        .map_err(|_| io::Error::last_os_error())?;
    }
    Ok(((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64))
}

fn verify_plain_dir_not_reparse(p: &Path) -> io::Result<()> {
    let w = wide(&p.to_string_lossy());
    let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
    if attrs == INVALID_FILE_ATTRIBUTES {
        return Err(io::Error::last_os_error());
    }
    if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime dir must not be a reparse point",
        ));
    }
    if (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0 {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "runtime dir is not a directory",
        ));
    }
    Ok(())
}

fn secure_dir(p: &Path, user_sid: &str) -> io::Result<()> {
    let sddl = format!("O:{user_sid}D:P(A;OICI;FA;;;{user_sid})");
    let sd = parse_sddl(&sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: false.into(),
    };
    let wp = wide(&p.to_string_lossy());
    if !p.exists() {
        if let Some(parent) = p.parent()
            && !parent.as_os_str().is_empty()
        {
            std::fs::create_dir_all(parent)?;
        }
        let res = unsafe { CreateDirectoryW(PCWSTR(wp.as_ptr()), Some(&sa)) };
        if let Err(e) = res
            && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
        {
            return Err(io::Error::from(e));
        }
    }

    verify_plain_dir_not_reparse(p)?;

    unsafe {
        let mut powner = PSID::default();
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let rc = GetNamedSecurityInfoW(
            PCWSTR(wp.as_ptr()),
            SE_FILE_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut powner),
            None,
            None,
            None,
            &mut psd,
        );
        if rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        let owner_res = sid_to_string(powner);
        let _ = LocalFree(Some(HLOCAL(psd.0)));
        let owner = owner_res?;
        if !owner.eq_ignore_ascii_case(user_sid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "runtime dir owned by another user",
            ));
        }

        let mut present = windows::Win32::Foundation::BOOL(0);
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = windows::Win32::Foundation::BOOL(0);
        GetSecurityDescriptorDacl(sd.0, &mut present, &mut pdacl, &mut defaulted)
            .map_err(|_| io::Error::last_os_error())?;
        if !present.as_bool() || pdacl.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "protected dir DACL missing",
            ));
        }
        let set_rc = SetNamedSecurityInfoW(
            PCWSTR(wp.as_ptr()),
            SE_FILE_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(pdacl),
            None,
        );
        if set_rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(set_rc.0 as i32));
        }
    }
    Ok(())
}

fn write_protected_file_atomic(
    target: &Path,
    tmp: &Path,
    bytes: &[u8],
    user_sid: &str,
) -> io::Result<()> {
    let sddl = format!("O:{user_sid}D:P(A;;FA;;;{user_sid})");
    let sd = parse_sddl(&sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: false.into(),
    };
    // M-2: remove any pre-existing regular/symlink temp file first, then open with CREATE_NEW so
    // Windows cannot retain a wider pre-existing DACL or follow a pre-planted file symlink.
    let _ = std::fs::remove_file(tmp);
    let w_tmp = wide(&tmp.to_string_lossy());
    {
        let h = unsafe {
            CreateFileW(
                PCWSTR(w_tmp.as_ptr()),
                GENERIC_READ.0 | GENERIC_WRITE.0,
                FILE_SHARE_NONE,
                Some(&sa),
                CREATE_NEW,
                FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_OPEN_REPARSE_POINT.0),
                None,
            )
            .map_err(|_| io::Error::last_os_error())?
        };
        let owned = OwnedHandle::new(h);
        let mut off = 0usize;
        while off < bytes.len() {
            let mut written = 0u32;
            unsafe {
                WriteFile(owned.raw(), Some(&bytes[off..]), Some(&mut written), None)
                    .map_err(|_| io::Error::last_os_error())?;
            }
            if written == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "short write to host file",
                ));
            }
            off += written as usize;
        }
    }
    let w_target = wide(&target.to_string_lossy());
    unsafe {
        MoveFileExW(
            PCWSTR(w_tmp.as_ptr()),
            PCWSTR(w_target.as_ptr()),
            MOVEFILE_REPLACE_EXISTING,
        )
        .map_err(|_| io::Error::last_os_error())?;
    }
    Ok(())
}

pub fn prepare_endpoint(runtime_dir: &Path) -> io::Result<(PathBuf, Lock)> {
    let facts = cached_host_facts()?;
    secure_dir(runtime_dir, &facts.user_sid)?;

    let lock_path = runtime_dir.join("host.lock");
    let sddl = format!("O:{}D:P(A;;FA;;;{})", facts.user_sid, facts.user_sid);
    let sd = parse_sddl(&sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        bInheritHandle: false.into(),
    };
    let w_lock = wide(&lock_path.to_string_lossy());
    let lock_h = unsafe {
        CreateFileW(
            PCWSTR(w_lock.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0 | READ_CONTROL.0 | WRITE_DAC.0,
            FILE_SHARE_NONE,
            Some(&sa),
            OPEN_ALWAYS,
            FILE_FLAGS_AND_ATTRIBUTES(FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_OPEN_REPARSE_POINT.0),
            None,
        )
    };
    let lock_h = match lock_h {
        Ok(h) => OwnedHandle::new(h),
        Err(e) => {
            if unsafe { GetLastError() } == ERROR_SHARING_VIOLATION {
                return Err(io::Error::new(
                    io::ErrorKind::AddrInUse,
                    "a host is already running here",
                ));
            }
            return Err(io::Error::from(e));
        }
    };

    // M-2: verify host.lock is a plain non-reparse file owned by current user, and enforce DACL.
    unsafe {
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        GetFileInformationByHandle(lock_h.raw(), &mut info)
            .map_err(|_| io::Error::last_os_error())?;
        if (info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
            || (info.dwFileAttributes & FILE_ATTRIBUTE_DIRECTORY.0) != 0
        {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host.lock must be a plain non-reparse file",
            ));
        }
        let mut powner = PSID::default();
        let mut psd = PSECURITY_DESCRIPTOR::default();
        let rc = GetSecurityInfo(
            lock_h.raw(),
            SE_KERNEL_OBJECT,
            OWNER_SECURITY_INFORMATION,
            Some(&mut powner),
            None,
            None,
            None,
            Some(&mut psd),
        );
        if rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(rc.0 as i32));
        }
        let owner_res = sid_to_string(powner);
        let _ = LocalFree(Some(HLOCAL(psd.0)));
        let owner = owner_res?;
        if !owner.eq_ignore_ascii_case(&facts.user_sid) {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "host.lock owned by another user",
            ));
        }

        let mut present = windows::Win32::Foundation::BOOL(0);
        let mut pdacl: *mut ACL = std::ptr::null_mut();
        let mut defaulted = windows::Win32::Foundation::BOOL(0);
        GetSecurityDescriptorDacl(sd.0, &mut present, &mut pdacl, &mut defaulted)
            .map_err(|_| io::Error::last_os_error())?;
        if !present.as_bool() || pdacl.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::PermissionDenied,
                "protected lock DACL missing",
            ));
        }
        let set_rc = SetSecurityInfo(
            lock_h.raw(),
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(pdacl),
            None,
        );
        if set_rc.0 != 0 {
            return Err(io::Error::from_raw_os_error(set_rc.0 as i32));
        }
    }

    let endpoint_path = runtime_dir.join("host.endpoint");
    if endpoint_path.exists() {
        std::fs::remove_file(&endpoint_path)?;
    }
    let stale_token = runtime_dir.join("host.token");
    if stale_token.exists() {
        let _ = std::fs::remove_file(&stale_token);
    }
    let legacy_sock = runtime_dir.join("host.sock");
    if legacy_sock.exists() {
        let _ = std::fs::remove_file(&legacy_sock);
    }

    let user_hash = Sha256::digest(facts.user_sid.as_bytes());
    let user_prefix: String = user_hash[..4].iter().map(|b| format!("{b:02x}")).collect();
    let mut rand = [0u8; 16];
    getrandom::fill(&mut rand).map_err(|e| io::Error::other(format!("getrandom failed: {e}")))?;
    let rand_hex: String = rand.iter().map(|b| format!("{b:02x}")).collect();
    let pipe_name = format!(
        r"\\.\pipe\monio-{}-s{}-{}",
        user_prefix, facts.session_id, rand_hex
    );

    Ok((
        endpoint_path,
        Lock {
            pipe_name,
            lock_file: Some(lock_h),
            pool_lock: None,
        },
    ))
}

pub fn bind_listener(lock: &mut Lock, endpoint_path: &Path) -> io::Result<Listener> {
    let facts = cached_host_facts()?;
    let init_sddl = build_pipe_init_sddl(facts);
    let hardened_sddl = build_pipe_sddl(facts);
    let lock_file = lock.lock_file.take();
    let (pool, mut pool_lock) = PipePoolListener::bind(
        &lock.pipe_name,
        &init_sddl,
        Some(&hardened_sddl),
        PIPE_POOL,
        lock_file,
    )?;
    pool_lock.set_endpoint_path(endpoint_path.to_path_buf());
    lock.pool_lock = Some(pool_lock);

    let pid = unsafe { GetCurrentProcessId() };
    let create_time = current_process_create_time_u64()?;
    let payload = json!({
        "pipe": lock.pipe_name,
        "pid": pid,
        "createTime": create_time,
    });
    let bytes = serde_json::to_vec(&payload)
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e.to_string()))?;
    let tmp_path = endpoint_path.with_file_name("host.endpoint.tmp");
    write_protected_file_atomic(endpoint_path, &tmp_path, &bytes, &facts.user_sid)?;
    Ok(Listener(pool))
}

#[cfg(test)]
static TEST_PRE_TOKEN_PAUSE_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

#[cfg(test)]
pub(crate) fn set_test_pre_token_pause_ms(ms: u64) {
    TEST_PRE_TOKEN_PAUSE_MS.store(ms, std::sync::atomic::Ordering::SeqCst);
}

pub fn write_token_file(runtime_dir: &Path, token_path: &Path, token: &str) -> io::Result<()> {
    #[cfg(test)]
    {
        let pause = TEST_PRE_TOKEN_PAUSE_MS.load(std::sync::atomic::Ordering::SeqCst);
        if pause > 0 {
            std::thread::sleep(std::time::Duration::from_millis(pause));
        }
    }
    let facts = cached_host_facts()?;
    verify_plain_dir_not_reparse(runtime_dir)?;
    let tmp = runtime_dir.join("host.token.tmp");
    write_protected_file_atomic(token_path, &tmp, token.as_bytes(), &facts.user_sid)
}

pub fn wake_listener(lock: &Lock, _socket: &Path) {
    if let Some(pl) = &lock.pool_lock {
        pl.stop_pool();
    }
}

pub fn admit(s: &mut Stream, due: Instant) -> bool {
    let Ok(facts) = cached_host_facts() else {
        return false;
    };
    admit_with_facts(s, due, facts).is_ok()
}

pub fn connect_raw(runtime_dir: &Path) -> io::Result<Stream> {
    let ep_path = runtime_dir.join("host.endpoint");
    let raw = std::fs::read(&ep_path)?;
    let v: serde_json::Value =
        serde_json::from_slice(&raw).map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    let pipe_name = v
        .get("pipe")
        .and_then(|p| p.as_str())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing pipe field"))?;
    let w_pipe = wide(pipe_name);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: false.into(),
    };
    let h = unsafe {
        CreateFileW(
            PCWSTR(w_pipe.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&sa),
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_ATTRIBUTE_NORMAL.0
                    | FILE_FLAG_OVERLAPPED.0
                    | SECURITY_SQOS_PRESENT.0
                    | SECURITY_IDENTIFICATION.0,
            ),
            None,
        )
        .map_err(|_| io::Error::last_os_error())?
    };
    PipeStream::new_standalone(OwnedHandle::new(h))
}

#[cfg(test)]
pub fn test_pair() -> io::Result<(Stream, Stream)> {
    use super::windows::pipe::PIPE_BUFFER_BYTES;
    use super::windows::security::{create_non_inheritable_event, create_pipe_instance};
    use std::sync::atomic::{AtomicU64, Ordering};
    use windows::Win32::Foundation::{ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, WAIT_OBJECT_0};
    use windows::Win32::System::IO::{GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::ConnectNamedPipe;
    use windows::Win32::System::Threading::WaitForSingleObject;

    static SEQ: AtomicU64 = AtomicU64::new(1);
    let facts = cached_host_facts()?;
    let sddl = build_pipe_sddl(facts);
    let name = format!(
        r"\\.\pipe\monio-test-pair-{}-{}",
        std::process::id(),
        SEQ.fetch_add(1, Ordering::Relaxed)
    );
    let srv = create_pipe_instance(&name, true, 1, &sddl, PIPE_BUFFER_BYTES)?;
    let ev = create_non_inheritable_event(true, false)?;
    let mut ov = OVERLAPPED {
        hEvent: ev.raw(),
        ..Default::default()
    };
    let connected_sync = unsafe { ConnectNamedPipe(srv.raw(), Some(&mut ov)) };
    let pending = if connected_sync.is_err() {
        let err = unsafe { GetLastError() };
        if err == ERROR_IO_PENDING {
            true
        } else if err == ERROR_PIPE_CONNECTED {
            false
        } else {
            return Err(io::Error::from_raw_os_error(err.0 as i32));
        }
    } else {
        false
    };

    let w_name = wide(&name);
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: false.into(),
    };
    let cli = unsafe {
        CreateFileW(
            PCWSTR(w_name.as_ptr()),
            GENERIC_READ.0 | GENERIC_WRITE.0,
            FILE_SHARE_READ | FILE_SHARE_WRITE,
            Some(&sa),
            OPEN_EXISTING,
            FILE_FLAGS_AND_ATTRIBUTES(
                FILE_ATTRIBUTE_NORMAL.0
                    | FILE_FLAG_OVERLAPPED.0
                    | SECURITY_SQOS_PRESENT.0
                    | SECURITY_IDENTIFICATION.0,
            ),
            None,
        )
        .map_err(|_| io::Error::last_os_error())?
    };

    if pending {
        let w = unsafe { WaitForSingleObject(ev.raw(), 5000) };
        if w != WAIT_OBJECT_0 {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "test_pair connect"));
        }
        let mut tr = 0u32;
        unsafe {
            GetOverlappedResult(srv.raw(), &ov, &mut tr, true)
                .map_err(|_| io::Error::last_os_error())?;
        }
    }

    Ok((
        PipeStream::new_standalone(srv)?,
        PipeStream::new_standalone(OwnedHandle::new(cli))?,
    ))
}
