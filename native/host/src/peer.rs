//! Peer code-signing identity (DEF-auth-1b, macOS only): the connecting process is identified by its
//! audit token (`LOCAL_PEERTOKEN`, immune to pid reuse) and must satisfy a code-signing requirement
//! such as `identifier "one.monio.m02probe"` or `anchor apple generic and certificate leaf[subject.OU] = "TEAMID"`.
//! This is an additional gate on top of the same-uid check and the token handshake; it never grants anything alone.
use crate::transport::Stream;

#[cfg(target_os = "macos")]
mod mac {
    use std::ffi::{CString, c_void};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    type CFTypeRef = *const c_void;
    type OSStatus = i32;
    const LOCAL_PEERTOKEN: libc::c_int = 0x006;
    const SOL_LOCAL: libc::c_int = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;

    #[link(name = "CoreFoundation", kind = "framework")]
    unsafe extern "C" {
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFRelease(cf: CFTypeRef);
        fn CFURLGetFileSystemRepresentation(
            url: CFTypeRef,
            resolve: u8,
            buf: *mut u8,
            max: isize,
        ) -> u8;
        fn CFDataCreate(alloc: CFTypeRef, bytes: *const u8, len: isize) -> CFTypeRef;
        fn CFStringCreateWithCString(
            alloc: CFTypeRef,
            s: *const libc::c_char,
            enc: u32,
        ) -> CFTypeRef;
        fn CFDictionaryCreate(
            alloc: CFTypeRef,
            keys: *const CFTypeRef,
            values: *const CFTypeRef,
            n: isize,
            kcb: *const c_void,
            vcb: *const c_void,
        ) -> CFTypeRef;
    }
    #[link(name = "Security", kind = "framework")]
    unsafe extern "C" {
        static kSecGuestAttributeAudit: CFTypeRef;
        fn SecCodeCopyGuestWithAttributes(
            host: CFTypeRef,
            attrs: CFTypeRef,
            flags: u32,
            guest: *mut CFTypeRef,
        ) -> OSStatus;
        fn SecRequirementCreateWithString(
            text: CFTypeRef,
            flags: u32,
            req: *mut CFTypeRef,
        ) -> OSStatus;
        fn SecCodeCheckValidity(code: CFTypeRef, flags: u32, req: CFTypeRef) -> OSStatus;
        fn SecCodeCopyPath(code: CFTypeRef, flags: u32, path: *mut CFTypeRef) -> OSStatus;
    }

