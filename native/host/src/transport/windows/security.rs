use super::{OwnedHandle, wide};
use std::io;
use windows::Win32::Foundation::{
    DUPLICATE_HANDLE_OPTIONS, DuplicateHandle, ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, ERROR_SUCCESS,
    GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE, LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSecurityDescriptorToStringSecurityDescriptorW, ConvertSidToStringSidW,
    ConvertStringSecurityDescriptorToSecurityDescriptorW, GetSecurityInfo, SDDL_REVISION_1,
    SE_KERNEL_OBJECT, SetSecurityInfo,
};
use windows::Win32::Security::{
    ACL, DACL_SECURITY_INFORMATION, GetSecurityDescriptorDacl, GetTokenInformation,
    LABEL_SECURITY_INFORMATION, OBJECT_SECURITY_INFORMATION, OWNER_SECURITY_INFORMATION,
    PROTECTED_DACL_SECURITY_INFORMATION, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES,
    TOKEN_GROUPS, TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenSessionId,
    TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, FILE_FLAGS_AND_ATTRIBUTES,
    PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;
/// `WRITE_DAC` handle access flag for Phase-1 pipe handle 0 only (never placed in any SDDL ACE).
const WRITE_DAC_ACCESS: u32 = 0x0004_0000;
/// Exact narrowed access mask for pool handle 0 after Phase-2 DACL tightening (`B3-4`):
/// read/write/EA/attributes + `READ_CONTROL` + `SYNCHRONIZE`, without `WRITE_DAC` or `0x0004`.
const PIPE_NARROWED_ACCESS: u32 = 0x0012_019B;
/// Security descriptor components checked during Phase-2 read-back verification (`B3-5`).
const HARDENED_PIPE_SD_INFO: OBJECT_SECURITY_INFORMATION = OBJECT_SECURITY_INFORMATION(
    OWNER_SECURITY_INFORMATION.0 | DACL_SECURITY_INFORMATION.0 | LABEL_SECURITY_INFORMATION.0,
);

#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct HostTokenFacts {
    pub(crate) user_sid: String,
    pub(crate) logon_sid: String,
    pub(crate) session_id: u32,
}

pub(crate) fn sid_to_string(psid: PSID) -> io::Result<String> {
    unsafe {
        let mut p = PWSTR::null();
        ConvertSidToStringSidW(psid, &mut p).map_err(|_| io::Error::last_os_error())?;
        if p.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ConvertSidToStringSidW returned null",
            ));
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

pub(crate) fn get_token_info(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<Vec<u8>> {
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

pub(crate) fn token_user_sid(tok: HANDLE) -> io::Result<String> {
    let buf = get_token_info(tok, TokenUser)?;
    if buf.len() < std::mem::size_of::<TOKEN_USER>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short TokenUser buffer",
        ));
    }
    let tu = unsafe { &*(buf.as_ptr() as *const TOKEN_USER) };
    sid_to_string(tu.User.Sid)
}

pub(crate) fn token_enabled_logon_sids(tok: HANDLE) -> io::Result<Vec<String>> {
    let buf = get_token_info(tok, TokenGroups)?;
    if buf.len() < std::mem::size_of::<TOKEN_GROUPS>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short TokenGroups buffer",
        ));
    }
    let mut out = Vec::new();
    unsafe {
        let tg = &*(buf.as_ptr() as *const TOKEN_GROUPS);
        let groups = std::slice::from_raw_parts(tg.Groups.as_ptr(), tg.GroupCount as usize);
        for g in groups {
            if (g.Attributes & SE_GROUP_LOGON_ID) == SE_GROUP_LOGON_ID
                && (g.Attributes & SE_GROUP_ENABLED) != 0
            {
                out.push(sid_to_string(g.Sid)?);
            }
        }
    }
    Ok(out)
}

