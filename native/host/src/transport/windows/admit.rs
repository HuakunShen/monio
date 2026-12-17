use super::OwnedHandle;
use super::pipe::PipeStream;
use super::security::{
    HostTokenFacts, get_token_info, token_dword, token_enabled_logon_sids, token_user_sid,
};
use std::io;
use std::time::Instant;
use windows::Win32::Foundation::{ERROR_PIPE_LOCAL, GetLastError, HANDLE};
#[cfg(test)]
use windows::Win32::Security::TOKEN_INFORMATION_CLASS;
use windows::Win32::Security::{
    RevertToSelf, SecurityIdentification, TOKEN_MANDATORY_LABEL, TOKEN_QUERY,
    TokenImpersonationLevel, TokenIntegrityLevel, TokenIsAppContainer, TokenRestrictedSids,
};
use windows::Win32::System::Pipes::{
    GetNamedPipeClientComputerNameW, GetNamedPipeClientSessionId, ImpersonateNamedPipeClient,
};
use windows::Win32::System::SystemInformation::{ComputerNameNetBIOS, GetComputerNameExW};
use windows::Win32::System::Threading::{GetCurrentThread, OpenThreadToken};
use windows::core::PWSTR;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum AdmitRefusal {
    SessionMismatch,
    RemoteClient,
    PreauthTimeout,
    ReadPrefixFailed,
    ImpersonateFailed,
    OpenThreadTokenFailed,
    AnonymousOrLowImpersonation,
    UserSidMismatch,
    LogonSidMismatch,
    LowIntegrity,
    AppContainer,
    RestrictedToken,
    TokenQuery,
}

fn local_computer_netbios_name() -> Option<String> {
    let mut len = 0u32;
    unsafe {
        let _ = GetComputerNameExW(ComputerNameNetBIOS, None, &mut len);
    }
    if len == 0 {
        return None;
    }
    let mut buf = vec![0u16; len as usize];
    unsafe {
        if GetComputerNameExW(ComputerNameNetBIOS, Some(PWSTR(buf.as_mut_ptr())), &mut len).is_ok()
        {
            Some(String::from_utf16_lossy(&buf[..len as usize]))
        } else {
            None
        }
    }
}

fn token_integrity_rid(tok: HANDLE) -> io::Result<u32> {
    let buf = get_token_info(tok, TokenIntegrityLevel)?;
    if buf.len() < std::mem::size_of::<TOKEN_MANDATORY_LABEL>() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "short TokenIntegrityLevel buffer",
        ));
    }
    let tml = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
    let sid_str = super::security::sid_to_string(tml.Label.Sid)?;
    sid_str
        .rsplit('-')
        .next()
        .and_then(|s| s.parse::<u32>().ok())
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "invalid integrity SID"))
}

pub(crate) fn evaluate_client_token(
    tok: HANDLE,
    host: &HostTokenFacts,
) -> Result<(), AdmitRefusal> {
    evaluate_client_token_inner(tok, host, false)
}

pub(crate) fn evaluate_client_token_inner(
    tok: HANDLE,
    host: &HostTokenFacts,
    fail_restricted_query: bool,
) -> Result<(), AdmitRefusal> {
    // 1. Impersonation level >= SecurityIdentification (Anonymous refused)
    let imp_lvl = token_dword(tok, TokenImpersonationLevel)
        .map_err(|_| AdmitRefusal::AnonymousOrLowImpersonation)?;
    if (imp_lvl as i32) < SecurityIdentification.0 {
        return Err(AdmitRefusal::AnonymousOrLowImpersonation);
    }

    // 2. User SID == host user SID
    let user_sid = token_user_sid(tok).map_err(|_| AdmitRefusal::UserSidMismatch)?;
    if !user_sid.eq_ignore_ascii_case(&host.user_sid) {
        return Err(AdmitRefusal::UserSidMismatch);
    }

    // 3. Enabled logon SID == host logon SID
    let logon_sids = token_enabled_logon_sids(tok).map_err(|_| AdmitRefusal::LogonSidMismatch)?;
    if !logon_sids
        .iter()
        .any(|s| s.eq_ignore_ascii_case(&host.logon_sid))
    {
        return Err(AdmitRefusal::LogonSidMismatch);
    }

    // 4. Integrity level >= Medium (0x2000)
    let il_rid = token_integrity_rid(tok).map_err(|_| AdmitRefusal::LowIntegrity)?;
    if il_rid < 0x2000 {
        return Err(AdmitRefusal::LowIntegrity);
    }

    // 5. Not AppContainer
    let app_container =
        token_dword(tok, TokenIsAppContainer).map_err(|_| AdmitRefusal::AppContainer)?;
    if app_container != 0 {
        return Err(AdmitRefusal::AppContainer);
    }

    // 6. O-01: inspect `TokenRestrictedSids` directly (do not use `IsTokenRestricted` or
    // `TokenHasRestrictions`). Refuse both non-empty restricting SIDs and query failures.
    #[cfg(test)]
    let info_class = if fail_restricted_query {
        // Force Windows `GetTokenInformation` itself to fail with invalid info class so the
        // `map_err(|_| AdmitRefusal::TokenQuery)` path is exercised end-to-end.
        TOKEN_INFORMATION_CLASS(999)
    } else {
        TokenRestrictedSids
    };
    #[cfg(not(test))]
    let info_class = {
        let _ = fail_restricted_query;
        TokenRestrictedSids
    };
    let buf = get_token_info(tok, info_class).map_err(|_| AdmitRefusal::TokenQuery)?;
    if buf.len() < 4 {
        return Err(AdmitRefusal::TokenQuery);
    }
    let restricted_sids = u32::from_ne_bytes(buf[..4].try_into().unwrap());
    if restricted_sids != 0 {
        return Err(AdmitRefusal::RestrictedToken);
    }

    Ok(())
}

