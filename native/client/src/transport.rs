#[cfg(unix)]
mod imp {
    use crate::ClientError;
    use std::os::unix::net::UnixStream;
    use std::path::Path;

    pub type Stream = UnixStream;

    pub fn connect(sock: &Path) -> Result<Stream, ClientError> {
        verify_private_path(sock)?;
        let stream = UnixStream::connect(sock)?;
        verify_peer(&stream)?;
        Ok(stream)
    }

    /// Refuse to send credentials to an impostor: the runtime dir must be a plain 0700
    /// directory owned by us, and the socket must be ours and not group/world accessible.
    fn verify_private_path(sock: &Path) -> Result<(), ClientError> {
        use std::os::unix::fs::MetadataExt;
        let bad = |m: &str| ClientError::Protocol(format!("untrusted host endpoint: {m}"));
        let me = unsafe { libc::geteuid() };
        if let Some(dir) = sock.parent() {
            let d = std::fs::symlink_metadata(dir)?;
            if d.file_type().is_symlink() || !d.is_dir() || d.uid() != me || d.mode() & 0o077 != 0 {
                return Err(bad(
                    "runtime dir must be a private directory owned by the current user",
                ));
            }
        }
        let s = std::fs::symlink_metadata(sock)?;
        if s.file_type().is_symlink() || s.uid() != me || s.mode() & 0o077 != 0 {
            return Err(bad("socket must be owned by the current user and private"));
        }
        Ok(())
    }