    /// Releases a CF object on drop.
    struct Cf(CFTypeRef);
    impl Drop for Cf {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe { CFRelease(self.0) };
            }
        }
    }

    /// The peer's code object from its audit token (bound to pid AND pid version, so it fails after an exec).
    unsafe fn guest_of(s: &UnixStream) -> Option<(Cf, [u32; 8])> {
        let mut tok = [0u8; 32]; // audit_token_t: 8 x u32
        let mut len = tok.len() as libc::socklen_t;
        if unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                SOL_LOCAL,
                LOCAL_PEERTOKEN,
                tok.as_mut_ptr().cast(),
                &mut len,
            )
        } != 0
            || len as usize != tok.len()
        {
            return None;
        }
        let data = Cf(unsafe { CFDataCreate(std::ptr::null(), tok.as_ptr(), tok.len() as isize) });
        if data.0.is_null() {
            return None;
        }
        let (keys, vals) = ([unsafe { kSecGuestAttributeAudit }], [data.0]);
        let attrs = Cf(unsafe {
            CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            )
        });
        if attrs.0.is_null() {
            return None;
        }
        let mut guest: CFTypeRef = std::ptr::null();
        if unsafe { SecCodeCopyGuestWithAttributes(std::ptr::null(), attrs.0, 0, &mut guest) } != 0
            || guest.is_null()
        {
            return None;
        }
        let mut words = [0u32; 8];
        for (i, w) in words.iter_mut().enumerate() {
            *w = u32::from_ne_bytes(tok[i * 4..i * 4 + 4].try_into().unwrap());
        }
        Some((Cf(guest), words))
    }

    /// Is `requirement` valid requirement-language text? (Syntax only; says nothing about who can satisfy it.)
    pub fn requirement_parses(requirement: &str) -> bool {
        let Ok(text) = CString::new(requirement) else {
            return false;
        };
        unsafe {
            let req_str = Cf(CFStringCreateWithCString(
                std::ptr::null(),
                text.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ));
            if req_str.0.is_null() {
                return false;
            }
            let mut req: CFTypeRef = std::ptr::null();
            let ok = SecRequirementCreateWithString(req_str.0, 0, &mut req) == 0 && !req.is_null();
            drop(Cf(req));
            ok
        }
    }

    /// (pid, executable path) of the peer, resolved from its audit token. After an `exec` the token no
    /// longer matches a live code object, so this returns None rather than the new program's path.
    pub fn peer_identity(s: &UnixStream) -> Option<(i32, String)> {
        unsafe {
            let (guest, words) = guest_of(s)?;
            let mut url: CFTypeRef = std::ptr::null();
            if SecCodeCopyPath(guest.0, 0, &mut url) != 0 || url.is_null() {
                return None;
            }
            let url = Cf(url);
            let mut buf = vec![0u8; 4096];
            if CFURLGetFileSystemRepresentation(url.0, 1, buf.as_mut_ptr(), buf.len() as isize) == 0
            {
                return None;
            }
            let n = buf.iter().position(|b| *b == 0)?;
            Some((
                words[5] as i32,
                String::from_utf8_lossy(&buf[..n]).into_owned(),
            ))
        }
    }

    /// True only if the peer's code satisfies `requirement`. Any failure (no token, bad requirement
    /// text, unsigned peer, invalid signature) is a denial.
    pub fn peer_satisfies(s: &UnixStream, requirement: &str) -> bool {
        unsafe {
            let Ok(text) = CString::new(requirement) else {
                return false;
            };
            let req_str = Cf(CFStringCreateWithCString(
                std::ptr::null(),
                text.as_ptr(),
                K_CF_STRING_ENCODING_UTF8,
            ));
            if req_str.0.is_null() {
                return false;
            }
            let mut req: CFTypeRef = std::ptr::null();
            if SecRequirementCreateWithString(req_str.0, 0, &mut req) != 0 || req.is_null() {
                return false;
            }
            let req = Cf(req);
            let Some((guest, _)) = guest_of(s) else {
                return false;
            };
            SecCodeCheckValidity(guest.0, 0, req.0) == 0
        }
    }
}

/// Is a peer-identity requirement supported on this platform?
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// Startup check for a `--peer-requirement`: it must parse, and (unless `allow_weak`) it must be anchored.
/// An unanchored requirement such as `identifier "x"` is satisfied by any same-user process that ad-hoc signs
/// itself with that identifier, so it protects nothing; `allow_weak` exists for development and tests only.
pub fn validate_requirement(requirement: &str, allow_weak: bool) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !mac::requirement_parses(requirement) {
            return Err("the requirement does not parse".into());
        }
        if !allow_weak && !requirement.contains("anchor") {
            return Err(
                "the requirement has no `anchor` clause, so any process can sign itself to satisfy it; \
                 use e.g. `anchor apple generic and identifier \"...\" and certificate leaf[subject.OU] = \"TEAMID\"` \
                 or pass --allow-weak-peer-requirement for development"
                    .into(),
            );
        }
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (requirement, allow_weak);
        Err("peer requirements are macOS only".into())
    }
}

/// `None` requirement: no extra gate. Some(r): the peer must satisfy `r`; unsupported platforms deny.
pub fn peer_allowed(s: &Stream, requirement: Option<&str>) -> bool {
    match requirement {
        None => true,
        #[cfg(target_os = "macos")]
        Some(r) => mac::peer_satisfies(s, r),
        #[cfg(not(target_os = "macos"))]
        Some(_) => {
            let _ = s;
            false
        }
    }
}

