//! Peer code-signing identity (DEF-auth-1b, macOS only): the connecting process is identified by its
//! audit token (`LOCAL_PEERTOKEN`, immune to pid reuse) and must satisfy a code-signing requirement
//! such as `identifier "one.monio.m02probe"` or `anchor apple generic and certificate leaf[subject.OU] = "TEAMID"`.
//! This is an additional gate on top of the same-uid check and the token handshake; it never grants anything alone.
use std::os::unix::net::UnixStream;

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

    /// True only if the peer's code satisfies `requirement`. Any failure (no token, bad requirement
    /// text, unsigned peer, invalid signature) is a denial.
    pub fn peer_satisfies(s: &UnixStream, requirement: &str) -> bool {
        unsafe {
            let mut tok = [0u8; 32]; // audit_token_t: 8 x u32
            let mut len = tok.len() as libc::socklen_t;
            if libc::getsockopt(
                s.as_raw_fd(),
                SOL_LOCAL,
                LOCAL_PEERTOKEN,
                tok.as_mut_ptr().cast(),
                &mut len,
            ) != 0
                || len as usize != tok.len()
            {
                return false;
            }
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
            let data = Cf(CFDataCreate(
                std::ptr::null(),
                tok.as_ptr(),
                tok.len() as isize,
            ));
            if data.0.is_null() {
                return false;
            }
            let (keys, vals) = ([kSecGuestAttributeAudit], [data.0]);
            let attrs = Cf(CFDictionaryCreate(
                std::ptr::null(),
                keys.as_ptr(),
                vals.as_ptr(),
                1,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks),
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks),
            ));
            if attrs.0.is_null() {
                return false;
            }
            let mut guest: CFTypeRef = std::ptr::null();
            if SecCodeCopyGuestWithAttributes(std::ptr::null(), attrs.0, 0, &mut guest) != 0
                || guest.is_null()
            {
                return false;
            }
            let guest = Cf(guest);
            SecCodeCheckValidity(guest.0, 0, req.0) == 0
        }
    }
}

/// Is a peer-identity requirement supported on this platform?
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// `None` requirement: no extra gate. Some(r): the peer must satisfy `r`; unsupported platforms deny.
pub fn peer_allowed(s: &UnixStream, requirement: Option<&str>) -> bool {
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

/// Who is on the other end of a connection, as seen by the kernel (not self-declared).
/// `pid` comes from `LOCAL_PEERPID` and `path` from `proc_pidpath`, both read when the connection was accepted.
/// Informational (shown to the user, used to key rate limits); the signing-identity gate is `peer_allowed`.
#[derive(Clone, Debug, Default)]
pub struct PeerInfo {
    pub pid: Option<i32>,
    pub path: Option<String>,
}

pub fn peer_info(s: &UnixStream) -> PeerInfo {
    #[cfg(target_os = "macos")]
    {
        use std::os::fd::AsRawFd;
        const LOCAL_PEERPID: libc::c_int = 0x002;
        let mut pid: libc::pid_t = 0;
        let mut len = std::mem::size_of::<libc::pid_t>() as libc::socklen_t;
        // SAFETY: valid fd, out-pointer and length of the right size.
        let rc = unsafe {
            libc::getsockopt(
                s.as_raw_fd(),
                0,
                LOCAL_PEERPID,
                (&mut pid as *mut libc::pid_t).cast(),
                &mut len,
            )
        };
        if rc != 0 || pid <= 0 {
            return PeerInfo::default();
        }
        let mut buf = vec![0u8; 4096];
        // SAFETY: buf is writable for its length.
        let n = unsafe { libc::proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        let path = (n > 0).then(|| String::from_utf8_lossy(&buf[..n as usize]).into_owned());
        PeerInfo {
            pid: Some(pid),
            path,
        }
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = s;
        PeerInfo::default()
    }
}