    fn verify_peer(s: &UnixStream) -> Result<(), ClientError> {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "macos")]
        let uid = unsafe {
            let (mut u, mut g) = (0, 0);
            (libc::getpeereid(s.as_raw_fd(), &mut u, &mut g) == 0).then_some(u)
        };
        #[cfg(target_os = "linux")]
        let uid = unsafe {
            let mut c: libc::ucred = std::mem::zeroed();
            let mut l = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            (libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut c as *mut _ as *mut _,
                &mut l,
            ) == 0)
                .then_some(c.uid)
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let uid: Option<u32> = {
            let _ = s;
            None
        };
        if uid != Some(unsafe { libc::geteuid() }) {
            return Err(ClientError::Protocol(
                "untrusted host endpoint: peer is a different user".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(windows)]
mod win_imp {
    #![allow(unsafe_op_in_unsafe_fn)]
    use crate::ClientError;
    use std::ffi::{OsStr, c_void};
    use std::io;
    use std::os::windows::ffi::OsStrExt;
    use std::path::{Path, PathBuf};
    use windows::Win32::Foundation::{
        CloseHandle, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
        ERROR_PIPE_NOT_CONNECTED, FILETIME, GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE,
        HLOCAL, LocalFree, WAIT_OBJECT_0,
    };
    use windows::Win32::Security::Authorization::{
        ConvertSidToStringSidW, GetNamedSecurityInfoW, SE_FILE_OBJECT,
    };
    use windows::Win32::Security::{
        ACCESS_ALLOWED_ACE, ACL, ACL_SIZE_INFORMATION, AclSizeInformation,
        DACL_SECURITY_INFORMATION, EqualSid, GetAce, GetAclInformation, GetTokenInformation,
        OWNER_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_GROUPS,
        TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenSessionId, TokenUser,
    };
    use windows::Win32::Storage::FileSystem::{
        CreateFileW, FILE_ATTRIBUTE_DIRECTORY, FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT,
        FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES, FILE_SHARE_READ, FILE_SHARE_WRITE,
        GetFileAttributesW, INVALID_FILE_ATTRIBUTES, OPEN_EXISTING, ReadFile,
        SECURITY_IDENTIFICATION, SECURITY_SQOS_PRESENT, WriteFile,
    };
    use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
    use windows::Win32::System::Pipes::GetNamedPipeServerProcessId;
    use windows::Win32::System::Threading::{
        CreateEventW, GetCurrentProcess, GetProcessTimes, INFINITE, OpenProcess, OpenProcessToken,
        PROCESS_QUERY_LIMITED_INFORMATION, WaitForSingleObject,
    };
    use windows::core::{PCWSTR, PWSTR};

    pub(super) struct OwnedHandle(pub(super) HANDLE);
    unsafe impl Send for OwnedHandle {}
    unsafe impl Sync for OwnedHandle {}
    impl Drop for OwnedHandle {
        fn drop(&mut self) {
            if !self.0.is_invalid() && !self.0.0.is_null() {
                unsafe {
                    let _ = CloseHandle(self.0);
                }
            }
        }
    }

    pub struct Stream {
        handle: OwnedHandle,
    }

    pub(super) fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    pub(super) fn create_non_inheritable_event() -> io::Result<OwnedHandle> {
        let sa = SECURITY_ATTRIBUTES {
            nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
            lpSecurityDescriptor: std::ptr::null_mut(),
            bInheritHandle: false.into(),
        };
        let h = unsafe { CreateEventW(Some(&sa), true, false, None) }
            .map_err(|_| io::Error::last_os_error())?;
        Ok(OwnedHandle(h))
    }

    impl std::io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let ev = create_non_inheritable_event()?;
            let mut ov = OVERLAPPED {
                hEvent: ev.0,
                ..Default::default()
            };
            let mut n = 0u32;
            let to_read = buf.len().min(u32::MAX as usize) as u32;
            let r = unsafe {
                ReadFile(
                    self.handle.0,
                    Some(&mut buf[..to_read as usize]),
                    Some(&mut n),
                    Some(&mut ov),
                )
            };
            match r {
                Ok(()) => Ok(n as usize),
                Err(_) => {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_IO_PENDING {
                        let w = unsafe { WaitForSingleObject(ev.0, INFINITE) };
                        if w != WAIT_OBJECT_0 {
                            unsafe {
                                let _ = CancelIoEx(self.handle.0, Some(&ov));
                                let mut tr = 0u32;
                                let _ = GetOverlappedResult(self.handle.0, &ov, &mut tr, true);
                            }
                            return Err(io::Error::last_os_error());
                        }
                        let mut tr = 0u32;
                        let gor = unsafe { GetOverlappedResult(self.handle.0, &ov, &mut tr, true) };
                        return match gor {
                            Ok(()) => Ok(tr as usize),
                            Err(_) => {
                                let e = unsafe { GetLastError() };
                                if e == ERROR_BROKEN_PIPE
                                    || e == ERROR_PIPE_NOT_CONNECTED
                                    || e == ERROR_NO_DATA
                                    || e == ERROR_OPERATION_ABORTED
                                {
                                    Ok(0)
                                } else {
                                    Err(io::Error::from_raw_os_error(e.0 as i32))
                                }
                            }
                        };
                    }
                    if err == ERROR_BROKEN_PIPE
                        || err == ERROR_PIPE_NOT_CONNECTED
                        || err == ERROR_NO_DATA
                        || err == ERROR_OPERATION_ABORTED
                    {
                        Ok(0)
                    } else {
                        Err(io::Error::from_raw_os_error(err.0 as i32))
                    }
                }
            }
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            if buf.is_empty() {
                return Ok(0);
            }
            let ev = create_non_inheritable_event()?;
            let mut ov = OVERLAPPED {
                hEvent: ev.0,
                ..Default::default()
            };
            let mut n = 0u32;
            let to_write = buf.len().min(u32::MAX as usize) as u32;
            let r = unsafe {
                WriteFile(
                    self.handle.0,
                    Some(&buf[..to_write as usize]),
                    Some(&mut n),
                    Some(&mut ov),
                )
            };
            match r {
                Ok(()) => Ok(n as usize),
                Err(_) => {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_IO_PENDING {
                        let w = unsafe { WaitForSingleObject(ev.0, INFINITE) };
                        if w != WAIT_OBJECT_0 {
                            unsafe {
                                let _ = CancelIoEx(self.handle.0, Some(&ov));
                                let mut tr = 0u32;
                                let _ = GetOverlappedResult(self.handle.0, &ov, &mut tr, true);
                            }
                            return Err(io::Error::last_os_error());
                        }
                        let mut tr = 0u32;
                        unsafe {
                            GetOverlappedResult(self.handle.0, &ov, &mut tr, true)
                                .map_err(|_| io::Error::last_os_error())?;
                        }
                        return Ok(tr as usize);
                    }
                    Err(io::Error::from_raw_os_error(err.0 as i32))
                }
            }
        }

        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    fn bad(msg: &str) -> ClientError {
        ClientError::Protocol(format!("untrusted host endpoint: {msg}"))
    }

    pub(super) fn sid_string(psid: PSID) -> io::Result<String> {
        unsafe {
            let mut p = PWSTR::null();
            ConvertSidToStringSidW(psid, &mut p).map_err(|_| io::Error::last_os_error())?;
            if p.is_null() {
                return Err(io::Error::new(io::ErrorKind::InvalidData, "null sid"));
            }
            let mut len = 0usize;
            while *p.0.add(len) != 0 {
                len += 1;
            }
            let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len));
            let _ = LocalFree(Some(HLOCAL(p.0.cast())));
            Ok(s)
        }
    }

    const SE_GROUP_ENABLED: u32 = 0x0000_0004;
    const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

    #[derive(Clone, Debug, PartialEq, Eq)]
    pub(super) struct TokenIdentityFacts {
        pub(super) user_sid: String,
        pub(super) session_id: u32,
        pub(super) logon_sids: Vec<String>,
    }

    fn get_token_info(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u8>> {
        unsafe {
            let mut len = 0u32;
            let _ = GetTokenInformation(tok, class, None, 0, &mut len);
            if len == 0 {
                return Err(io::Error::last_os_error());
            }
            let mut buf = vec![0u8; len as usize];
            GetTokenInformation(tok, class, Some(buf.as_mut_ptr().cast()), len, &mut len)
                .map_err(|_| io::Error::last_os_error())?;
            buf.truncate(len as usize);
            Ok(buf)
        }
    }

    fn token_user_sid_bytes(tok: HANDLE) -> io::Result<Vec<u8>> {
        get_token_info(tok, TokenUser)
    }

    pub(super) fn token_identity_facts(tok: HANDLE) -> io::Result<TokenIdentityFacts> {
        let user_buf = get_token_info(tok, TokenUser)?;
        if user_buf.len() < std::mem::size_of::<TOKEN_USER>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short TokenUser",
            ));
        }
        let tu = unsafe { &*(user_buf.as_ptr() as *const TOKEN_USER) };
        let user_sid = sid_string(tu.User.Sid)?;

        let mut session_id = 0u32;
        let mut slen = 0u32;
        unsafe {
            GetTokenInformation(
                tok,
                TokenSessionId,
                Some((&mut session_id as *mut u32).cast()),
                4,
                &mut slen,
            )
            .map_err(|_| io::Error::last_os_error())?;
        }

        let grp_buf = get_token_info(tok, TokenGroups)?;
        if grp_buf.len() < std::mem::size_of::<TOKEN_GROUPS>() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "short TokenGroups",
            ));
        }
        let mut logon_sids = Vec::new();
        unsafe {
            let tg = &*(grp_buf.as_ptr() as *const TOKEN_GROUPS);
            let groups = std::slice::from_raw_parts(tg.Groups.as_ptr(), tg.GroupCount as usize);
            for g in groups {
                if (g.Attributes & SE_GROUP_LOGON_ID) == SE_GROUP_LOGON_ID
                    && (g.Attributes & SE_GROUP_ENABLED) != 0
                {
                    logon_sids.push(sid_string(g.Sid)?);
                }
            }
        }
        Ok(TokenIdentityFacts {
            user_sid,
            session_id,
            logon_sids,
        })
    }

    #[cfg(test)]
    thread_local! {
        static BYPASS_C03_LOGON_CHECK_NC: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    #[cfg(test)]
    pub(super) struct BypassC03LogonCheckNcGuard {
        prev: bool,
    }

    #[cfg(test)]
    impl BypassC03LogonCheckNcGuard {
        pub(super) fn enter() -> Self {
            let prev = BYPASS_C03_LOGON_CHECK_NC.with(|c| c.replace(true));
            Self { prev }
        }

        pub(super) fn is_active() -> bool {
            BYPASS_C03_LOGON_CHECK_NC.with(|c| c.get())
        }
    }

    #[cfg(test)]
    impl Drop for BypassC03LogonCheckNcGuard {
        fn drop(&mut self) {
            BYPASS_C03_LOGON_CHECK_NC.with(|c| c.set(self.prev));
        }
    }

    pub(super) fn verify_server_identity(
        client: &TokenIdentityFacts,
        server: &TokenIdentityFacts,
    ) -> Result<(), ClientError> {
        if !server.user_sid.eq_ignore_ascii_case(&client.user_sid) {
            return Err(bad("server user SID mismatch"));
        }
        if server.session_id != client.session_id {
            return Err(bad("server session ID mismatch"));
        }
        #[cfg(test)]
        let bypass_logon_nc = BYPASS_C03_LOGON_CHECK_NC.with(|c| c.get());
        #[cfg(not(test))]
        let bypass_logon_nc = false;

        if !bypass_logon_nc
            && (client.logon_sids.is_empty()
                || server.logon_sids.is_empty()
                || !server
                    .logon_sids
                    .iter()
                    .any(|s| client.logon_sids.iter().any(|c| c.eq_ignore_ascii_case(s))))
        {
            return Err(bad("server logon SID mismatch"));
        }
        Ok(())
    }

    fn verify_path_security(
        path: &Path,
        expect_dir: bool,
        my_sid: PSID,
        my_sid_str: &str,
    ) -> Result<(), ClientError> {
        let w = wide(&path.to_string_lossy());
        let attrs = unsafe { GetFileAttributesW(PCWSTR(w.as_ptr())) };
        if attrs == INVALID_FILE_ATTRIBUTES {
            return Err(ClientError::Io(io::Error::last_os_error()));
        }
        if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0 {
            return Err(bad("path must not be a reparse point"));
        }
        let is_dir = (attrs & FILE_ATTRIBUTE_DIRECTORY.0) != 0;
        if is_dir != expect_dir {
            return Err(bad(if expect_dir {
                "runtime dir is not a directory"
            } else {
                "endpoint is not a regular file"
            }));
        }

        unsafe {
            let mut powner = PSID::default();
            let mut pdacl: *mut ACL = std::ptr::null_mut();
            let mut psd = PSECURITY_DESCRIPTOR::default();
            let rc = GetNamedSecurityInfoW(
                PCWSTR(w.as_ptr()),
                SE_FILE_OBJECT,
                OWNER_SECURITY_INFORMATION | DACL_SECURITY_INFORMATION,
                Some(&mut powner),
                None,
                Some(&mut pdacl),
                None,
                &mut psd,
            );
            if rc.0 != 0 {
                return Err(ClientError::Io(io::Error::from_raw_os_error(rc.0 as i32)));
            }
            struct SdGuard(PSECURITY_DESCRIPTOR);
            impl Drop for SdGuard {
                fn drop(&mut self) {
                    if !self.0.0.is_null() {
                        unsafe {
                            let _ = LocalFree(Some(HLOCAL(self.0.0)));
                        }
                    }
                }
            }
            let _sd_guard = SdGuard(psd);

            if powner.0.is_null() {
                return Err(bad("missing owner"));
            }
            let owner = sid_string(powner)?;
            if !owner.eq_ignore_ascii_case(my_sid_str) {
                return Err(bad("path owned by another user"));
            }
            if pdacl.is_null() {
                return Err(bad("null DACL on endpoint path"));
            }
            let mut info = ACL_SIZE_INFORMATION::default();
            GetAclInformation(
                pdacl,
                (&mut info as *mut ACL_SIZE_INFORMATION).cast(),
                std::mem::size_of::<ACL_SIZE_INFORMATION>() as u32,
                AclSizeInformation,
            )
            .map_err(|_| ClientError::Io(io::Error::last_os_error()))?;
            for i in 0..info.AceCount {
                let mut pace: *mut c_void = std::ptr::null_mut();
                GetAce(pdacl, i, &mut pace)
                    .map_err(|_| ClientError::Io(io::Error::last_os_error()))?;
                let ace = &*(pace as *const ACCESS_ALLOWED_ACE);
                if ace.Header.AceType != 0 {
                    return Err(bad("non-allow ACE in endpoint DACL"));
                }
                let ace_sid = PSID((&ace.SidStart as *const u32).cast_mut().cast());
                if EqualSid(ace_sid, my_sid).is_err() {
                    return Err(bad("endpoint DACL grants access to another principal"));
                }
            }
        }
        Ok(())
    }

    fn resolve_endpoint_path(sock: &Path) -> PathBuf {
        if sock.file_name() == Some(OsStr::new("host.sock")) {
            sock.with_file_name("host.endpoint")
        } else {
            sock.to_path_buf()
        }
    }

    pub fn connect(sock: &Path) -> Result<Stream, ClientError> {
        let ep_path = resolve_endpoint_path(sock);

        let mut raw_tok = HANDLE::default();
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw_tok)
                .map_err(|_| ClientError::Io(io::Error::last_os_error()))?;
        }
        let my_tok = OwnedHandle(raw_tok);
        let my_buf = token_user_sid_bytes(my_tok.0)?;
        if my_buf.len() < std::mem::size_of::<TOKEN_USER>() {
            return Err(bad("short process TokenUser"));
        }
        let my_tu = unsafe { &*(my_buf.as_ptr() as *const TOKEN_USER) };
        let my_sid = my_tu.User.Sid;
        let my_sid_str = sid_string(my_sid)?;

        if let Some(dir) = ep_path.parent()
            && !dir.as_os_str().is_empty()
        {
            verify_path_security(dir, true, my_sid, &my_sid_str)?;
        }
        verify_path_security(&ep_path, false, my_sid, &my_sid_str)?;

        let raw_ep = std::fs::read(&ep_path)?;
        let v: serde_json::Value =
            serde_json::from_slice(&raw_ep).map_err(|_| bad("malformed endpoint JSON"))?;
        let pipe_name = v
            .get("pipe")
            .and_then(|p| p.as_str())
            .ok_or_else(|| bad("missing pipe in endpoint"))?;
        if !pipe_name.starts_with(r"\\.\pipe\") || pipe_name.contains('\0') {
            return Err(bad("invalid pipe name in endpoint"));
        }
        let expected_pid = v
            .get("pid")
            .and_then(|p| p.as_u64())
            .and_then(|p| u32::try_from(p).ok())
            .filter(|&p| p != 0)
            .ok_or_else(|| bad("missing pid in endpoint"))?;
        let expected_create_time = v
            .get("createTime")
            .and_then(|t| t.as_u64())
            .filter(|&t| t != 0)
            .ok_or_else(|| bad("missing createTime in endpoint"))?;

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
            .map_err(|_| ClientError::Io(io::Error::last_os_error()))?
        };
        let pipe_handle = OwnedHandle(h);

        let mut server_pid = 0u32;
        unsafe {
            GetNamedPipeServerProcessId(pipe_handle.0, &mut server_pid)
                .map_err(|_| bad("GetNamedPipeServerProcessId failed"))?;
        }
        if server_pid != expected_pid {
            return Err(bad("server pid mismatch"));
        }

        let proc_h = unsafe {
            OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, server_pid)
                .map_err(|_| bad("cannot open server process"))?
        };
        let proc_owned = OwnedHandle(proc_h);
        let mut create_ft = FILETIME::default();
        let mut exit_ft = FILETIME::default();
        let mut kernel_ft = FILETIME::default();
        let mut user_ft = FILETIME::default();
        unsafe {
            GetProcessTimes(
                proc_owned.0,
                &mut create_ft,
                &mut exit_ft,
                &mut kernel_ft,
                &mut user_ft,
            )
            .map_err(|_| bad("GetProcessTimes failed"))?;
        }
        let server_create_time =
            ((create_ft.dwHighDateTime as u64) << 32) | (create_ft.dwLowDateTime as u64);
        if server_create_time != expected_create_time {
            return Err(bad("server createTime mismatch"));
        }

        let my_facts =
            token_identity_facts(my_tok.0).map_err(|_| bad("cannot inspect own token"))?;

        let mut srv_tok_raw = HANDLE::default();
        unsafe {
            OpenProcessToken(proc_owned.0, TOKEN_QUERY, &mut srv_tok_raw)
                .map_err(|_| bad("cannot open server process token"))?;
        }
        let srv_tok = OwnedHandle(srv_tok_raw);
        let srv_facts =
            token_identity_facts(srv_tok.0).map_err(|_| bad("cannot inspect server token"))?;
        verify_server_identity(&my_facts, &srv_facts)?;

        Ok(Stream {
            handle: pipe_handle,
        })
    }
}