#[cfg(windows)]
mod win {
    #![allow(unsafe_op_in_unsafe_fn)]
    use crate::transport::Stream;
    use windows::Win32::Foundation::{CloseHandle, ERROR_INSUFFICIENT_BUFFER, GetLastError};
    use windows::Win32::System::Pipes::GetNamedPipeClientProcessId;
    use windows::Win32::System::Threading::{
        OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
        QueryFullProcessImageNameW,
    };
    use windows::core::PWSTR;

    /// Kernel-observed client PID from `GetNamedPipeClientProcessId` and full Win32 executable
    /// path from `QueryFullProcessImageNameW`. Never trusts any self-declared peer PID.
    pub fn peer_identity(s: &Stream) -> Option<(i32, Option<String>)> {
        let mut pid = 0u32;
        unsafe {
            GetNamedPipeClientProcessId(s.raw_handle(), &mut pid).ok()?;
        }
        if pid == 0 {
            return None;
        }
        let pid_i32 = i32::try_from(pid).ok()?;
        let path = unsafe { query_process_image_path(pid) };
        Some((pid_i32, path))
    }

    unsafe fn query_process_image_path(pid: u32) -> Option<String> {
        let proc_h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid).ok()?;
        let mut cap = 1024usize;
        let out = loop {
            let mut buf = vec![0u16; cap];
            let mut len = buf.len() as u32;
            match QueryFullProcessImageNameW(
                proc_h,
                PROCESS_NAME_WIN32,
                PWSTR(buf.as_mut_ptr()),
                &mut len,
            ) {
                Ok(()) if len > 0 => {
                    break Some(String::from_utf16_lossy(&buf[..len as usize]));
                }
                Ok(()) => break None,
                Err(_) if GetLastError() == ERROR_INSUFFICIENT_BUFFER && cap < 32_768 => {
                    cap *= 2;
                }
                Err(_) => break None,
            }
        };
        let _ = CloseHandle(proc_h);
        out
    }
}

/// Who is on the other end of a connection, as seen by the kernel (not self-declared).
/// `pid` comes from `LOCAL_PEERTOKEN` (macOS) or `GetNamedPipeClientProcessId` (Windows) and `path`
/// from `SecCodeCopyPath` / `QueryFullProcessImageNameW`, read when the connection was accepted.
/// Informational (shown to the user, used to key rate limits and bind data-channel tickets); the
/// signing-identity gate is `peer_allowed`.
#[derive(Clone, Debug, Default)]
pub struct PeerInfo {
    pub pid: Option<i32>,
    pub path: Option<String>,
}

pub fn peer_info(s: &Stream) -> PeerInfo {
    #[cfg(target_os = "macos")]
    {
        // Resolved from the audit token, not from a pid looked up later: an exec after connect yields None.
        match mac::peer_identity(s) {
            Some((pid, path)) => PeerInfo {
                pid: Some(pid),
                path: Some(path),
            },
            None => PeerInfo::default(),
        }
    }
    #[cfg(target_os = "linux")]
    {
        linux::peer_identity(s)
            .map(|(pid, path)| PeerInfo {
                pid: Some(pid),
                path: Some(path),
            })
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        match win::peer_identity(s) {
            Some((pid, path)) => PeerInfo {
                pid: Some(pid),
                path,
            },
            None => PeerInfo::default(),
        }
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "linux"), not(windows)))]
    {
        let _ = s;
        PeerInfo::default()
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    /// Kernel-observed peer: pid from `SO_PEERCRED` (fixed when the peer connected), executable from
    /// `/proc/<pid>/exe`. If the pid does not resolve (exited, or an exec race that makes `exe` unreadable)
    /// the answer is `None` and the policy falls back to the self-declared label. Informational only: the
    /// same-uid check and token handshake remain the gates (a pid can be reused after the peer exits).
    pub fn peer_identity(s: &UnixStream) -> Option<(i32, String)> {
        let mut c: libc::ucred = unsafe { std::mem::zeroed() };
        let mut l = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        let ok = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut c as *mut _ as *mut _,
                &mut l,
            )
        } == 0;
        if !ok || c.pid <= 0 {
            return None;
        }
        let exe = std::fs::read_link(format!("/proc/{}/exe", c.pid)).ok()?;
        Some((c.pid, exe.to_string_lossy().into_owned()))
    }
}
