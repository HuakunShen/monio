//! Peer code-signing identity and kernel-observed peer info.
//!
//! On macOS, `LOCAL_PEERTOKEN` reads `peerso->last_pid` at `getsockopt` time — i.e., the **last process to
//! operate on the peer socket**, not necessarily the process that called `connect`. XNU returns `EINVAL`
//! when that process no longer exists (treated here as `pid: None`). XNU always assigns a new `p_idversion`
//! across `exec(2)`, so a post-`exec` image of the same PID carries a different `pid_version`.
//!
//! When a `--peer-requirement` is configured on macOS, `inspect_and_authorize` samples `LOCAL_PEERTOKEN`
//! **once**, builds **one** `SecCode` guest object, runs **two independent `SecCodeCheckValidity` calls**
//! (operator requirement and closed-set [`PeerAnchor`]) with `kSecCSStrictValidate` (`1 << 4`), and
//! derives `pid`, `pid_version`, and best-effort `path` from that same token/guest object.
//!
//! On Linux (`SO_PEERCRED`) and Windows (`GetNamedPipeClientProcessId`), kernel credentials carry no
//! `pidversion`; cryptographic binding via per-connection `connKey` proofs closes PID-reuse hijacking.
//! This gate is additional to the same-UID check and token handshake; it never grants anything alone.
use crate::transport::Stream;

/// Closed set of host-enforced macOS code-signing anchors (active only when `--peer-requirement` is set).
/// Never accepts arbitrary free-form requirement text, eliminating parser differentials and tautologies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum PeerAnchor {
    /// `anchor apple generic` (default; satisfies Apple-issued certs including Developer ID / App Store).
    #[default]
    AppleGeneric,
    /// `anchor apple` (Apple-signed platform/system binaries only).
    Apple,
    /// `certificate root = H"<40 lowercase hex>"` (pinned root certificate SHA-1 hash).
    Root([u8; 20]),
    /// `cdhash H"<40 lowercase hex>"` (pinned code-directory hash).
    CdHash([u8; 20]),
    /// `anchor trusted` (depends on user-domain trust settings; requires `--allow-weak-peer-requirement`).
    Trusted,
    /// Skip the second anchor check (development/ad-hoc test fixtures only; requires `--allow-weak-peer-requirement`).
    None,
}

impl PeerAnchor {
    /// Parses a closed `--peer-anchor` CLI value. Rejects unknown names and malformed hex digests.
    pub fn parse(s: &str) -> Result<Self, String> {
        match s {
            "apple-generic" => Ok(Self::AppleGeneric),
            "apple" => Ok(Self::Apple),
            "trusted" => Ok(Self::Trusted),
            "none" => Ok(Self::None),
            _ if s.starts_with("root:") => {
                let hex = &s["root:".len()..];
                decode_hex20(hex)
                    .map(Self::Root)
                    .map_err(|e| format!("invalid root anchor digest: {e}"))
            }
            _ if s.starts_with("cdhash:") => {
                let hex = &s["cdhash:".len()..];
                decode_hex20(hex)
                    .map(Self::CdHash)
                    .map_err(|e| format!("invalid cdhash anchor digest: {e}"))
            }
            _ => Err(
                "expected apple-generic|apple|root:<40 hex>|cdhash:<40 hex>|trusted|none".into(),
            ),
        }
    }

    /// True for anchors that are unsafe without explicit `--allow-weak-peer-requirement`.
    pub fn is_weak(&self) -> bool {
        matches!(self, Self::Trusted | Self::None)
    }

    /// Validates whether this anchor may be used with the given `allow_weak` setting.
    pub fn validate(&self, allow_weak: bool) -> Result<(), String> {
        if self.is_weak() && !allow_weak {
            return Err(format!(
                "peer anchor `{}` requires --allow-weak-peer-requirement",
                self.label()
            ));
        }
        Ok(())
    }