#[cfg(not(unix))]
#[cfg_attr(windows, allow(dead_code))]
mod stub_imp {
    use crate::ClientError;
    use std::path::Path;

    fn unsupported() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "client transport is not implemented on this platform",
        )
    }

    pub struct Stream;

    impl std::io::Read for Stream {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(unsupported())
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(unsupported())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(unsupported())
        }
    }

    pub fn connect(_sock: &Path) -> Result<Stream, ClientError> {
        Err(ClientError::Io(unsupported()))
    }
}

#[cfg(not(unix))]
mod imp {
    #[cfg(not(windows))]
    use super::stub_imp;
    #[cfg(windows)]
    use super::win_imp;
    use crate::ClientError;
    use std::path::Path;

    pub enum Stream {
        #[cfg(not(windows))]
        Stub(stub_imp::Stream),
        #[cfg(windows)]
        Win(win_imp::Stream),
    }

    impl std::io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self {
                #[cfg(not(windows))]
                Self::Stub(s) => s.read(buf),
                #[cfg(windows)]
                Self::Win(s) => s.read(buf),
            }
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match self {
                #[cfg(not(windows))]
                Self::Stub(s) => s.write(buf),
                #[cfg(windows)]
                Self::Win(s) => s.write(buf),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match self {
                #[cfg(not(windows))]
                Self::Stub(s) => s.flush(),
                #[cfg(windows)]
                Self::Win(s) => s.flush(),
            }
        }
    }

    pub fn connect(sock: &Path) -> Result<Stream, ClientError> {
        #[cfg(windows)]
        {
            win_imp::connect(sock).map(Stream::Win)
        }
        #[cfg(not(windows))]
        stub_imp::connect(sock).map(Stream::Stub)
    }
}

pub use imp::{Stream, connect};

#[cfg(all(test, not(unix)))]
mod tests {
    use super::stub_imp;
    use crate::{Client, ClientError, DataChannel};
    use std::io::{ErrorKind, Read, Write};
    use std::path::Path;