pub(crate) fn token_dword(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> io::Result<u32> {
    unsafe {
        let mut val = 0u32;
        let mut len = 0u32;
        GetTokenInformation(tok, class, Some((&mut val as *mut u32).cast()), 4, &mut len)
            .map_err(|_| io::Error::last_os_error())?;
        Ok(val)
    }
}

pub(crate) fn host_facts_from_token(tok: HANDLE) -> io::Result<HostTokenFacts> {
    let user_sid = token_user_sid(tok)?;
    let logon_sids = token_enabled_logon_sids(tok)?;
    let logon_sid = logon_sids.into_iter().next().ok_or_else(|| {
        // C-13: refuse to start without a logon SID; never fall back to user SID.
        io::Error::new(
            io::ErrorKind::PermissionDenied,
            "host token has no enabled logon SID",
        )
    })?;
    let session_id = token_dword(tok, TokenSessionId)?;
    Ok(HostTokenFacts {
        user_sid,
        logon_sid,
        session_id,
    })
}

pub(crate) fn host_facts_from_current_process() -> io::Result<HostTokenFacts> {
    let mut raw = HANDLE::default();
    unsafe {
        OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut raw)
            .map_err(|_| io::Error::last_os_error())?;
    }
    let tok = OwnedHandle::new(raw);
    host_facts_from_token(tok.raw())
}

/// Hardened protected DACL limited to host logon SID (no `FILE_CREATE_PIPE_INSTANCE` `0x0004`)
/// and OWNER RIGHTS (`READ_CONTROL`), explicit owner, and Medium mandatory integrity label
/// (`NWNR`). Omits `G:<user SID>` per R2-C-07.
pub(crate) fn build_pipe_sddl(facts: &HostTokenFacts) -> String {
    format!(
        "O:{}D:P(A;;0x0012019B;;;{})(A;;RC;;;OW)S:(ML;;NWNR;;;ME)",
        facts.user_sid, facts.logon_sid
    )
}

/// Phase-1 pipe creation SDDL for `P2-8` two-phase binding.
///
/// Grants `FILE_CREATE_PIPE_INSTANCE` (`0x0004`) via `0x0012019F` so the pool can create
/// instances `1..pool_size-1`, and intentionally omits `(A;;RC;;;OW)` during Phase 1: on
/// Windows 11, including `(A;;RC;;;OW)` at creation time strips owner `WRITE_DAC` from handle 0
/// even when `dwOpenMode |= WRITE_DAC` is passed, causing Phase-2 `SetSecurityInfo` to fail with
/// `ERROR_ACCESS_DENIED` (5).
///
/// Before arming (`ConnectNamedPipe`) or publishing any endpoint file (`B3-1` / `B3-4`), Phase 2:
/// 1. calls [`apply_hardened_pipe_dacl`] on handle 0 to switch to [`build_pipe_sddl`]
///    (`0x0012019B` + `(A;;RC;;;OW)`),
/// 2. calls `DisconnectNamedPipe` on every instance (severs any foreign `WRITE_DAC` handle opened
///    during Phase 1 so later `SetSecurityInfo` fails with `ERROR_PIPE_NOT_CONNECTED` = 233),
/// 3. verifies the read-back owner, protected DACL, and mandatory integrity label match the
///    expected hardened security descriptor via [`verify_hardened_pipe_dacl`] (`B3-5`), and
/// 4. replaces handle 0 via [`narrow_pipe_handle`] (`DuplicateHandle(..., 0x0012_019B, FALSE, 0)`)
///    and closes the original handle so zero `WRITE_DAC` right remains for the host's lifetime.
pub(crate) fn build_pipe_init_sddl(facts: &HostTokenFacts) -> String {
    format!(
        "O:{}D:P(A;;0x0012019F;;;{})S:(ML;;NWNR;;;ME)",
        facts.user_sid, facts.logon_sid
    )
}

fn pipe_security_sddl_from_sd(sd: PSECURITY_DESCRIPTOR) -> io::Result<String> {
    let mut p = PWSTR::null();
    let mut len = 0u32;
    unsafe {
        ConvertSecurityDescriptorToStringSecurityDescriptorW(
            sd,
            SDDL_REVISION_1,
            HARDENED_PIPE_SD_INFO,
            &mut p,
            Some(&mut len),
        )
        .map_err(|_| io::Error::last_os_error())?;
        if p.is_null() {
            return Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "ConvertSecurityDescriptorToStringSecurityDescriptorW returned null",
            ));
        }
        let s = String::from_utf16_lossy(std::slice::from_raw_parts(p.0, len as usize));
        let _ = LocalFree(Some(HLOCAL(p.0.cast())));
        Ok(s.trim_end_matches('\0').to_string())
    }
}