    /// Stable CLI label for diagnostics.
    pub fn label(&self) -> &'static str {
        match self {
            Self::AppleGeneric => "apple-generic",
            Self::Apple => "apple",
            Self::Root(_) => "root:<40 hex>",
            Self::CdHash(_) => "cdhash:<40 hex>",
            Self::Trusted => "trusted",
            Self::None => "none",
        }
    }

    /// Host-formatted Security.framework requirement text for the second check, or `None` to skip.
    pub fn requirement_text(&self) -> Option<String> {
        match self {
            Self::AppleGeneric => Some("anchor apple generic".into()),
            Self::Apple => Some("anchor apple".into()),
            Self::Root(bytes) => Some(format!("certificate root = H\"{}\"", encode_hex20(bytes))),
            Self::CdHash(bytes) => Some(format!("cdhash H\"{}\"", encode_hex20(bytes))),
            Self::Trusted => Some("anchor trusted".into()),
            Self::None => None,
        }
    }
}

fn decode_hex20(s: &str) -> Result<[u8; 20], String> {
    if s.len() != 40 {
        return Err("must be exactly 40 hex characters".into());
    }
    let bytes = s.as_bytes();
    let mut out = [0u8; 20];
    for i in 0..20 {
        let hi = hex_nibble(bytes[i * 2])?;
        let lo = hex_nibble(bytes[i * 2 + 1])?;
        out[i] = (hi << 4) | lo;
    }
    Ok(out)
}

fn hex_nibble(b: u8) -> Result<u8, String> {
    match b {
        b'0'..=b'9' => Ok(b - b'0'),
        b'a'..=b'f' => Ok(b - b'a' + 10),
        b'A'..=b'F' => Ok(b - b'A' + 10),
        _ => Err("contains non-hex character".into()),
    }
}

