//! monio-host: sidecar. Usage:
//!   monio-host --runtime-dir DIR [--synthetic] [--approve none|all|App1,App2] [--grant cap,cap] [--require-challenge]
//! Only the synthetic (SIMULATED) provider exists in this slice; a real provider
//! request exits with `unsupported`.
#[cfg(not(windows))]
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::Approve;
#[cfg(not(windows))]
use monio_native_host::{HostConfig, start};
#[cfg(not(windows))]
use std::time::Duration;

fn main() {
    let (mut dir, mut synthetic, mut approve, mut grant) = (None, false, Approve::None, vec![]);
    let mut require_challenge = false;
    let mut peer_requirement: Option<String> = None;
    let mut approval_cmd: Option<String> = None;
    let mut allow_weak_peer = false;
    let mut helper: Option<String> = None;
    let mut helper_jpeg = false; // JPEG frames instead of PNG (much cheaper to encode and ship for live media)
    let mut helper_full = false; // full-resolution frames: readable only over the data channel
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut token: Option<String> = None;
    let mut a = std::env::args().skip(1);
    while let Some(x) = a.next() {
        match x.as_str() {
            "--runtime-dir" => dir = a.next(),
            "--synthetic" => synthetic = true,
            "--approve" => {
                approve = match a.next().as_deref() {
                    Some("none") | None => Approve::None,
                    Some("all") => Approve::All,
                    Some(l) => Approve::Apps(l.split(',').map(String::from).collect()),
                }
            }
            "--token-fd" => {
                #[cfg(unix)]
                {
                    // Token arrives over an inherited fd: never argv, env, or a file.
                    use std::io::Read;
                    use std::os::fd::FromRawFd;
                    let fd: i32 = a.next().and_then(|v| v.parse().ok()).unwrap_or(-1);
                    if fd < 3 {
                        eprintln!("--token-fd needs an inherited fd >= 3");
                        std::process::exit(2);
                    }
                    // Bounded read: a parent that keeps the write end open without writing must not hang us.
                    let (tx, rx) = std::sync::mpsc::channel();
                    std::thread::spawn(move || {
                        let mut t = String::new();
                        unsafe { std::fs::File::from_raw_fd(fd) }
                            .read_to_string(&mut t)
                            .ok();
                        let _ = tx.send(t);
                    });
                    let t = rx.recv_timeout(Duration::from_secs(5)).unwrap_or_default();
                    token = Some(t.trim().to_string()).filter(|t| t.len() >= 32);
                    if token.is_none() {
                        eprintln!("token from fd is missing or shorter than 32 bytes");
                        std::process::exit(2);
                    }
                }
                #[cfg(not(unix))]
                {
                    let _ = a.next();
                    eprintln!("--token-fd is Unix only");
                    std::process::exit(2);
                }
            }
            "--require-challenge" => require_challenge = true,
            "--approval-cmd" => {
                #[cfg(unix)]
                {
                    approval_cmd = a.next().filter(|c| c.starts_with('/'));
                }
                #[cfg(not(unix))]
                {
                    approval_cmd = a.next().filter(|c| std::path::Path::new(c).is_absolute());
                }
                if approval_cmd.is_none() {
                    eprintln!("--approval-cmd needs the ABSOLUTE path of an approver program");
                    std::process::exit(2);
                }
            }
            "--peer-requirement" => {
                // A missing value must never silently disable the gate.
                peer_requirement = a
                    .next()
                    .filter(|r| !r.is_empty() && monio_native_host::peer::SUPPORTED);
                if peer_requirement.is_none() {
                    eprintln!(
                        "--peer-requirement needs a code-signing requirement and is macOS only"
                    );
                    std::process::exit(2);
                }
            }
            "--allow-weak-peer-requirement" => allow_weak_peer = true,
            "--helper" => helper = a.next(),
            "--helper-full" => helper_full = true,
            "--helper-jpeg" => helper_jpeg = true,
            "--grant" => {
                grant = a
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect()
            }
            "--help" | "-h" => {
                println!(
                    "monio-host --runtime-dir DIR --synthetic [--approve none|all|Apps] [--grant caps]"
                );
                return;
            }
            other => {
                eprintln!("unknown argument {other}");
                std::process::exit(2);
            }
        }
    }
    let Some(dir) = dir else {
        eprintln!("--runtime-dir is required");
        std::process::exit(2)
    };
    #[cfg(windows)]
    {
        if !synthetic && helper.is_none() {
            eprintln!(
                "unsupported: pass --synthetic (SIMULATED) or --helper <monio-capture-helper>"
            );
            std::process::exit(3);
        }
        if let Some(r) = &peer_requirement
            && let Err(e) = monio_native_host::peer::validate_requirement(r, allow_weak_peer)
        {
            eprintln!("--peer-requirement rejected: {e}");
            std::process::exit(2);
        }
        if let Err(reason) = win_priv::check_unprivileged_session() {
            eprintln!("{reason}");
            std::process::exit(2);
        }
        let _ = (
            dir,
            approve,
            grant,
            token,
            approval_cmd,
            require_challenge,
            helper_full,
            helper_jpeg,
        );
        eprintln!(
            "start failed: Windows monio-host binary remains disabled until W-S5b and Fable review (Unsupported)"
        );
        std::process::exit(1);
    }
    #[cfg(not(windows))]
    {
        let provider: std::sync::Arc<dyn monio_native_core::capture::Provider> = if synthetic {
            SyntheticProvider::lab(Duration::from_millis(10))
        } else if let Some(h) = helper {
            match monio_native_host::helper::HelperProvider::spawn_with(
                std::path::Path::new(&h),
                match (helper_full, helper_jpeg) {
                    (true, true) => &["--full", "--jpeg"],
                    (true, false) => &["--full"],
                    (false, true) => &["--jpeg"],
                    (false, false) => &[],
                },
            ) {
                Ok(p) => std::sync::Arc::new(p),
                Err(e) => {
                    eprintln!("cannot start capture helper {h}: {e}");
                    std::process::exit(3);
                }
            }
        } else {
            eprintln!(
                "unsupported: pass --synthetic (SIMULATED) or --helper <monio-capture-helper>"
            );
            std::process::exit(3);
        };
        if let Some(r) = &peer_requirement
            && let Err(e) = monio_native_host::peer::validate_requirement(r, allow_weak_peer)
        {
            eprintln!("--peer-requirement rejected: {e}");
            std::process::exit(2);
        }
        match start(
            HostConfig {
                runtime_dir: dir.into(),
                approve,
                granted_capabilities: grant,
                token,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: approval_cmd.map(|c| {
                    monio_native_host::approval::command_policy(
                        c.into(),
                        std::time::Duration::from_secs(60),
                    )
                }),
                require_challenge,
                peer_requirement,
            },
            provider,
        ) {
            Ok(h) => {
                // Credentials live in a 0600 file, never argv/env/logs.
                eprintln!(
                    "monio-host ready socket={} (synthetic, simulated)",
                    h.socket.display()
                );
                loop {
                    std::thread::sleep(Duration::from_secs(3600));
                }
            }
            Err(e) => {
                eprintln!("start failed: {e}");
                std::process::exit(1);
            }
        }
    }
}