/// Reads back the canonical `OWNER | DACL | LABEL` SDDL string from a live kernel handle via
/// `GetSecurityInfo` (`B3-5`).
pub(crate) fn read_pipe_dacl_sddl(handle: HANDLE) -> io::Result<String> {
    let mut sd = PSECURITY_DESCRIPTOR::default();
    let rc = unsafe {
        GetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            HARDENED_PIPE_SD_INFO,
            None,
            None,
            None,
            None,
            Some(&mut sd),
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc.0 as i32));
    }
    let _guard = SecurityDescriptor(sd);
    pipe_security_sddl_from_sd(sd)
}

/// Normalizes only the kernel-applied `SE_SACL_AUTO_INHERITED` header flag (`)S:AI(` -> `)S:(`).
///
/// Windows 11 NPFS sets `SE_SACL_AUTO_INHERITED` on newly created named pipes even when created
/// with an explicit `S:(ML;;NWNR;;;ME)` label and no inherited (`ID`) ACEs. `O:`, `D:P(...)`,
/// other SACL flags, and every ACE body (including `NWNR`, `ME`, and any `ID` ACE flag) are
/// compared verbatim.
fn normalize_pipe_sacl_auto_inherited(sddl: &str) -> String {
    if let Some((prefix, rest)) = sddl.split_once(")S:AI(") {
        format!("{prefix})S:({rest}")
    } else {
        sddl.to_string()
    }
}

/// Verifies that `handle`'s live owner, protected DACL, and mandatory integrity label match
/// `hardened_sddl` after canonicalization by Windows (`B3-5`).
pub(crate) fn verify_hardened_pipe_dacl(handle: HANDLE, hardened_sddl: &str) -> io::Result<()> {
    let expected_sd = parse_sddl(hardened_sddl)?;
    let expected = normalize_pipe_sacl_auto_inherited(&pipe_security_sddl_from_sd(expected_sd.0)?);
    let actual_raw = read_pipe_dacl_sddl(handle)?;
    let actual = normalize_pipe_sacl_auto_inherited(&actual_raw);
    if actual != expected {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!(
                "pipe security descriptor readback mismatch: got {actual_raw}, expected {expected}"
            ),
        ));
    }
    Ok(())
}

/// Duplicates a pipe handle narrowed to `PIPE_NARROWED_ACCESS` (`0x0012_019B`), stripping
/// `WRITE_DAC` and `FILE_CREATE_PIPE_INSTANCE` (`0x0004`) while preserving pipe I/O (`B3-4`).
pub(crate) fn narrow_pipe_handle(handle: HANDLE) -> io::Result<OwnedHandle> {
    let cur = unsafe { GetCurrentProcess() };
    let mut dup = HANDLE::default();
    unsafe {
        DuplicateHandle(
            cur,
            handle,
            cur,
            &mut dup,
            PIPE_NARROWED_ACCESS,
            false,
            DUPLICATE_HANDLE_OPTIONS(0),
        )
        .map_err(|_| io::Error::last_os_error())?;
    }
    let owned = OwnedHandle::new(dup);
    debug_assert!(owned.is_non_inheritable());
    Ok(owned)
}

/// Applies the protected DACL from `hardened_sddl` onto an existing pipe handle via
/// `SetSecurityInfo(DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION)`.
pub(crate) fn apply_hardened_pipe_dacl(handle: HANDLE, hardened_sddl: &str) -> io::Result<()> {
    let sd = parse_sddl(hardened_sddl)?;
    let mut present = false.into();
    let mut defaulted = false.into();
    let mut pdacl: *mut ACL = std::ptr::null_mut();
    unsafe {
        GetSecurityDescriptorDacl(sd.0, &mut present, &mut pdacl, &mut defaulted)
            .map_err(|_| io::Error::last_os_error())?;
    }
    if !present.as_bool() || pdacl.is_null() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "hardened pipe SDDL must contain a present DACL",
        ));
    }
    let rc = unsafe {
        SetSecurityInfo(
            handle,
            SE_KERNEL_OBJECT,
            DACL_SECURITY_INFORMATION | PROTECTED_DACL_SECURITY_INFORMATION,
            None,
            None,
            Some(pdacl),
            None,
        )
    };
    if rc != ERROR_SUCCESS {
        return Err(io::Error::from_raw_os_error(rc.0 as i32));
    }
    Ok(())
}

