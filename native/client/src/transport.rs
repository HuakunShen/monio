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

#[cfg(all(windows, feature = "win-test-transport"))]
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

    struct OwnedHandle(HANDLE);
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

    fn wide(s: &str) -> Vec<u16> {
        OsStr::new(s).encode_wide().chain(Some(0)).collect()
    }

    fn create_non_inheritable_event() -> io::Result<OwnedHandle> {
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

    fn sid_string(psid: PSID) -> io::Result<String> {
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
        if client.logon_sids.is_empty()
            || server.logon_sids.is_empty()
            || !server
                .logon_sids
                .iter()
                .any(|s| client.logon_sids.iter().any(|c| c.eq_ignore_ascii_case(s)))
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
    use super::stub_imp;
    #[cfg(all(windows, feature = "win-test-transport"))]
    use super::win_imp;
    use crate::ClientError;
    use std::path::Path;

    pub enum Stream {
        Stub(stub_imp::Stream),
        #[cfg(all(windows, feature = "win-test-transport"))]
        Win(win_imp::Stream),
    }

    impl std::io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match self {
                Self::Stub(s) => s.read(buf),
                #[cfg(all(windows, feature = "win-test-transport"))]
                Self::Win(s) => s.read(buf),
            }
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match self {
                Self::Stub(s) => s.write(buf),
                #[cfg(all(windows, feature = "win-test-transport"))]
                Self::Win(s) => s.write(buf),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match self {
                Self::Stub(s) => s.flush(),
                #[cfg(all(windows, feature = "win-test-transport"))]
                Self::Win(s) => s.flush(),
            }
        }
    }

    pub fn connect(sock: &Path) -> Result<Stream, ClientError> {
        #[cfg(all(windows, feature = "win-test-transport"))]
        {
            return win_imp::connect(sock).map(Stream::Win);
        }
        #[allow(unreachable_code)]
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

        if !cfg!(feature = "win-test-transport") {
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
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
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
}