/// Server-side admission bounded by single absolute deadline `due` (M-07 §3.2 + v0.3/01 §1 & §4):
/// reads the 4-byte length prefix into `stream`'s prefix buffer, impersonates at
/// identification/client level, verifies all token invariants, reverts unconditionally, and
/// preserves the token on `PipeStream`.
pub(crate) fn admit_with_facts(
    stream: &mut PipeStream,
    due: Instant,
    host: &HostTokenFacts,
) -> Result<(), AdmitRefusal> {
    // 1. Session & computer pre-checks (defence in depth only).
    let mut client_session = 0u32;
    if unsafe { GetNamedPipeClientSessionId(stream.handle(), &mut client_session).is_err() }
        || client_session != host.session_id
    {
        return Err(AdmitRefusal::SessionMismatch);
    }
    let mut comp_buf = [0u16; 256];
    let got_name = unsafe {
        GetNamedPipeClientComputerNameW(
            stream.handle(),
            PWSTR(comp_buf.as_mut_ptr()),
            std::mem::size_of_val(&comp_buf) as u32,
        )
        .as_bool()
    };
    if got_name {
        let len = comp_buf
            .iter()
            .position(|c| *c == 0)
            .unwrap_or(comp_buf.len());
        let remote = String::from_utf16_lossy(&comp_buf[..len]);
        let local = local_computer_netbios_name().unwrap_or_default();
        if !remote.is_empty() && !remote.eq_ignore_ascii_case(&local) {
            return Err(AdmitRefusal::RemoteClient);
        }
    } else if unsafe { GetLastError() } != ERROR_PIPE_LOCAL {
        return Err(AdmitRefusal::RemoteClient);
    }

    // 2. Bounded 4-byte frame length prefix read before impersonation.
    let mut prefix = [0u8; 4];
    if let Err(e) = stream.read_prefix_until(&mut prefix, due) {
        return if e.kind() == io::ErrorKind::TimedOut {
            Err(AdmitRefusal::PreauthTimeout)
        } else {
            Err(AdmitRefusal::ReadPrefixFailed)
        };
    }
    stream.set_prefix(prefix);

    // 3. Impersonate -> OpenThreadToken(OpenAsSelf=TRUE) -> RevertToSelf (abort on revert failure).
    if unsafe { ImpersonateNamedPipeClient(stream.handle()).is_err() } {
        return Err(AdmitRefusal::ImpersonateFailed);
    }
    let mut raw_tok = HANDLE::default();
    let open_res = unsafe { OpenThreadToken(GetCurrentThread(), TOKEN_QUERY, true, &mut raw_tok) };
    if unsafe { RevertToSelf().is_err() } {
        // Never continue executing in the client's security context.
        std::process::abort();
    }
    if open_res.is_err() {
        return Err(AdmitRefusal::OpenThreadTokenFailed);
    }
    let client_tok = OwnedHandle::new(raw_tok);

    // 4. Token checks.
    #[cfg(test)]
    let fail_restricted = stream.fault_fail_restricted_query();
    #[cfg(not(test))]
    let fail_restricted = false;
    evaluate_client_token_inner(client_tok.raw(), host, fail_restricted)?;

    // 5. Retain non-inheritable client token on stream.
    stream.set_client_token(client_tok);
    Ok(())
}