pub(crate) struct SecurityDescriptor(pub(crate) PSECURITY_DESCRIPTOR);
impl Drop for SecurityDescriptor {
    fn drop(&mut self) {
        if !self.0.0.is_null() {
            unsafe {
                let _ = LocalFree(Some(HLOCAL(self.0.0)));
            }
        }
    }
}

pub(crate) fn parse_sddl(sddl: &str) -> io::Result<SecurityDescriptor> {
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
    Ok(SecurityDescriptor(sd))
}

pub(crate) fn create_pipe_instance(
    pipe_name: &str,
    first_instance: bool,
    max_instances: u32,
    sddl: &str,
    buffer_bytes: u32,
) -> io::Result<OwnedHandle> {
    create_pipe_instance_with_flags(
        pipe_name,
        first_instance,
        max_instances,
        sddl,
        buffer_bytes,
        true,
    )
}

pub(crate) fn create_pipe_instance_with_flags(
    pipe_name: &str,
    first_instance: bool,
    max_instances: u32,
    sddl: &str,
    buffer_bytes: u32,
    reject_remote: bool,
) -> io::Result<OwnedHandle> {
    create_pipe_instance_inner(
        pipe_name,
        first_instance,
        max_instances,
        sddl,
        buffer_bytes,
        reject_remote,
        false,
    )
}

pub(crate) fn create_pipe_instance_inner(
    pipe_name: &str,
    first_instance: bool,
    max_instances: u32,
    sddl: &str,
    buffer_bytes: u32,
    reject_remote: bool,
    grant_handle_write_dac: bool,
) -> io::Result<OwnedHandle> {
    let sd = parse_sddl(sddl)?;
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: sd.0.0,
        // I-5: pipe handle must never be inherited by child processes.
        bInheritHandle: false.into(),
    };
    let mut open_mode = FILE_FLAG_OVERLAPPED | PIPE_ACCESS_DUPLEX;
    if first_instance {
        open_mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
    }
    if grant_handle_write_dac {
        open_mode |= FILE_FLAGS_AND_ATTRIBUTES(WRITE_DAC_ACCESS);
    }
    let mut pipe_mode = PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT;
    if reject_remote {
        pipe_mode |= PIPE_REJECT_REMOTE_CLIENTS;
    }
    let wname = wide(pipe_name);
    let h = unsafe {
        CreateNamedPipeW(
            PCWSTR(wname.as_ptr()),
            open_mode,
            pipe_mode,
            max_instances,
            buffer_bytes,
            buffer_bytes,
            0,
            Some(&sa),
        )
    };
    if h == INVALID_HANDLE_VALUE {
        let err = unsafe { GetLastError() };
        if first_instance && (err == ERROR_ACCESS_DENIED || err == ERROR_PIPE_BUSY) {
            return Err(io::Error::new(
                io::ErrorKind::AddrInUse,
                format!("pipe name already in use or access denied ({})", err.0),
            ));
        }
        return Err(io::Error::from_raw_os_error(err.0 as i32));
    }
    let owned = OwnedHandle::new(h);
    debug_assert!(owned.is_non_inheritable());
    Ok(owned)
}

pub(crate) fn create_non_inheritable_event(
    manual_reset: bool,
    initial_state: bool,
) -> io::Result<OwnedHandle> {
    let sa = SECURITY_ATTRIBUTES {
        nLength: std::mem::size_of::<SECURITY_ATTRIBUTES>() as u32,
        lpSecurityDescriptor: std::ptr::null_mut(),
        bInheritHandle: false.into(),
    };
    let h = unsafe { CreateEventW(Some(&sa), manual_reset, initial_state, None) }
        .map_err(|_| io::Error::last_os_error())?;
    let owned = OwnedHandle::new(h);
    debug_assert!(owned.is_non_inheritable());
    Ok(owned)
}