    #[test]
    fn windows_stub_client_and_data_channel_fail_closed_with_unsupported() {
        let err = stub_imp::connect(Path::new("unused.sock"))
            .err()
            .expect("stub connect must fail");
        assert!(
            matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::Unsupported),
            "unexpected error: {err:?}"
        );
        let mut s = stub_imp::Stream;
        assert_eq!(
            s.read(&mut [0u8; 4]).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(s.write(&[1u8]).unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(s.flush().unwrap_err().kind(), ErrorKind::Unsupported);

        #[cfg(not(windows))]
        {
            let err = Client::connect_with(Path::new("unused.sock"), &"t".repeat(32), "test", 0)
                .err()
                .expect("stub connect_with must fail");
            assert!(
                matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::Unsupported),
                "unexpected error: {err:?}"
            );

            let err = DataChannel::attach(Path::new("unused.sock"), "ticket", 1024)
                .err()
                .expect("stub DataChannel::attach must fail");
            assert!(
                matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::Unsupported),
                "unexpected error: {err:?}"
            );
        }
        let _ = (Client::connect_with, DataChannel::attach);
    }

    #[cfg(windows)]
    #[test]
    fn windows_client_c03_verifies_user_session_and_logon_sid() {
        use super::win_imp::{TokenIdentityFacts, token_identity_facts, verify_server_identity};
        use windows::Win32::Foundation::{CloseHandle, HANDLE};
        use windows::Win32::Security::TOKEN_QUERY;
        use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};

        let mut tok = HANDLE::default();
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok).unwrap();
        }
        let real = token_identity_facts(tok).unwrap();
        unsafe {
            let _ = CloseHandle(tok);
        }
        assert!(real.user_sid.starts_with("S-1-5-"));
        assert!(!real.logon_sids.is_empty());

        // Positive control: identical facts pass
        assert!(verify_server_identity(&real, &real).is_ok());

        // Negative control 1: different logon SID (same user, same session) -> refused
        let other_logon = TokenIdentityFacts {
            logon_sids: vec!["S-1-5-5-0-99999999".into()],
            ..real.clone()
        };
        let e1 = verify_server_identity(&real, &other_logon).unwrap_err();
        assert!(matches!(e1, ClientError::Protocol(ref m) if m.contains("logon SID")));

        // Negative control 2: different session ID -> refused
        let other_session = TokenIdentityFacts {
            session_id: real.session_id.wrapping_add(1),
            ..real.clone()
        };
        let e2 = verify_server_identity(&real, &other_session).unwrap_err();
        assert!(matches!(e2, ClientError::Protocol(ref m) if m.contains("session ID")));

        // Negative control 3: missing logon SID -> fail closed
        let empty_logon = TokenIdentityFacts {
            logon_sids: vec![],
            ..real.clone()
        };
        assert!(verify_server_identity(&real, &empty_logon).is_err());

        // Negative control 4: different user SID -> refused
        let other_user = TokenIdentityFacts {
            user_sid: "S-1-5-21-1-2-3-9999".into(),
            ..real.clone()
        };
        let e4 = verify_server_identity(&real, &other_user).unwrap_err();
        assert!(matches!(e4, ClientError::Protocol(ref m) if m.contains("user SID")));
    }

    #[cfg(windows)]
    mod c03_acceptance {
        #![allow(unsafe_op_in_unsafe_fn)]
        use super::super::win_imp::{
            BypassC03LogonCheckNcGuard, OwnedHandle, TokenIdentityFacts,
            create_non_inheritable_event, token_identity_facts, verify_server_identity, wide,
        };
        use crate::{Client, ClientError};
        use monio_native_core::protocol::{
            Hello, HelloResult, Limits, PROTOCOL_MAJOR, PROTOCOL_MINOR, proof, random_hex,
        };
        use serde_json::{Value, json};
        use std::io;
        use std::path::{Path, PathBuf};
        use std::pin::Pin;
        use std::sync::atomic::{AtomicU64, Ordering};
        use std::time::{Duration, Instant};
        use windows::Win32::Foundation::{
            BOOL, ERROR_ALREADY_EXISTS, ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA,
            ERROR_OPERATION_ABORTED, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED, FILETIME,
            GENERIC_READ, GENERIC_WRITE, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
            LocalFree, WAIT_OBJECT_0, WAIT_TIMEOUT,
        };
        use windows::Win32::Security::Authorization::{
            ConvertStringSecurityDescriptorToSecurityDescriptorW, GetNamedSecurityInfoW,
            SDDL_REVISION_1, SE_FILE_OBJECT, SetNamedSecurityInfoW,
        };
        use windows::Win32::Security::{
            ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, OWNER_SECURITY_INFORMATION,
            PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
            TOKEN_QUERY,
        };
        use windows::Win32::Storage::FileSystem::{
            CREATE_NEW, CreateDirectoryW, CreateFileW, FILE_ATTRIBUTE_DIRECTORY,
            FILE_ATTRIBUTE_NORMAL, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_FIRST_PIPE_INSTANCE,
            FILE_FLAG_OPEN_REPARSE_POINT, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
            FILE_SHARE_NONE, GetFileAttributesW, INVALID_FILE_ATTRIBUTES,
            MOVEFILE_REPLACE_EXISTING, MoveFileExW, PIPE_ACCESS_DUPLEX, ReadFile, WriteFile,
        };
        use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
        use windows::Win32::System::Pipes::{
            ConnectNamedPipe, CreateNamedPipeW, DisconnectNamedPipe, PIPE_READMODE_BYTE,
            PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
        };
        use windows::Win32::System::Threading::{
            GetCurrentProcess, GetCurrentProcessId, GetProcessTimes, OpenProcessToken,
            WaitForSingleObject,
        };
        use windows::core::PCWSTR;

        static C03_SEQ: AtomicU64 = AtomicU64::new(1);

        #[derive(Clone, Copy, Debug, PartialEq, Eq)]
        enum ServerStep {
            /// Expect the client to disconnect with 0 handshake bytes (C-03 or pre-handshake refusal).
            RefuseBeforeChallenge,
            /// Expect a full `host.challenge` + `host.hello` handshake and return valid `hostProof`.
            CompleteHandshake,
        }

        struct SdGuard(PSECURITY_DESCRIPTOR);
        impl Drop for SdGuard {
            fn drop(&mut self) {
                if !self.0.0.is_null() {
                    unsafe {
                        let _ = LocalFree(Some(HLOCAL(self.0.0)));
                    }
                }
            }
        }

        struct WorkCleanup {
            dir: PathBuf,
            remove_dir: bool,
        }
        impl Drop for WorkCleanup {
            fn drop(&mut self) {
                if self.remove_dir {
                    let _ = std::fs::remove_dir_all(&self.dir);
                } else {
                    for name in [
                        "host.endpoint",
                        "host.endpoint.tmp",
                        "host.token",
                        "host.token.tmp",
                    ] {
                        let _ = std::fs::remove_file(self.dir.join(name));
                    }
                }
            }
        }

        struct PendingPipe {
            handle: OwnedHandle,
            event: OwnedHandle,
            ov: Pin<Box<OVERLAPPED>>,
            already_connected: bool,
            completed: bool,
        }

        impl PendingPipe {
            fn create_and_listen(
                pipe_name: &str,
                first_instance: bool,
                max_instances: u32,
                sddl: &str,
            ) -> io::Result<Self> {
                let sd = parse_sddl(sddl)?;
                let sa = SECURITY_ATTRIBUTES {
                    nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                    lpSecurityDescriptor: sd.0.0,
                    bInheritHandle: false.into(),
                };
                let mut open_mode = FILE_FLAG_OVERLAPPED | PIPE_ACCESS_DUPLEX;
                if first_instance {
                    open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
                }
                let pipe_mode =
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS;
                let w_pipe = wide(pipe_name);
                let raw = unsafe {
                    CreateNamedPipeW(
                        PCWSTR(w_pipe.as_ptr()),
                        open_mode,
                        pipe_mode,
                        max_instances,
                        64 * 1024,
                        64 * 1024,
                        0,
                        Some(&sa),
                    )
                };
                if raw == INVALID_HANDLE_VALUE {
                    return Err(io::Error::last_os_error());
                }
                let handle = OwnedHandle(raw);
                let event = create_non_inheritable_event()?;
                let mut ov = Box::pin(OVERLAPPED {
                    hEvent: event.0,
                    ..Default::default()
                });
                let mut already_connected = false;
                let r = unsafe { ConnectNamedPipe(handle.0, Some(ov.as_mut().get_mut())) };
                if r.is_err() {
                    let err = unsafe { GetLastError() };
                    if err == ERROR_PIPE_CONNECTED {
                        already_connected = true;
                    } else if err != ERROR_IO_PENDING {
                        return Err(io::Error::from_raw_os_error(err.0 as i32));
                    }
                } else {
                    already_connected = true;
                }
                Ok(Self {
                    handle,
                    event,
                    ov,
                    already_connected,
                    completed: already_connected,
                })
            }

            fn wait_connected(&mut self, deadline: Instant) -> io::Result<()> {
                if self.already_connected {
                    self.completed = true;
                    return Ok(());
                }
                let ms = remaining_ms(deadline)?;
                let w = unsafe { WaitForSingleObject(self.event.0, ms) };
                if w != WAIT_OBJECT_0 {
                    unsafe {
                        let _ = CancelIoEx(self.handle.0, Some(self.ov.as_ref().get_ref()));
                        let mut tr = 0u32;
                        let _ = GetOverlappedResult(
                            self.handle.0,
                            self.ov.as_ref().get_ref(),
                            &mut tr,
                            true,
                        );
                    }
                    self.completed = true;
                    return Err(if w == WAIT_TIMEOUT {
                        io::Error::new(io::ErrorKind::TimedOut, "ConnectNamedPipe timed out")
                    } else {
                        io::Error::last_os_error()
                    });
                }
                let mut tr = 0u32;
                unsafe {
                    GetOverlappedResult(self.handle.0, self.ov.as_ref().get_ref(), &mut tr, true)
                        .map_err(|_| io::Error::last_os_error())?;
                }
                self.completed = true;
                Ok(())
            }
        }

        impl Drop for PendingPipe {
            fn drop(&mut self) {
                if !self.completed {
                    unsafe {
                        let _ = CancelIoEx(self.handle.0, Some(self.ov.as_ref().get_ref()));
                        let mut tr = 0u32;
                        let _ = GetOverlappedResult(
                            self.handle.0,
                            self.ov.as_ref().get_ref(),
                            &mut tr,
                            true,
                        );
                    }
                }
            }
        }

        fn parse_sddl(sddl: &str) -> io::Result<SdGuard> {
            let w = wide(sddl);
            let mut sd = PSECURITY_DESCRIPTOR::default();
            unsafe {
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    PCWSTR(w.as_ptr()),
                    SDDL_REVISION_1,
                    &mut sd,
                    None,
                )
                .map_err(|_| io::Error::last_os_error())?;
            }
            Ok(SdGuard(sd))
        }

        fn current_process_facts() -> io::Result<(TokenIdentityFacts, u32, u64)> {
            let mut raw = HANDLE::default();
            unsafe {
                OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw)
                    .map_err(|_| io::Error::last_os_error())?;
            }
            let tok = OwnedHandle(raw);
            let facts = token_identity_facts(tok.0)?;
            let pid = unsafe { GetCurrentProcessId() };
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
            let ct = ((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64);
            Ok((facts, pid, ct))
        }

        fn ensure_protected_user_dir(dir: &Path, user_sid: &str) -> io::Result<()> {
            let sddl = format!("O:{user_sid}D:P(A;OICI;FA;;;{user_sid})");
            let sd = parse_sddl(&sddl)?;
            let sa = SECURITY_ATTRIBUTES {
                nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
                lpSecurityDescriptor: sd.0.0,
                bInheritHandle: false.into(),
            };
            let w_dir = wide(&dir.to_string_lossy());
            if !dir.exists() {
                if let Some(parent) = dir.parent()
                    && !parent.as_os_str().is_empty()
                {
                    std::fs::create_dir_all(parent)?;
                }
                let res = unsafe { CreateDirectoryW(PCWSTR(w_dir.as_ptr()), Some(&sa)) };
                if let Err(e) = res
                    && unsafe { GetLastError() } != ERROR_ALREADY_EXISTS
                {
                    return Err(io::Error::from(e));
                }
            }
            let attrs = unsafe { GetFileAttributesW(PCWSTR(w_dir.as_ptr())) };
            if attrs == INVALID_FILE_ATTRIBUTES {
                return Err(io::Error::last_os_error());
            }
            if (attrs & FILE_ATTRIBUTE_REPARSE_POINT.0) != 0
                || (attrs & FILE_ATTRIBUTE_DIRECTORY.0) == 0
            {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "runtime dir must be a plain non-reparse directory",
                ));
            }
            unsafe {
                let mut powner = PSID::default();
                let mut psd = PSECURITY_DESCRIPTOR::default();
                let rc = GetNamedSecurityInfoW(
                    PCWSTR(w_dir.as_ptr()),
                    SE_FILE_OBJECT,
                    OWNER_SECURITY_INFORMATION,
                    Some(&mut powner),
                    None,
                    None,
                    None,
                    &mut psd,
                );
                let _g = SdGuard(psd);
                if rc.0 != 0 {
                    return Err(io::Error::from_raw_os_error(rc.0 as i32));
                }
                let owner = super::super::win_imp::sid_string(powner)?;
                if !owner.eq_ignore_ascii_case(user_sid) {
                    return Err(io::Error::new(
                        io::ErrorKind::PermissionDenied,
                        "runtime dir owned by another user",
                    ));
                }
                let mut present = BOOL(0);
                let mut pdacl: *mut ACL = std::ptr::null_mut();
                let mut defaulted = BOOL(0);
                GetSecurityDescriptorDacl(sd.0, &mut present, &mut pdacl, &mut defaulted)
                    .map_err(|_| io::Error::last_os_error())?;
                let set_rc = SetNamedSecurityInfoW(
                    PCWSTR(w_dir.as_ptr()),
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

        fn write_protected_user_file_atomic(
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
                        FILE_FLAGS_AND_ATTRIBUTES(
                            FILE_ATTRIBUTE_NORMAL.0 | FILE_FLAG_OPEN_REPARSE_POINT.0,
                        ),
                        None,
                    )
                    .map_err(|_| io::Error::last_os_error())?
                };
                let owned = OwnedHandle(h);
                let mut off = 0usize;
                while off < bytes.len() {
                    let mut written = 0u32;
                    unsafe {
                        WriteFile(owned.0, Some(&bytes[off..]), Some(&mut written), None)
                            .map_err(|_| io::Error::last_os_error())?;
                    }
                    if written == 0 {
                        return Err(io::Error::new(io::ErrorKind::WriteZero, "short write"));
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

        fn remaining_ms(deadline: Instant) -> io::Result<u32> {
            let rem = deadline
                .checked_duration_since(Instant::now())
                .ok_or_else(|| io::Error::new(io::ErrorKind::TimedOut, "C-03 deadline expired"))?;
            Ok(rem.as_millis().clamp(1, u32::MAX as u128) as u32)
        }

        fn is_pipe_eof(err: windows::Win32::Foundation::WIN32_ERROR) -> bool {
            err == ERROR_BROKEN_PIPE
                || err == ERROR_PIPE_NOT_CONNECTED
                || err == ERROR_NO_DATA
                || err == ERROR_OPERATION_ABORTED
        }

        fn read_exact_until(
            pipe: &OwnedHandle,
            buf: &mut [u8],
            deadline: Instant,
        ) -> io::Result<bool> {
            let mut off = 0usize;
            while off < buf.len() {
                let ev = create_non_inheritable_event()?;
                let mut ov = OVERLAPPED {
                    hEvent: ev.0,
                    ..Default::default()
                };
                let mut n = 0u32;
                let r =
                    unsafe { ReadFile(pipe.0, Some(&mut buf[off..]), Some(&mut n), Some(&mut ov)) };
                let got = match r {
                    Ok(()) => n as usize,
                    Err(_) => {
                        let err = unsafe { GetLastError() };
                        if err == ERROR_IO_PENDING {
                            let ms = remaining_ms(deadline)?;
                            let w = unsafe { WaitForSingleObject(ev.0, ms) };
                            if w != WAIT_OBJECT_0 {
                                unsafe {
                                    let _ = CancelIoEx(pipe.0, Some(&ov));
                                    let mut tr = 0u32;
                                    let _ = GetOverlappedResult(pipe.0, &ov, &mut tr, true);
                                }
                                return Err(if w == WAIT_TIMEOUT {
                                    io::Error::new(io::ErrorKind::TimedOut, "pipe read timed out")
                                } else {
                                    io::Error::last_os_error()
                                });
                            }
                            let mut tr = 0u32;
                            match unsafe { GetOverlappedResult(pipe.0, &ov, &mut tr, true) } {
                                Ok(()) => tr as usize,
                                Err(_) => {
                                    let e = unsafe { GetLastError() };
                                    if is_pipe_eof(e) {
                                        0
                                    } else {
                                        return Err(io::Error::from_raw_os_error(e.0 as i32));
                                    }
                                }
                            }
                        } else if is_pipe_eof(err) {
                            0
                        } else {
                            return Err(io::Error::from_raw_os_error(err.0 as i32));
                        }
                    }
                };
                if got == 0 {
                    if off == 0 {
                        return Ok(false);
                    }
                    return Err(io::Error::new(
                        io::ErrorKind::UnexpectedEof,
                        "truncated pipe frame",
                    ));
                }
                off += got;
            }
            Ok(true)
        }

        fn read_frame_until(pipe: &OwnedHandle, deadline: Instant) -> io::Result<Option<Vec<u8>>> {
            let mut hdr = [0u8; 4];
            if !read_exact_until(pipe, &mut hdr, deadline)? {
                return Ok(None);
            }
            let len = u32::from_be_bytes(hdr) as usize;
            if len == 0 || len > 64 * 1024 {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!("unexpected C-03 handshake frame len {len}"),
                ));
            }
            let mut body = vec![0u8; len];
            if !read_exact_until(pipe, &mut body, deadline)? {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "EOF inside C-03 handshake frame",
                ));
            }
            Ok(Some(body))
        }

        fn write_all_until(pipe: &OwnedHandle, bytes: &[u8], deadline: Instant) -> io::Result<()> {
            let mut off = 0usize;
            while off < bytes.len() {
                let ev = create_non_inheritable_event()?;
                let mut ov = OVERLAPPED {
                    hEvent: ev.0,
                    ..Default::default()
                };
                let mut n = 0u32;
                let r =
                    unsafe { WriteFile(pipe.0, Some(&bytes[off..]), Some(&mut n), Some(&mut ov)) };
                let wrote = match r {
                    Ok(()) => n as usize,
                    Err(_) => {
                        let err = unsafe { GetLastError() };
                        if err == ERROR_IO_PENDING {
                            let ms = remaining_ms(deadline)?;
                            let w = unsafe { WaitForSingleObject(ev.0, ms) };
                            if w != WAIT_OBJECT_0 {
                                unsafe {
                                    let _ = CancelIoEx(pipe.0, Some(&ov));
                                    let mut tr = 0u32;
                                    let _ = GetOverlappedResult(pipe.0, &ov, &mut tr, true);
                                }
                                return Err(if w == WAIT_TIMEOUT {
                                    io::Error::new(io::ErrorKind::TimedOut, "pipe write timed out")
                                } else {
                                    io::Error::last_os_error()
                                });
                            }
                            let mut tr = 0u32;
                            unsafe {
                                GetOverlappedResult(pipe.0, &ov, &mut tr, true)
                                    .map_err(|_| io::Error::last_os_error())?;
                            }
                            tr as usize
                        } else {
                            return Err(io::Error::from_raw_os_error(err.0 as i32));
                        }
                    }
                };
                if wrote == 0 {
                    return Err(io::Error::new(io::ErrorKind::WriteZero, "zero pipe write"));
                }
                off += wrote;
            }
            Ok(())
        }

        fn write_frame_until(pipe: &OwnedHandle, body: &[u8], deadline: Instant) -> io::Result<()> {
            let mut framed = Vec::with_capacity(4 + body.len());
            framed.extend_from_slice(&(body.len() as u32).to_be_bytes());
            framed.extend_from_slice(body);
            write_all_until(pipe, &framed, deadline)
        }

        fn serve_one_handshake(
            pipe: &OwnedHandle,
            token: &str,
            deadline: Instant,
        ) -> io::Result<()> {
            let req1_raw = read_frame_until(pipe, deadline)?
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no host.challenge"))?;
            let req1: Value = serde_json::from_slice(&req1_raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            assert_eq!(req1["method"], "host.challenge");
            let id1 = req1["id"].clone();
            let sn = random_hex(32);
            let resp1 = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id1,
                "result": {"serverNonce": sn}
            }))
            .unwrap();
            write_frame_until(pipe, &resp1, deadline)?;

            let req2_raw = read_frame_until(pipe, deadline)?
                .ok_or_else(|| io::Error::new(io::ErrorKind::UnexpectedEof, "no host.hello"))?;
            let req2: Value = serde_json::from_slice(&req2_raw)
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            assert_eq!(req2["method"], "host.hello");
            let id2 = req2["id"].clone();
            let hello: Hello = serde_json::from_value(req2["params"].clone())
                .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
            let cn = hello
                .client_nonce
                .as_deref()
                .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "missing clientNonce"))?;
            let want_client = proof(token, "client", &[&sn, cn, &hello.client_name]);
            if hello.proof.as_deref() != Some(want_client.as_str()) {
                return Err(io::Error::new(
                    io::ErrorKind::PermissionDenied,
                    "client proof mismatch",
                ));
            }
            let epoch = "c03-fake-epoch";
            let res = HelloResult {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR,
                host_epoch: epoch.into(),
                host_proof: Some(proof(token, "host", &[cn, &sn, epoch])),
                features: vec![],
                limits: Limits {
                    max_frame_bytes: 256 * 1024,
                    max_subscriptions_per_session: 4,
                    max_in_flight_reads: 4,
                },
                host_id: None,
                protocol_version: None,
                min_client_version: None,
            };
            let resp2 = serde_json::to_vec(&json!({
                "jsonrpc": "2.0",
                "id": id2,
                "result": res
            }))
            .unwrap();
            write_frame_until(pipe, &resp2, deadline)?;

            // Wait for the client to read `host.hello` and drop its pipe handle before calling
            // `DisconnectNamedPipe` (which discards unread pipe buffer data on Windows).
            let trailing = read_frame_until(pipe, deadline)?;
            if trailing.is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "unexpected trailing frame after host.hello",
                ));
            }
            Ok(())
        }

        fn run_fake_server(
            rt: &Path,
            pipe_name: &str,
            steps: &[ServerStep],
            timeout: Duration,
            remove_dir_on_drop: bool,
            ready_file: Option<&Path>,
            on_ready: Option<std::sync::mpsc::Sender<(TokenIdentityFacts, u32, u64)>>,
        ) {
            let _cleanup = WorkCleanup {
                dir: rt.to_path_buf(),
                remove_dir: remove_dir_on_drop,
            };
            let (facts, pid, create_time) = current_process_facts().unwrap();
            ensure_protected_user_dir(rt, &facts.user_sid).unwrap();
            for stale in [
                "host.endpoint",
                "host.endpoint.tmp",
                "host.token",
                "host.token.tmp",
            ] {
                let _ = std::fs::remove_file(rt.join(stale));
            }

            // Rogue-server pipe SDDL: grants access to `user_sid` (NOT `logon_sid`) so a same-user
            // client in another logon passes `CreateFileW` and must be stopped by C-03!
            let pipe_sddl = format!(
                "O:{}D:P(A;;0x0012019F;;;{})(A;;RC;;;OW)S:(ML;;NWNR;;;ME)",
                facts.user_sid, facts.user_sid
            );
            let max_inst = (steps.len() as u32).max(2);
            let mut instances = Vec::with_capacity(steps.len());
            for i in 0..steps.len() {
                instances.push(
                    PendingPipe::create_and_listen(pipe_name, i == 0, max_inst, &pipe_sddl)
                        .unwrap(),
                );
            }

            let token = random_hex(32);
            write_protected_user_file_atomic(
                &rt.join("host.token"),
                &rt.join("host.token.tmp"),
                token.as_bytes(),
                &facts.user_sid,
            )
            .unwrap();

            let ep = serde_json::to_vec(&json!({
                "pipe": pipe_name,
                "pid": pid,
                "createTime": create_time,
                "hostEpoch": "c03-fake-epoch"
            }))
            .unwrap();
            write_protected_user_file_atomic(
                &rt.join("host.endpoint"),
                &rt.join("host.endpoint.tmp"),
                &ep,
                &facts.user_sid,
            )
            .unwrap();

            if let Some(rf) = ready_file {
                write_protected_user_file_atomic(
                    rf,
                    &rf.with_extension("tmp"),
                    b"ready\n",
                    &facts.user_sid,
                )
                .unwrap();
            }
            if let Some(tx) = on_ready {
                let _ = tx.send((facts, pid, create_time));
            }

            let deadline = Instant::now() + timeout;
            for (idx, (mut inst, step)) in
                instances.into_iter().zip(steps.iter().copied()).enumerate()
            {
                inst.wait_connected(deadline)
                    .unwrap_or_else(|e| panic!("C-03 server step {idx} accept failed: {e}"));
                match step {
                    ServerStep::RefuseBeforeChallenge => {
                        let got = read_frame_until(&inst.handle, deadline)
                            .unwrap_or_else(|e| panic!("C-03 server step {idx} read failed: {e}"));
                        assert!(
                            got.is_none(),
                            "C-03 FAILURE: client sent handshake bytes to rogue server on step {idx}"
                        );
                    }
                    ServerStep::CompleteHandshake => {
                        serve_one_handshake(&inst.handle, &token, deadline).unwrap_or_else(|e| {
                            panic!("C-03 server step {idx} handshake failed: {e}")
                        });
                    }
                }
                unsafe {
                    let _ = DisconnectNamedPipe(inst.handle.0);
                }
            }
        }

        fn connect_with_deadline(
            rt: PathBuf,
            name: String,
            deadline: Instant,
        ) -> Result<Client, ClientError> {
            while !(rt.join("host.endpoint").is_file() && rt.join("host.token").is_file()) {
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for host.endpoint and host.token in {}",
                    rt.display()
                );
                std::thread::sleep(Duration::from_millis(20));
            }
            let (tx, rx) = std::sync::mpsc::channel();
            let bypass = BypassC03LogonCheckNcGuard::is_active();
            std::thread::spawn(move || {
                let _g = if bypass {
                    Some(BypassC03LogonCheckNcGuard::enter())
                } else {
                    None
                };
                let _ = tx.send(Client::connect(&rt, &name));
            });
            let rem = deadline
                .checked_duration_since(Instant::now())
                .expect("C-03 client deadline expired before connect");
            rx.recv_timeout(rem)
                .expect("Client::connect exceeded hard C-03 timeout")
        }

        fn unique_c03_pipe(tag: &str) -> String {
            let n = C03_SEQ.fetch_add(1, Ordering::Relaxed);
            format!(
                r"\\.\pipe\monio-c03-{tag}-{}-{n}-{}",
                std::process::id(),
                random_hex(8)
            )
        }

        #[test]
        fn windows_client_c03_fake_server_same_logon_and_session0_nc() {
            let base = std::env::temp_dir().join(format!(
                "monio-c03-unit-{}-{}",
                std::process::id(),
                random_hex(4)
            ));
            let _base_cleanup = WorkCleanup {
                dir: base.clone(),
                remove_dir: true,
            };

            // 1) Same-logon positive control against real fake server speaking host.challenge + host.hello.
            let rt_pos = base.join("pos");
            let pipe_pos = unique_c03_pipe("pos");
            let (tx, rx) = std::sync::mpsc::channel();
            let rt_srv = rt_pos.clone();
            let th_pos = std::thread::spawn(move || {
                run_fake_server(
                    &rt_srv,
                    &pipe_pos,
                    &[ServerStep::CompleteHandshake],
                    Duration::from_secs(15),
                    false,
                    None,
                    Some(tx),
                );
            });
            let (facts, _, _) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
            let dl = Instant::now() + Duration::from_secs(15);
            let client = connect_with_deadline(rt_pos, "c03-same-logon".into(), dl).unwrap();
            assert_eq!(client.hello.host_epoch, "c03-fake-epoch");
            assert!(client.hello.host_proof.is_some());
            drop(client);
            th_pos.join().unwrap();

            // 2) Pre-handshake forged-pid refusal against fake server (0 handshake bytes sent).
            let rt_pid = base.join("pid");
            let pipe_pid = unique_c03_pipe("pid");
            let (tx_pid, rx_pid) = std::sync::mpsc::channel();
            let rt_srv_pid = rt_pid.clone();
            let th_pid = std::thread::spawn(move || {
                run_fake_server(
                    &rt_srv_pid,
                    &pipe_pid,
                    &[ServerStep::RefuseBeforeChallenge],
                    Duration::from_secs(15),
                    false,
                    None,
                    Some(tx_pid),
                );
            });
            let (_, real_pid, _) = rx_pid.recv_timeout(Duration::from_secs(5)).unwrap();
            let ep_path = rt_pid.join("host.endpoint");
            let mut ep_json: Value =
                serde_json::from_slice(&std::fs::read(&ep_path).unwrap()).unwrap();
            ep_json["pid"] = json!(real_pid.wrapping_add(10_000).max(1));
            std::fs::write(&ep_path, serde_json::to_vec(&ep_json).unwrap()).unwrap();
            let err_pid = connect_with_deadline(
                rt_pid,
                "c03-bad-pid".into(),
                Instant::now() + Duration::from_secs(15),
            )
            .err()
            .expect("forged pid must fail");
            assert!(matches!(err_pid, ClientError::Protocol(ref m) if m.contains("pid mismatch")));
            th_pid.join().unwrap();

            // 3) Session 0 negative control: same user + session_id=0 + distinct logon SIDs.
            let cli_s0 = TokenIdentityFacts {
                user_sid: facts.user_sid.clone(),
                session_id: 0,
                logon_sids: vec!["S-1-5-5-0-11111111".into()],
            };
            let srv_s0 = TokenIdentityFacts {
                user_sid: facts.user_sid,
                session_id: 0,
                logon_sids: vec!["S-1-5-5-0-22222222".into()],
            };
            let err_s0 = verify_server_identity(&cli_s0, &srv_s0).unwrap_err();
            assert!(matches!(
                err_s0,
                ClientError::Protocol(ref m) if m.contains("logon SID mismatch")
            ));
            {
                let _nc = BypassC03LogonCheckNcGuard::enter();
                assert!(
                    verify_server_identity(&cli_s0, &srv_s0).is_ok(),
                    "C-03 negative control must detect removal of logon-SID check"
                );
            }
            // Guard drop restores C-03 enforcement immediately.
            assert!(verify_server_identity(&cli_s0, &srv_s0).is_err());

            // 4) Real Client::connect end-to-end with the NC bypass guard active in same logon.
            let rt_nc = base.join("nc-ok");
            let pipe_nc = unique_c03_pipe("nc-ok");
            let (tx_nc, rx_nc) = std::sync::mpsc::channel();
            let rt_srv_nc = rt_nc.clone();
            let th_nc = std::thread::spawn(move || {
                run_fake_server(
                    &rt_srv_nc,
                    &pipe_nc,
                    &[ServerStep::CompleteHandshake],
                    Duration::from_secs(15),
                    false,
                    None,
                    Some(tx_nc),
                );
            });
            rx_nc.recv_timeout(Duration::from_secs(5)).unwrap();
            let _nc = BypassC03LogonCheckNcGuard::enter();
            let c_nc = connect_with_deadline(
                rt_nc,
                "c03-nc-same-logon".into(),
                Instant::now() + Duration::from_secs(15),
            )
            .unwrap();
            drop(c_nc);
            th_nc.join().unwrap();
        }

        /// C-03 dual-logon SSH Session 0 rogue/fake server role (`#[ignore]` because plain
        /// `cargo test` has only one logon).
        ///
        /// Runbook (requires TWO independent, non-reused SSH Session 0 connections to `rog16-win`
        /// as the same user, e.g. from Mac mini with `-o ControlMaster=no -o ControlPath=none -o BatchMode=yes`):
        ///
        /// 1. Same-logon positive control (inside ONE SSH Session 0 connection — spawns two separate
        ///    child processes sharing that Session 0 logon SID):
        ///    ```powershell
        ///    $env:CARGO_TARGET_DIR = "$env:TEMP\monio-c03-target"
        ///    cargo test --manifest-path native/Cargo.toml -p monio-native-client --locked `
        ///      --features win-test-transport --lib `
        ///      transport::tests::c03_acceptance::c03_same_ssh_session0_positive `
        ///      -- --ignored --exact --nocapture
        ///    ```
        ///
        /// 2. Cross-logon C-03 refusal + C-03 removal negative control (across TWO separate non-reused
        ///    SSH Session 0 connections; replace `<RUN_DIR>` with a task-specific temp dir and
        ///    `<PIPE>` with a unique `\\.\pipe\monio-c03-...` name):
        ///    - SSH Connection B (rogue fake server):
        ///      ```powershell
        ///      $env:CARGO_TARGET_DIR = "$env:TEMP\monio-c03-target"
        ///      $env:MONIO_C03_RUNTIME_DIR = "<RUN_DIR>"
        ///      $env:MONIO_C03_PIPE = "<PIPE>"
        ///      $env:MONIO_C03_STEPS = "refuse,accept"
        ///      $env:MONIO_C03_TIMEOUT_MS = "30000"
        ///      cargo test --manifest-path native/Cargo.toml -p monio-native-client --locked `
        ///        --features win-test-transport --lib `
        ///        transport::tests::c03_acceptance::c03_two_logon_fake_server `
        ///        -- --ignored --exact --nocapture
        ///      ```
        ///    - SSH Connection A (real `Client::connect` + NC bypass check, after B prints its logon SID):
        ///      ```powershell
        ///      $env:CARGO_TARGET_DIR = "$env:TEMP\monio-c03-target"
        ///      $env:MONIO_C03_RUNTIME_DIR = "<RUN_DIR>"
        ///      $env:MONIO_C03_EXPECT = "refuse_and_nc"
        ///      $env:MONIO_C03_SERVER_LOGON_SID = "<LOGON_SID_FROM_B>"
        ///      $env:MONIO_C03_TIMEOUT_MS = "30000"
        ///      cargo test --manifest-path native/Cargo.toml -p monio-native-client --locked `
        ///        --features win-test-transport --lib `
        ///        transport::tests::c03_acceptance::c03_two_logon_client `
        ///        -- --ignored --exact --nocapture
        ///      ```
        ///    Expected: step 1 (`Client::connect`) is refused with `server logon SID mismatch` before
        ///    sending any handshake bytes; step 2 (NC with C-03 logon check bypassed) completes the
        ///    full `host.challenge` + `host.hello` handshake against Logon B's rogue server.
        #[ignore = "needs two SSH Session 0 logons"]
        #[test]
        fn c03_two_logon_fake_server() {
            let rt = PathBuf::from(
                std::env::var("MONIO_C03_RUNTIME_DIR").expect("MONIO_C03_RUNTIME_DIR"),
            );
            let pipe_name = std::env::var("MONIO_C03_PIPE").expect("MONIO_C03_PIPE");
            let steps_raw = std::env::var("MONIO_C03_STEPS").unwrap_or_else(|_| "refuse".into());
            let steps: Vec<ServerStep> = steps_raw
                .split(',')
                .filter(|s| !s.is_empty())
                .map(|s| match s.trim() {
                    "refuse" => ServerStep::RefuseBeforeChallenge,
                    "accept" => ServerStep::CompleteHandshake,
                    other => panic!("unknown MONIO_C03_STEPS entry: {other}"),
                })
                .collect();
            assert!(!steps.is_empty(), "MONIO_C03_STEPS must not be empty");
            let timeout_ms: u64 = std::env::var("MONIO_C03_TIMEOUT_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(30_000);
            let require_s0 =
                std::env::var("MONIO_C03_REQUIRE_SESSION_0").unwrap_or_else(|_| "1".into()) == "1";
            let ready_file = std::env::var("MONIO_C03_READY_FILE")
                .ok()
                .map(PathBuf::from);

            let (facts, pid, _) = current_process_facts().unwrap();
            if require_s0 {
                assert_eq!(
                    facts.session_id, 0,
                    "C-03 SSH Session 0 test requires session_id == 0 (got {})",
                    facts.session_id
                );
            }
            println!(
                "c03_two_logon_fake_server pid={} user={} session={} logon={:?} pipe={} steps={}",
                pid, facts.user_sid, facts.session_id, facts.logon_sids, pipe_name, steps_raw
            );

            run_fake_server(
                &rt,
                &pipe_name,
                &steps,
                Duration::from_millis(timeout_ms),
                false,
                ready_file.as_deref(),
                None,
            );
            println!("c03_two_logon_fake_server DONE");
        }

        /// C-03 dual-logon SSH Session 0 real `Client::connect` role (`#[ignore]` because plain
        /// `cargo test` has only one logon). See `c03_two_logon_fake_server` docs for runbook.
        #[ignore = "needs two SSH Session 0 logons"]
        #[test]
        fn c03_two_logon_client() {
            let rt = PathBuf::from(
                std::env::var("MONIO_C03_RUNTIME_DIR").expect("MONIO_C03_RUNTIME_DIR"),
            );
            let expect = std::env::var("MONIO_C03_EXPECT").expect(
                "MONIO_C03_EXPECT must be ok|refuse_logon_mismatch|nc_bypass|refuse_and_nc",
            );
            let timeout_ms: u64 = std::env::var("MONIO_C03_TIMEOUT_MS")
                .ok()
                .and_then(|v| v.parse().ok())
                .unwrap_or(30_000);
            let require_s0 =
                std::env::var("MONIO_C03_REQUIRE_SESSION_0").unwrap_or_else(|_| "1".into()) == "1";
            let srv_logon = std::env::var("MONIO_C03_SERVER_LOGON_SID").ok();

            let (facts, pid, _) = current_process_facts().unwrap();
            if require_s0 {
                assert_eq!(
                    facts.session_id, 0,
                    "C-03 SSH Session 0 test requires session_id == 0 (got {})",
                    facts.session_id
                );
            }
            if let Some(ref s) = srv_logon {
                let same = facts.logon_sids.iter().any(|c| c.eq_ignore_ascii_case(s));
                if expect == "ok" {
                    assert!(same, "same-logon test requires matching logon SID ({s})");
                } else {
                    assert!(
                        !same,
                        "cross-logon test requires distinct logon SIDs (both {s}); check SSH ControlMaster=no"
                    );
                }
            }
            println!(
                "c03_two_logon_client pid={} user={} session={} logon={:?} expect={}",
                pid, facts.user_sid, facts.session_id, facts.logon_sids, expect
            );

            let deadline = Instant::now() + Duration::from_millis(timeout_ms);
            match expect.as_str() {
                "ok" => {
                    let c = connect_with_deadline(rt, "c03-same-logon".into(), deadline)
                        .expect("same-logon Client::connect must succeed");
                    assert!(c.hello.host_proof.is_some());
                    println!("c03_two_logon_client ok=PASS");
                }
                "refuse_logon_mismatch" => {
                    let err = connect_with_deadline(rt, "c03-cross-logon".into(), deadline)
                        .err()
                        .expect("cross-logon Client::connect must fail");
                    assert!(
                        matches!(err, ClientError::Protocol(ref m) if m.contains("server logon SID mismatch")),
                        "expected server logon SID mismatch, got {err:?}"
                    );
                    println!("c03_two_logon_client refuse_logon_mismatch=PASS");
                }
                "nc_bypass" => {
                    let _nc = BypassC03LogonCheckNcGuard::enter();
                    let c = connect_with_deadline(rt, "c03-nc-bypass".into(), deadline)
                        .expect("C-03 bypass NC must accept cross-logon rogue server");
                    assert!(c.hello.host_proof.is_some());
                    println!("c03_two_logon_client nc_bypass=PASS");
                }
                "refuse_and_nc" => {
                    let err = connect_with_deadline(rt.clone(), "c03-cross-logon".into(), deadline)
                        .err()
                        .expect("cross-logon Client::connect must fail");
                    assert!(
                        matches!(err, ClientError::Protocol(ref m) if m.contains("server logon SID mismatch")),
                        "expected server logon SID mismatch, got {err:?}"
                    );
                    let _nc = BypassC03LogonCheckNcGuard::enter();
                    let c = connect_with_deadline(rt, "c03-nc-bypass".into(), deadline)
                        .expect("C-03 bypass NC must accept cross-logon rogue server");
                    assert!(c.hello.host_proof.is_some());
                    println!("c03_two_logon_client refuse_and_nc=PASS");
                }
                other => panic!("unknown MONIO_C03_EXPECT: {other}"),
            }
        }

        /// Same-logon two-process positive control inside a single SSH Session 0 logon (`#[ignore]`
        /// because plain `cargo test` may run in interactive Session 1).
        /// Set `MONIO_C03_REQUIRE_SESSION_0=0` only when exercising the helper locally from Session 1.
        #[ignore = "needs SSH Session 0 logon"]
        #[test]
        fn c03_same_ssh_session0_positive() {
            struct ChildGuard(Option<std::process::Child>);
            impl Drop for ChildGuard {
                fn drop(&mut self) {
                    if let Some(mut c) = self.0.take() {
                        let _ = c.kill();
                        let _ = c.wait();
                    }
                }
            }

            let require_s0 =
                std::env::var("MONIO_C03_REQUIRE_SESSION_0").unwrap_or_else(|_| "1".into()) == "1";
            let (facts, _, _) = current_process_facts().unwrap();
            if require_s0 {
                assert_eq!(
                    facts.session_id, 0,
                    "C-03 SSH Session 0 test requires session_id == 0 (got {})",
                    facts.session_id
                );
            }
            let logon_sid = facts
                .logon_sids
                .first()
                .expect("process must have an enabled logon SID")
                .clone();

            let base = std::env::temp_dir().join(format!(
                "monio-c03-s0pos-{}-{}",
                std::process::id(),
                random_hex(4)
            ));
            let _cleanup = WorkCleanup {
                dir: base.clone(),
                remove_dir: true,
            };
            let rt = base.join("rt");
            let ready = base.join("server.ready");
            let pipe = unique_c03_pipe("s0pos");
            let exe = std::env::current_exe().unwrap();
            let timeout_ms = 20_000u64;
            let deadline = Instant::now() + Duration::from_millis(timeout_ms);

            let mut srv_guard = ChildGuard(Some(
                std::process::Command::new(&exe)
                    .args([
                        "--ignored",
                        "--exact",
                        "transport::tests::c03_acceptance::c03_two_logon_fake_server",
                        "--nocapture",
                    ])
                    .env("MONIO_C03_RUNTIME_DIR", &rt)
                    .env("MONIO_C03_PIPE", &pipe)
                    .env("MONIO_C03_STEPS", "accept")
                    .env("MONIO_C03_TIMEOUT_MS", timeout_ms.to_string())
                    .env(
                        "MONIO_C03_REQUIRE_SESSION_0",
                        if require_s0 { "1" } else { "0" },
                    )
                    .env("MONIO_C03_READY_FILE", &ready)
                    .spawn()
                    .unwrap(),
            ));

            while !ready.is_file() {
                if let Some(st) = srv_guard.0.as_mut().unwrap().try_wait().unwrap() {
                    panic!("c03_two_logon_fake_server exited early: {st}");
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for c03_two_logon_fake_server ready"
                );
                std::thread::sleep(Duration::from_millis(20));
            }

            let mut cli_guard = ChildGuard(Some(
                std::process::Command::new(&exe)
                    .args([
                        "--ignored",
                        "--exact",
                        "transport::tests::c03_acceptance::c03_two_logon_client",
                        "--nocapture",
                    ])
                    .env("MONIO_C03_RUNTIME_DIR", &rt)
                    .env("MONIO_C03_EXPECT", "ok")
                    .env("MONIO_C03_SERVER_LOGON_SID", &logon_sid)
                    .env("MONIO_C03_TIMEOUT_MS", timeout_ms.to_string())
                    .env(
                        "MONIO_C03_REQUIRE_SESSION_0",
                        if require_s0 { "1" } else { "0" },
                    )
                    .spawn()
                    .unwrap(),
            ));

            let cli_status = loop {
                if let Some(st) = cli_guard.0.as_mut().unwrap().try_wait().unwrap() {
                    cli_guard.0 = None;
                    break st;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for c03_two_logon_client"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            let srv_status = loop {
                if let Some(st) = srv_guard.0.as_mut().unwrap().try_wait().unwrap() {
                    srv_guard.0 = None;
                    break st;
                }
                assert!(
                    Instant::now() < deadline,
                    "timed out waiting for c03_two_logon_fake_server"
                );
                std::thread::sleep(Duration::from_millis(20));
            };
            assert!(
                cli_status.success(),
                "c03_two_logon_client failed: {cli_status}"
            );
            assert!(
                srv_status.success(),
                "c03_two_logon_fake_server failed: {srv_status}"
            );
        }
    }
}