#[cfg(windows)]
mod win_priv {
    #![allow(unsafe_op_in_unsafe_fn)]
    use windows::Win32::Foundation::{CloseHandle, HANDLE, HLOCAL, LocalFree};
    use windows::Win32::Security::Authorization::ConvertSidToStringSidW;
    use windows::Win32::Security::{
        GetTokenInformation, TOKEN_ELEVATION, TOKEN_INFORMATION_CLASS, TOKEN_MANDATORY_LABEL,
        TOKEN_QUERY, TokenElevation, TokenElevationType, TokenElevationTypeFull,
        TokenIntegrityLevel, TokenSessionId,
    };
    use windows::Win32::System::Threading::{GetCurrentProcess, OpenProcessToken};
    use windows::core::PWSTR;

    #[derive(Clone, Copy, Debug, PartialEq, Eq)]
    pub(super) struct HostCliPrivilegeFacts {
        pub(super) session_id: u32,
        pub(super) elevation: u32,
        pub(super) elevation_type: i32,
        pub(super) integrity_rid: u32,
    }

    pub(super) fn check_facts(f: &HostCliPrivilegeFacts) -> Result<(), &'static str> {
        if f.session_id == 0 {
            return Err("refusing to start monio-host in Session 0");
        }
        if f.elevation != 0 || f.elevation_type == TokenElevationTypeFull.0 {
            return Err("refusing to start elevated monio-host");
        }
        // C-04: UAC off / built-in Administrator reports TokenElevationTypeDefault and elevation=0
        // yet runs at High integrity (0x3000 > Medium 0x2000).
        if f.integrity_rid > 0x2000 {
            return Err("refusing to start monio-host above Medium integrity");
        }
        Ok(())
    }

    fn token_dword(tok: HANDLE, class: TOKEN_INFORMATION_CLASS) -> Result<u32, &'static str> {
        let mut val = 0u32;
        let mut len = 0u32;
        unsafe {
            GetTokenInformation(tok, class, Some((&mut val as *mut u32).cast()), 4, &mut len)
                .map_err(|_| "failed to query process token privilege attribute")?;
        }
        Ok(val)
    }

    pub(super) fn current_process_privilege_facts() -> Result<HostCliPrivilegeFacts, &'static str> {
        let mut tok = HANDLE::default();
        unsafe {
            OpenProcessToken(GetCurrentProcess(), TOKEN_QUERY, &mut tok)
                .map_err(|_| "failed to open process token for C-04 privilege check")?;
        }
        struct HandleGuard(HANDLE);
        impl Drop for HandleGuard {
            fn drop(&mut self) {
                if !self.0.is_invalid() && !self.0.0.is_null() {
                    unsafe {
                        let _ = CloseHandle(self.0);
                    }
                }
            }
        }
        let _tok_guard = HandleGuard(tok);

        let session_id = token_dword(tok, TokenSessionId)?;
        let mut elev = TOKEN_ELEVATION::default();
        let mut elen = 0u32;
        unsafe {
            GetTokenInformation(
                tok,
                TokenElevation,
                Some((&mut elev as *mut TOKEN_ELEVATION).cast()),
                std::mem::size_of::<TOKEN_ELEVATION>() as u32,
                &mut elen,
            )
            .map_err(|_| "failed to query TokenElevation")?;
        }
        let elevation_type = token_dword(tok, TokenElevationType)? as i32;

        let mut il_len = 0u32;
        unsafe {
            let _ = GetTokenInformation(tok, TokenIntegrityLevel, None, 0, &mut il_len);
        }
        if il_len == 0 {
            return Err("failed to query TokenIntegrityLevel size");
        }
        let mut buf = vec![0u8; il_len as usize];
        unsafe {
            GetTokenInformation(
                tok,
                TokenIntegrityLevel,
                Some(buf.as_mut_ptr().cast()),
                il_len,
                &mut il_len,
            )
            .map_err(|_| "failed to query TokenIntegrityLevel")?;
        }
        if buf.len() < std::mem::size_of::<TOKEN_MANDATORY_LABEL>() {
            return Err("short TokenIntegrityLevel buffer");
        }
        let tml = unsafe { &*(buf.as_ptr() as *const TOKEN_MANDATORY_LABEL) };
        let mut p = PWSTR::null();
        unsafe {
            ConvertSidToStringSidW(tml.Label.Sid, &mut p)
                .map_err(|_| "failed to convert integrity SID")?;
        }
        let mut slen = 0usize;
        unsafe {
            while *p.0.add(slen) != 0 {
                slen += 1;
            }
        }
        let sid_str = unsafe { String::from_utf16_lossy(std::slice::from_raw_parts(p.0, slen)) };
        unsafe {
            let _ = LocalFree(Some(HLOCAL(p.0.cast())));
        }
        let integrity_rid = sid_str
            .rsplit('-')
            .next()
            .and_then(|s| s.parse::<u32>().ok())
            .ok_or("invalid integrity SID")?;

        Ok(HostCliPrivilegeFacts {
            session_id,
            elevation: elev.TokenIsElevated,
            elevation_type,
            integrity_rid,
        })
    }

    pub(super) fn check_unprivileged_session() -> Result<(), &'static str> {
        let facts = current_process_privilege_facts()?;
        check_facts(&facts)
    }
}

