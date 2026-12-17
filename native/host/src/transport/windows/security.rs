use super::{OwnedHandle, wide};
use std::io;
use windows::Win32::Foundation::{
    ERROR_ACCESS_DENIED, ERROR_PIPE_BUSY, GetLastError, HANDLE, HLOCAL, INVALID_HANDLE_VALUE,
    LocalFree,
};
use windows::Win32::Security::Authorization::{
    ConvertSidToStringSidW, ConvertStringSecurityDescriptorToSecurityDescriptorW, SDDL_REVISION_1,
};
use windows::Win32::Security::{
    GetTokenInformation, PSECURITY_DESCRIPTOR, PSID, SECURITY_ATTRIBUTES, TOKEN_GROUPS,
    TOKEN_INFORMATION_CLASS, TOKEN_QUERY, TOKEN_USER, TokenGroups, TokenSessionId, TokenUser,
};
use windows::Win32::Storage::FileSystem::{
    FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
};
use windows::Win32::System::Pipes::{
    CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE, PIPE_WAIT,
};
use windows::Win32::System::Threading::{CreateEventW, GetCurrentProcess, OpenProcessToken};
use windows::core::{PCWSTR, PWSTR};

const SE_GROUP_ENABLED: u32 = 0x0000_0004;
const SE_GROUP_LOGON_ID: u32 = 0xC000_0000;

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

/// Protected DACL limited to host logon SID + OWNER RIGHTS (`READ_CONTROL`), explicit owner,
/// and Medium mandatory integrity label (`NWNR`). Omits `G:<user SID>` per R2-C-07.
pub(crate) fn build_pipe_sddl(facts: &HostTokenFacts) -> String {
    format!(
        "O:{}D:P(A;;0x0012019F;;;{})(A;;RC;;;OW)S:(ML;;NWNR;;;ME)",
        facts.user_sid, facts.logon_sid
    )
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