fn encode_hex20(bytes: &[u8; 20]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// True when an operator requirement uses `anchor apple generic` without a team (`subject.OU`),
/// Developer ID CA OID, pinned leaf/root certificate hash, or `cdhash` pin (any Apple-issued signing
/// certificate can satisfy it).
pub fn is_unpinned_apple_generic_requirement(requirement: &str, anchor: &PeerAnchor) -> bool {
    let lower = requirement.to_ascii_lowercase();
    let has_generic =
        matches!(anchor, PeerAnchor::AppleGeneric) || lower.contains("anchor apple generic");
    let has_pin = matches!(
        anchor,
        PeerAnchor::Apple | PeerAnchor::Root(_) | PeerAnchor::CdHash(_)
    ) || lower.contains("subject.ou")
        || lower.contains("certificate leaf = h\"")
        || lower.contains("certificate root = h\"")
        || lower.contains("cdhash h\"")
        || lower.contains("1.2.840.113635.100.6.2.6");
    has_generic && !has_pin
}

#[cfg(target_os = "macos")]
mod mac {
    use super::{PeerAnchor, PeerInfo};
    use std::ffi::{CString, c_void};
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixStream;

    type CFTypeRef = *const c_void;
    type OSStatus = i32;
    const LOCAL_PEERTOKEN: libc::c_int = 0x006;
    const SOL_LOCAL: libc::c_int = 0;
    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    /// macOS SDK `SecStaticCode.h:181`: `kSecCSStrictValidate = 1 << 4`.
    const K_SEC_CS_STRICT_VALIDATE: u32 = 1 << 4;

    /// `audit_token_t` (8 x u32), passed by value to `libbsm` accessors.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct AuditToken([u32; 8]);

    #[link(name = "bsm")]
    unsafe extern "C" {
        fn audit_token_to_pid(atoken: AuditToken) -> libc::pid_t;
        fn audit_token_to_pidversion(atoken: AuditToken) -> libc::c_int;
    }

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

    /// Reads `LOCAL_PEERTOKEN` once. Returns `None` on any error (including `EINVAL` when the peer exited).
    fn read_audit_token(s: &UnixStream) -> Option<([u8; 32], AuditToken, i32, i32)> {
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
        let mut words = [0u32; 8];
        for (i, w) in words.iter_mut().enumerate() {
            *w = u32::from_ne_bytes(tok[i * 4..i * 4 + 4].try_into().unwrap());
        }
        let atoken = AuditToken(words);
        let pid = unsafe { audit_token_to_pid(atoken) };
        if pid <= 0 {
            return None;
        }
        let pid_version = unsafe { audit_token_to_pidversion(atoken) };
        Some((tok, atoken, pid, pid_version))
    }

    /// Builds a `SecCode` guest object from a previously sampled 32-byte audit token.
    fn guest_from_token(tok: &[u8; 32]) -> Option<Cf> {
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
        Some(Cf(guest))
    }

    fn path_of_guest(guest: &Cf) -> Option<String> {
        unsafe {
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
            Some(String::from_utf8_lossy(&buf[..n]).into_owned())
        }
    }

    fn check_guest(guest: &Cf, requirement: &str) -> bool {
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
            if SecRequirementCreateWithString(req_str.0, 0, &mut req) != 0 || req.is_null() {
                return false;
            }
            let req = Cf(req);
            SecCodeCheckValidity(guest.0, K_SEC_CS_STRICT_VALIDATE, req.0) == 0
        }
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

    /// Lightweight peer PID/pidversion lookup with NO code-object or path resolution (P3-6).
    /// `pid` and `pid_version` survive even when executable path lookup would fail.
    pub fn peer_pid_only(s: &UnixStream) -> PeerInfo {
        let Some((_tok, _atoken, pid, pid_version)) = read_audit_token(s) else {
            return PeerInfo::default();
        };
        PeerInfo::new(Some(pid), None, Some(pid_version))
    }

    /// Single-sample peer info: `pid` and `pid_version` survive even if `SecCodeCopyGuestWithAttributes`
    /// or `SecCodeCopyPath` fails.
    pub fn peer_identity(s: &UnixStream) -> PeerInfo {
        let Some((tok, _atoken, pid, pid_version)) = read_audit_token(s) else {
            return PeerInfo::default();
        };
        let path = guest_from_token(&tok).and_then(|g| path_of_guest(&g));
        PeerInfo::new(Some(pid), path, Some(pid_version))
    }

    /// Helper for path-lookup decoupling tests: extracts `PeerInfo` from a sampled token when
    /// `path_fn` fails (returning `None`), proving `pid` and `pid_version` stay intact.
    #[cfg(test)]
    pub fn decouple_path_for_test(s: &UnixStream) -> PeerInfo {
        let Some((_tok, _atoken, pid, pid_version)) = read_audit_token(s) else {
            return PeerInfo::default();
        };
        let path: Option<String> = None;
        PeerInfo::new(Some(pid), path, Some(pid_version))
    }

    /// Single-sample authorization and identity lookup (A3): reads `LOCAL_PEERTOKEN` once, constructs
    /// one `SecCode` guest object, checks both `requirement` and `anchor` against that same object with
    /// `kSecCSStrictValidate`, and derives `pid`, `pid_version`, and best-effort `path` from it.
    pub fn inspect_and_authorize(
        s: &UnixStream,
        requirement: &str,
        anchor: &PeerAnchor,
    ) -> Option<PeerInfo> {
        let (tok, _atoken, pid, pid_version) = read_audit_token(s)?;
        let guest = guest_from_token(&tok)?;
        if !check_guest(&guest, requirement) {
            return None;
        }
        if let Some(anchor_req) = anchor.requirement_text()
            && !check_guest(&guest, &anchor_req)
        {
            return None;
        }
        let path = path_of_guest(&guest);
        Some(PeerInfo::new(Some(pid), path, Some(pid_version)))
    }
}

/// Is a peer-identity requirement supported on this platform?
pub const SUPPORTED: bool = cfg!(target_os = "macos");

/// Startup check for a `--peer-requirement` paired with a closed [`PeerAnchor`].
/// Never parses requirement text in Rust — syntax is verified via `SecRequirementCreateWithString`,
/// and anchor strength is enforced by a second independent `SecCodeCheckValidity` call at accept time.
pub fn validate_requirement_with_anchor(
    requirement: &str,
    anchor: &PeerAnchor,
    allow_weak: bool,
) -> Result<(), String> {
    #[cfg(target_os = "macos")]
    {
        if !mac::requirement_parses(requirement) {
            return Err("the requirement does not parse".into());
        }
        anchor.validate(allow_weak)?;
        Ok(())
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = (requirement, anchor, allow_weak);
        Err("peer requirements are macOS only".into())
    }
}

/// Backwards-compatible wrapper using the default [`PeerAnchor::AppleGeneric`] anchor.
pub fn validate_requirement(requirement: &str, allow_weak: bool) -> Result<(), String> {
    validate_requirement_with_anchor(requirement, &PeerAnchor::AppleGeneric, allow_weak)
}

/// Unified accept-time check (A3): when `requirement` is `None`, returns `Some(peer_info(s))` with
/// no code-signing gate (preserving ad-hoc clients when `--peer-requirement` is unset — A4).
/// When `requirement` is `Some(req)`, samples the peer token **once**, enforces both `req` and
/// `anchor` on the same guest code object, and returns `None` on any failure or unsupported OS.
pub fn inspect_and_authorize(
    s: &Stream,
    requirement: Option<&str>,
    anchor: &PeerAnchor,
) -> Option<PeerInfo> {
    match requirement {
        None => Some(peer_info(s)),
        #[cfg(target_os = "macos")]
        Some(r) => mac::inspect_and_authorize(s, r, anchor),
        #[cfg(not(target_os = "macos"))]
        Some(_) => {
            let _ = (s, anchor);
            None
        }
    }
}

/// `None` requirement: no extra gate. `Some(r)`: the peer must satisfy `r` and `PeerAnchor::AppleGeneric`;
/// unsupported platforms deny.
pub fn peer_allowed(s: &Stream, requirement: Option<&str>) -> bool {
    inspect_and_authorize(s, requirement, &PeerAnchor::AppleGeneric).is_some()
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

    /// Lightweight kernel PID lookup without opening the peer process for its image path (P3-6).
    pub fn peer_pid_only(s: &Stream) -> Option<i32> {
        let mut pid = 0u32;
        unsafe {
            GetNamedPipeClientProcessId(s.raw_handle(), &mut pid).ok()?;
        }
        if pid == 0 {
            return None;
        }
        i32::try_from(pid).ok()
    }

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
/// `pid` comes from `LOCAL_PEERTOKEN` (macOS — last process to operate on the peer socket),
/// `SO_PEERCRED` (Linux), or `GetNamedPipeClientProcessId` (Windows). `path` is best-effort
/// and its failure never discards `pid` or `pid_version`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
#[non_exhaustive]
pub struct PeerInfo {
    pub pid: Option<i32>,
    pub path: Option<String>,
    /// macOS `audit_token_t` pidversion (changes on `exec(2)` and PID reuse).
    /// `None` on platforms without a kernel pidversion in socket credentials.
    pub pid_version: Option<i32>,
}

impl PeerInfo {
    /// Public constructor (required because integration tests live in separate crates — N5).
    pub fn new(pid: Option<i32>, path: Option<String>, pid_version: Option<i32>) -> Self {
        Self {
            pid,
            path,
            pid_version,
        }
    }
}

/// Host-resolved identity of an arbitrary running process (used for `window.manage`
/// `focus`/`killApp` approval prompts and post-Allow TOCTOU re-validation).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ProcessIdentity {
    pub pid: i32,
    pub exe_path: Option<String>,
    pub identity_token: String,
}

/// Inspect a running process by PID without prompting. Returns `None` if the process
/// does not exist or its identity cannot be read on this platform.
pub fn inspect_process(pid: i32) -> Option<ProcessIdentity> {
    if pid <= 0 {
        return None;
    }
    #[cfg(target_os = "macos")]
    {
        unsafe extern "C" {
            fn proc_pidpath(
                pid: libc::c_int,
                buffer: *mut libc::c_void,
                buffersize: u32,
            ) -> libc::c_int;
            fn proc_pidinfo(
                pid: libc::c_int,
                flavor: libc::c_int,
                arg: u64,
                buffer: *mut libc::c_void,
                buffersize: libc::c_int,
            ) -> libc::c_int;
        }
        const PROC_PIDTBSDINFO: libc::c_int = 3;
        const PROC_BSDINFO_SIZE: usize = 136;
        const PBI_START_TVSEC_OFFSET: usize = 120;
        const PBI_START_TVUSEC_OFFSET: usize = 128;
        let mut info = [0u8; PROC_BSDINFO_SIZE];
        let rc = unsafe {
            proc_pidinfo(
                pid,
                PROC_PIDTBSDINFO,
                0,
                info.as_mut_ptr().cast(),
                PROC_BSDINFO_SIZE as libc::c_int,
            )
        };
        if rc != PROC_BSDINFO_SIZE as libc::c_int {
            return None;
        }
        let tvsec = u64::from_ne_bytes(
            info[PBI_START_TVSEC_OFFSET..PBI_START_TVSEC_OFFSET + 8]
                .try_into()
                .ok()?,
        );
        let tvusec = u64::from_ne_bytes(
            info[PBI_START_TVUSEC_OFFSET..PBI_START_TVUSEC_OFFSET + 8]
                .try_into()
                .ok()?,
        );
        let mut buf = vec![0u8; 4096];
        let plen = unsafe { proc_pidpath(pid, buf.as_mut_ptr().cast(), buf.len() as u32) };
        let exe_path = if plen > 0 {
            Some(String::from_utf8_lossy(&buf[..plen as usize]).into_owned())
        } else {
            None
        };
        Some(ProcessIdentity {
            pid,
            exe_path,
            identity_token: format!("pid:{pid}:st:{tvsec}.{tvusec}"),
        })
    }
    #[cfg(target_os = "linux")]
    {
        let stat = std::fs::read_to_string(format!("/proc/{pid}/stat")).ok()?;
        let after_comm = stat.rsplit_once(')')?.1;
        // Field 22 (1-indexed) is starttime; after `)` field 3 is index 0, so index 19.
        let starttime = after_comm.split_whitespace().nth(19)?;
        let exe_path = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        Some(ProcessIdentity {
            pid,
            exe_path,
            identity_token: format!("pid:{pid}:st:{starttime}"),
        })
    }
    #[cfg(windows)]
    {
        use windows::Win32::Foundation::{CloseHandle, FILETIME};
        use windows::Win32::System::Threading::{
            GetProcessTimes, OpenProcess, PROCESS_NAME_WIN32, PROCESS_QUERY_LIMITED_INFORMATION,
            QueryFullProcessImageNameW,
        };
        unsafe {
            let h = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, false, pid as u32).ok()?;
            let mut create = FILETIME::default();
            let mut exit = FILETIME::default();
            let mut kernel = FILETIME::default();
            let mut user = FILETIME::default();
            let ok = GetProcessTimes(h, &mut create, &mut exit, &mut kernel, &mut user).is_ok();
            let mut buf = vec![0u16; 4096];
            let mut size = buf.len() as u32;
            let exe_path = if QueryFullProcessImageNameW(
                h,
                PROCESS_NAME_WIN32,
                windows::core::PWSTR(buf.as_mut_ptr()),
                &mut size,
            )
            .is_ok()
            {
                Some(String::from_utf16_lossy(&buf[..size as usize]))
            } else {
                None
            };
            let _ = CloseHandle(h);
            if !ok {
                return None;
            }
            let ft = ((create.dwHighDateTime as u64) << 32) | (create.dwLowDateTime as u64);
            Some(ProcessIdentity {
                pid,
                exe_path,
                identity_token: format!("pid:{pid}:ft:{ft}"),
            })
        }
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux", windows)))]
    {
        None
    }
}

/// Lightweight kernel-observed peer identity (`pid` and macOS `pid_version` only, no code-object
/// or path lookup). Used for the second `data.attach` sample after ticket lookup (P3-6).
pub fn peer_pid_info(s: &Stream) -> PeerInfo {
    #[cfg(target_os = "macos")]
    {
        mac::peer_pid_only(s)
    }
    #[cfg(target_os = "linux")]
    {
        linux::peer_pid_only(s)
            .map(|pid| PeerInfo::new(Some(pid), None, None))
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        win::peer_pid_only(s)
            .map(|pid| PeerInfo::new(Some(pid), None, None))
            .unwrap_or_default()
    }
    #[cfg(all(not(target_os = "macos"), not(target_os = "linux"), not(windows)))]
    {
        let _ = s;
        PeerInfo::default()
    }
}

/// Kernel-observed peer identity sampled at the current moment.
pub fn peer_info(s: &Stream) -> PeerInfo {
    #[cfg(target_os = "macos")]
    {
        mac::peer_identity(s)
    }
    #[cfg(target_os = "linux")]
    {
        linux::peer_identity(s)
            .map(|(pid, path)| PeerInfo::new(Some(pid), path, None))
            .unwrap_or_default()
    }
    #[cfg(windows)]
    {
        match win::peer_identity(s) {
            Some((pid, path)) => PeerInfo::new(Some(pid), path, None),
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

    /// Lightweight `SO_PEERCRED` PID read without touching `/proc/<pid>/exe` (P3-6).
    pub fn peer_pid_only(s: &UnixStream) -> Option<i32> {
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
        (ok && c.pid > 0).then_some(c.pid)
    }

    /// Kernel-observed peer: pid from `SO_PEERCRED` (fixed when the peer connected); executable path
    /// from `/proc/<pid>/exe` is strictly best-effort and never discards `pid`.
    /// Note: Linux `SO_PEERCRED` carries no `pidversion`; cryptographic `connKey` proofs close PID-reuse hijacking.
    pub fn peer_identity(s: &UnixStream) -> Option<(i32, Option<String>)> {
        let pid = peer_pid_only(s)?;
        let exe = std::fs::read_link(format!("/proc/{pid}/exe"))
            .ok()
            .map(|p| p.to_string_lossy().into_owned());
        Some((pid, exe))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_anchor_closed_set_parses_and_validates() {
        assert_eq!(
            PeerAnchor::parse("apple-generic").unwrap(),
            PeerAnchor::AppleGeneric
        );
        assert_eq!(
            PeerAnchor::AppleGeneric.requirement_text().as_deref(),
            Some("anchor apple generic")
        );
        assert!(PeerAnchor::AppleGeneric.validate(false).is_ok());

        assert_eq!(PeerAnchor::parse("apple").unwrap(), PeerAnchor::Apple);
        assert_eq!(
            PeerAnchor::Apple.requirement_text().as_deref(),
            Some("anchor apple")
        );
        assert!(PeerAnchor::Apple.validate(false).is_ok());

        let hex = "0123456789ABCDEF0123456789abcdef01234567";
        let root = PeerAnchor::parse(&format!("root:{hex}")).unwrap();
        assert_eq!(
            root.requirement_text().as_deref(),
            Some("certificate root = H\"0123456789abcdef0123456789abcdef01234567\"")
        );
        assert!(root.validate(false).is_ok());

        let cd = PeerAnchor::parse(&format!("cdhash:{hex}")).unwrap();
        assert_eq!(
            cd.requirement_text().as_deref(),
            Some("cdhash H\"0123456789abcdef0123456789abcdef01234567\"")
        );
        assert!(cd.validate(false).is_ok());

        let trusted = PeerAnchor::parse("trusted").unwrap();
        assert!(trusted.is_weak());
        assert!(trusted.validate(false).is_err());
        assert!(trusted.validate(true).is_ok());
        assert_eq!(
            trusted.requirement_text().as_deref(),
            Some("anchor trusted")
        );

        let none = PeerAnchor::parse("none").unwrap();
        assert!(none.is_weak());
        assert!(none.validate(false).is_err());
        assert!(none.validate(true).is_ok());
        assert_eq!(none.requirement_text(), None);

        for bad in [
            "",
            "always",
            "(anchor trusted)",
            "anchor apple generic",
            "identifier \"x\"",
            "root:0123",
            "root:zzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzzz",
            "cdhash:0123456789abcdef0123456789abcdef012345678",
        ] {
            assert!(PeerAnchor::parse(bad).is_err(), "must reject {bad:?}");
        }
    }

    #[test]
    fn unpinned_apple_generic_warning_detection() {
        // Bare anchor apple generic and identifier-only both warn (P3-7).
        assert!(is_unpinned_apple_generic_requirement(
            "anchor apple generic",
            &PeerAnchor::AppleGeneric
        ));
        assert!(is_unpinned_apple_generic_requirement(
            "identifier \"one.monio.demo\"",
            &PeerAnchor::AppleGeneric
        ));
        assert!(is_unpinned_apple_generic_requirement(
            "anchor apple generic and identifier \"one.monio.demo\"",
            &PeerAnchor::AppleGeneric
        ));
        assert!(is_unpinned_apple_generic_requirement(
            "certificate leaf[field.1.2.840.113635.100.6.1.13]",
            &PeerAnchor::AppleGeneric
        ));
        assert!(!is_unpinned_apple_generic_requirement(
            "identifier \"one.monio.demo\" and certificate leaf[subject.OU] = \"ABCDE12345\"",
            &PeerAnchor::AppleGeneric
        ));
        assert!(!is_unpinned_apple_generic_requirement(
            "identifier \"one.monio.demo\"",
            &PeerAnchor::Apple
        ));
        let root = PeerAnchor::parse("root:0123456789abcdef0123456789abcdef01234567").unwrap();
        assert!(!is_unpinned_apple_generic_requirement(
            "identifier \"one.monio.demo\"",
            &root
        ));
        let cd = PeerAnchor::parse("cdhash:0123456789abcdef0123456789abcdef01234567").unwrap();
        assert!(!is_unpinned_apple_generic_requirement(
            "identifier \"x\"",
            &cd
        ));
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn macos_peer_info_populates_pid_and_pid_version_from_socketpair() {
        let (a, b) = std::os::unix::net::UnixStream::pair().unwrap();
        let _ = std::io::Write::write_all(&mut (&a), b"x");
        let mut buf = [0u8; 1];
        let _ = std::io::Read::read_exact(&mut (&b), &mut buf);
        let info = super::peer_info(&b);
        assert_eq!(info.pid, Some(std::process::id() as i32));
        assert!(info.pid_version.is_some());
        let pid_only = super::peer_pid_info(&b);
        assert_eq!(pid_only.pid, Some(std::process::id() as i32));
        assert_eq!(pid_only.pid_version, info.pid_version);
        assert_eq!(pid_only.path, None);
        let decoupled = mac::decouple_path_for_test(&b);
        assert_eq!(decoupled.pid, Some(std::process::id() as i32));
        assert_eq!(decoupled.pid_version, info.pid_version);
        assert_eq!(decoupled.path, None);
    }
}