#[cfg(all(test, windows))]
mod tests {
    use super::win_priv::{HostCliPrivilegeFacts, check_facts, current_process_privilege_facts};
    use windows::Win32::Security::{
        TokenElevationTypeDefault, TokenElevationTypeFull, TokenElevationTypeLimited,
    };

    #[test]
    fn windows_c04_refuses_elevation_high_il_default_type_and_session0() {
        // Positive control: interactive Medium-IL UAC-filtered desktop token
        let ok = HostCliPrivilegeFacts {
            session_id: 1,
            elevation: 0,
            elevation_type: TokenElevationTypeLimited.0,
            integrity_rid: 0x2000,
        };
        assert!(check_facts(&ok).is_ok());

        // CLI-ELEV-4 (C-04): TokenElevationTypeDefault + elevation=0 + High IL (UAC off / Admin)
        let uac_off_high = HostCliPrivilegeFacts {
            session_id: 1,
            elevation: 0,
            elevation_type: TokenElevationTypeDefault.0,
            integrity_rid: 0x3000,
        };
        assert!(check_facts(&uac_off_high).is_err());

        // TokenElevationTypeFull / TokenIsElevated != 0
        let full_elev = HostCliPrivilegeFacts {
            session_id: 1,
            elevation: 1,
            elevation_type: TokenElevationTypeFull.0,
            integrity_rid: 0x3000,
        };
        assert!(check_facts(&full_elev).is_err());

        // Session 0 even at Medium IL
        let sess0 = HostCliPrivilegeFacts {
            session_id: 0,
            elevation: 0,
            elevation_type: TokenElevationTypeLimited.0,
            integrity_rid: 0x2000,
        };
        assert!(check_facts(&sess0).is_err());

        // Current process query must succeed without error
        let cur = current_process_privilege_facts().unwrap();
        assert!(cur.integrity_rid >= 0x1000);
    }
}
