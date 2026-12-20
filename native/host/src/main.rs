//! monio-host: sidecar. Usage:
//!   monio-host --runtime-dir DIR [--synthetic] [--approve none|all|App1,App2] [--grant cap,cap] [--require-challenge]
//! Providers: `--synthetic` (SIMULATED), `--helper PATH` (macOS ScreenCaptureKit helper), and on
//! Linux `--x11 [--x11-display :N] [--x11-full] [--x11-no-shm]` (real X11 window capture through
//! XComposite/XDamage/MIT-SHM; refused with a typed message when the session is not plain X11).
//!   [--window-helper PATH]  group `window`: REAL window list via swift `monio-window-helper` (with `--helper`)
//!   [--window-manage-helper PATH] group `window`: REAL window/app management via swift `monio-window-manage-helper`
//!   [--ui-tree-helper PATH] group `ui-tree`: REAL accessibility snapshots via swift `monio-ui-tree-helper`
//!   [--input-helper PATH]   group `input-control`: REAL background input via swift `monio-input-helper`
//!   [--display-helper PATH] group `display` (cargo feature `display`): REAL display screenshots via swift `monio-display-helper`
//!   [--token-fd N] [--no-parent-watch]: with --token-fd the host exits cleanly when its parent (the embedder)
//!   dies (unix, polled every 500 ms); --no-parent-watch disables that for debugging.
//!   [--exit-when-parent-dies]: the same parent watch WITHOUT a token fd (tests and wrapper scripts); default off.
//!   SIGTERM and SIGINT run the graceful shutdown (recordings finalized, locks, socket and token removed), exit 0.
//!   group `record` (cargo feature `record`): [--record-provider synthetic] [--recordings-dir ABS_DIR]
//!   [--record-max-seconds N] [--record-max-bytes N] [--record-min-free-bytes N] [--record-indicator stderr|none].
//!   [--record-helper ABS_PATH]: REAL recorder process (swift `monio-record-helper`, spawned only at `record.start`);
//!   its sources are SYNTHETIC in this build. Exclusive with `--record-provider`.
//!   These configure the group; none of them starts a recording (only the `record.start` RPC does). The `stderr`
//!   indicator is for tests and debug builds only; a release build refuses it. The group is available only with a
//!   provider, a private recordings directory and an indicator.
//!   group `trajectory` (cargo feature `trajectory`): [--trajectory-dir ABS_DIR] [--trajectory-max-turns N]
//!   [--trajectory-max-bytes N] [--trajectory-retain none|session] [--trajectory-export allow|deny (default deny)].
//!   None of them starts a trajectory (only the `trajectory.start` RPC does).
//!   groups `input-hook` / `input-inject` (cargo features, OFF by default; G14): [--input-hook-policy ABS_FILE]
//!   (JSON host-owner policy; without it both groups are `policyMissing`) [--input-hook-indicator stderr|none]
//!   (`stderr` is debug/test only, refused in release builds). None of them installs a hook or injects; only the
//!   `inputhook.start` / `inputinject.send` RPCs do. Real providers: macOS only (monio CGEventTap/CGEventPost);
//!   other OSes report `backendUnavailable` + `platformNotImplemented`. No MCP tool exists for these groups.
//! `--synthetic` uses SIMULATED providers for capture and for every compiled desktop-control group.
//! A desktop-control flag for a group this build lacks exits with an error (never ignored).
use monio_native_core::capture::SyntheticProvider;
use monio_native_host::{Approve, HostConfig};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

/// Set by the SIGTERM/SIGINT handler (async-signal-safe: one atomic store); the main loop does the real work.
static STOP_SIGNAL: AtomicBool = AtomicBool::new(false);

#[cfg(unix)]
extern "C" fn on_stop_signal(_: libc::c_int) {
    STOP_SIGNAL.store(true, Ordering::SeqCst);
}

#[cfg(unix)]
fn install_stop_handlers() {
    for sig in [libc::SIGTERM, libc::SIGINT] {
        // SAFETY: the handler only stores to an atomic.
        unsafe { libc::signal(sig, on_stop_signal as *const () as libc::sighandler_t) };
    }
}

#[cfg(windows)]
unsafe extern "system" fn on_console_ctrl(ctrl_type: u32) -> windows::Win32::Foundation::BOOL {
    use windows::Win32::System::Console::{CTRL_BREAK_EVENT, CTRL_C_EVENT, CTRL_CLOSE_EVENT};
    if matches!(
        ctrl_type,
        CTRL_C_EVENT | CTRL_BREAK_EVENT | CTRL_CLOSE_EVENT
    ) {
        STOP_SIGNAL.store(true, Ordering::SeqCst);
        return windows::Win32::Foundation::BOOL(1);
    }
    windows::Win32::Foundation::BOOL(0)
}

#[cfg(windows)]
fn install_stop_handlers() {
    use windows::Win32::System::Console::SetConsoleCtrlHandler;
    unsafe {
        let _ = SetConsoleCtrlHandler(Some(Some(on_console_ctrl)), true);
    }
}

#[cfg(all(not(unix), not(windows)))]
fn install_stop_handlers() {}

fn main() {
    install_stop_handlers();
    // Recorded first: the parent may die while the token is still being read.
    let start_ppid = monio_native_host::parent_watch::current_ppid();
    let (mut dir, mut synthetic, mut approve, mut grant) = (None, false, Approve::None, vec![]);
    let mut token_from_fd = false;
    let mut no_parent_watch = false;
    let mut exit_when_parent_dies = false;
    let mut require_challenge = false;
    let mut peer_requirement: Option<String> = None;
    let mut peer_anchor = monio_native_host::PeerAnchor::default();
    let mut peer_anchor_explicit = false;
    let mut approval_cmd: Option<String> = None;
    let mut target_approval_cmd: Option<String> = None;
    let mut allow_weak_peer = false;
    let mut helper: Option<String> = None;
    let mut helper_jpeg = false; // JPEG frames instead of PNG (much cheaper to encode and ship for live media)
    let mut helper_full = false; // full-resolution frames: readable only over the data channel
    #[cfg_attr(not(unix), allow(unused_mut))]
    let mut token: Option<String> = None;
    let mut x11 = false;
    let mut x11_display: Option<String> = None;
    let mut x11_full = false;
    let mut x11_no_shm = false;
    let mut window_helper: Option<String> = None;
    let mut window_manage_helper: Option<String> = None;
    let mut ui_tree_helper: Option<String> = None;
    let mut input_helper: Option<String> = None;
    let mut display_helper: Option<String> = None;
    let mut menu_helper: Option<String> = None;
    let mut cursor_helper: Option<String> = None;
    #[cfg_attr(
        not(feature = "annotation"),
        allow(unused_variables, unused_assignments)
    )]
    let mut annotation_helper: Option<String> = None;
    let mut auto_cursor = false;
    let mut no_auto_cursor = false;
    let mut encode_helper: Option<String> = None;
    let mut scroll_helper: Option<String> = None;
    let mut enable_obs = false;
    #[allow(unused_mut, unused_variables)]
    let mut rec = RecordFlags::default();
    #[allow(unused_mut, unused_variables)]
    let mut traj = TrajFlags::default();
    #[allow(unused_mut, unused_variables)]
    let mut hook_policy: Option<String> = None;
    #[allow(unused_mut, unused_variables)]
    let mut hook_indicator = false;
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
                    token_from_fd = true;
                }
                #[cfg(not(unix))]
                {
                    let _ = a.next();
                    let _ = &mut token_from_fd;
                    eprintln!("--token-fd is Unix only");
                    std::process::exit(2);
                }
            }
            "--no-parent-watch" => no_parent_watch = true,
            "--exit-when-parent-dies" => exit_when_parent_dies = true,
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
            "--target-approval-cmd" => {
                #[cfg(unix)]
                {
                    target_approval_cmd = a.next().filter(|c| c.starts_with('/'));
                }
                #[cfg(not(unix))]
                {
                    target_approval_cmd =
                        a.next().filter(|c| std::path::Path::new(c).is_absolute());
                }
                if target_approval_cmd.is_none() {
                    eprintln!(
                        "--target-approval-cmd needs the ABSOLUTE path of an approver program"
                    );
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
            "--peer-anchor" => {
                let raw = a.next().filter(|v| !v.is_empty()).unwrap_or_else(|| {
                    eprintln!(
                        "--peer-anchor needs one of: apple-generic|apple|root:<40 hex>|cdhash:<40 hex>|trusted|none"
                    );
                    std::process::exit(2);
                });
                match monio_native_host::PeerAnchor::parse(&raw) {
                    Ok(anchor) => {
                        peer_anchor = anchor;
                        peer_anchor_explicit = true;
                    }
                    Err(e) => {
                        eprintln!("--peer-anchor rejected: {e}");
                        std::process::exit(2);
                    }
                }
            }
            "--allow-weak-peer-requirement" => allow_weak_peer = true,
            "--helper" => helper = a.next(),
            "--x11" => x11 = true,
            "--x11-display" => {
                x11_display = a.next().filter(|d| d.starts_with(':'));
                if x11_display.is_none() {
                    eprintln!("--x11-display needs a display such as :1");
                    std::process::exit(2);
                }
            }
            "--x11-full" => x11_full = true,
            "--x11-no-shm" => x11_no_shm = true,
            "--window-helper" => {
                if !cfg!(feature = "window") {
                    eprintln!("--window-helper: group window is not compiled into this host");
                    std::process::exit(2);
                }
                window_helper = a.next();
            }
            "--window-manage-helper" => {
                if !cfg!(feature = "window") {
                    eprintln!(
                        "--window-manage-helper: group window is not compiled into this host"
                    );
                    std::process::exit(2);
                }
                window_manage_helper = a.next();
            }
            "--ui-tree-helper" => {
                if !cfg!(feature = "ui-tree") {
                    eprintln!("--ui-tree-helper: group ui-tree is not compiled into this host");
                    std::process::exit(2);
                }
                ui_tree_helper = a.next();
            }
            "--input-helper" => {
                if !cfg!(feature = "input-control") {
                    eprintln!("--input-helper: group input-control is not compiled into this host");
                    std::process::exit(2);
                }
                input_helper = a.next();
            }
            "--display-helper" => {
                if !cfg!(feature = "display") {
                    eprintln!("--display-helper: group display is not compiled into this host");
                    std::process::exit(2);
                }
                display_helper = a.next();
            }
            "--menu-helper" => {
                if !cfg!(feature = "menu") {
                    eprintln!("--menu-helper: group menu is not compiled into this host");
                    std::process::exit(2);
                }
                menu_helper = a.next();
            }
            "--cursor-helper" => {
                if !cfg!(feature = "cursor") {
                    eprintln!("--cursor-helper: group cursor is not compiled into this host");
                    std::process::exit(2);
                }
                cursor_helper = a.next();
            }
            "--annotation-helper" => {
                if !cfg!(feature = "annotation") {
                    eprintln!(
                        "--annotation-helper: group annotation is not compiled into this host"
                    );
                    std::process::exit(2);
                }
                #[allow(unused_assignments)]
                {
                    annotation_helper = a.next();
                }
            }
            "--auto-cursor" => {
                if !cfg!(feature = "cursor") {
                    eprintln!("--auto-cursor: group cursor is not compiled into this host");
                    std::process::exit(2);
                }
                auto_cursor = true;
            }
            "--no-auto-cursor" => {
                if !cfg!(feature = "cursor") {
                    eprintln!("--no-auto-cursor: group cursor is not compiled into this host");
                    std::process::exit(2);
                }
                no_auto_cursor = true;
            }
            "--encode-helper" => {
                if !cfg!(feature = "encode") {
                    eprintln!("--encode-helper: group encode is not compiled into this host");
                    std::process::exit(2);
                }
                encode_helper = a.next();
            }
            "--scroll-helper" => {
                if !cfg!(feature = "scroll-capture") {
                    eprintln!(
                        "--scroll-helper: group scroll-capture is not compiled into this host"
                    );
                    std::process::exit(2);
                }
                scroll_helper = a.next();
            }
            "--enable-obs" => {
                if !cfg!(feature = "obs") {
                    eprintln!("--enable-obs: group obs is not compiled into this host");
                    std::process::exit(2);
                }
                enable_obs = true;
            }
            "--record-provider"
            | "--record-helper"
            | "--recordings-dir"
            | "--record-max-seconds"
            | "--record-max-bytes"
            | "--record-min-free-bytes"
            | "--record-max-concurrent"
            | "--record-source"
            | "--record-indicator" => {
                if !cfg!(feature = "record") {
                    eprintln!("{x}: group record is not compiled into this host");
                    std::process::exit(2);
                }
                rec.set(&x, a.next());
            }
            "--helper-full" => helper_full = true,
            "--helper-jpeg" => helper_jpeg = true,
            "--trajectory-dir"
            | "--trajectory-max-turns"
            | "--trajectory-max-bytes"
            | "--trajectory-retain"
            | "--trajectory-export" => {
                if !cfg!(feature = "trajectory") {
                    eprintln!("{x}: group trajectory is not compiled into this host");
                    std::process::exit(2);
                }
                traj.set(&x, a.next());
            }
            "--input-hook-policy" | "--input-hook-indicator" => {
                if !cfg!(any(feature = "input-hook", feature = "input-inject")) {
                    eprintln!(
                        "{x}: groups input-hook/input-inject are not compiled into this host"
                    );
                    std::process::exit(2);
                }
                let v = a.next().filter(|v| !v.is_empty()).unwrap_or_else(|| {
                    eprintln!("{x} needs a value");
                    std::process::exit(2)
                });
                match (x.as_str(), v.as_str()) {
                    ("--input-hook-policy", _) => hook_policy = Some(v),
                    ("--input-hook-indicator", "none") => hook_indicator = false,
                    ("--input-hook-indicator", "stderr") => {
                        if !cfg!(debug_assertions) {
                            eprintln!(
                                "--input-hook-indicator stderr is for tests only and refused in a release build"
                            );
                            std::process::exit(2);
                        }
                        hook_indicator = true;
                    }
                    _ => {
                        eprintln!("{x}: expected stderr|none");
                        std::process::exit(2);
                    }
                }
            }
            "--grant" => {
                grant = a
                    .next()
                    .unwrap_or_default()
                    .split(',')
                    .filter(|s| !s.is_empty())
                    .map(String::from)
                    .collect();
                if !cfg!(debug_assertions) && grant.iter().any(|c| c == "input.control.foreground")
                {
                    eprintln!(
                        "--grant input.control.foreground is disabled in release builds pending R16-1/R16-2 foreground isolation hardening"
                    );
                    std::process::exit(2);
                }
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
    if target_approval_cmd.is_some() && !matches!(approve, Approve::None) {
        eprintln!(
            "--target-approval-cmd is mutually exclusive with --approve all and --approve <Apps>"
        );
        std::process::exit(2);
    }
    if let Some(ref c) = approval_cmd
        && let Err(e) = monio_native_host::validate_approver_path(std::path::Path::new(c))
    {
        eprintln!("--approval-cmd rejected: {e}");
        std::process::exit(2);
    }
    if let Some(ref c) = target_approval_cmd
        && let Err(e) = monio_native_host::validate_approver_path(std::path::Path::new(c))
    {
        eprintln!("--target-approval-cmd rejected: {e}");
        std::process::exit(2);
    }
    // Windows: enforce C-04 unprivileged session check before serving over the named pipe.
    #[cfg(windows)]
    if let Err(reason) = win_priv::check_unprivileged_session() {
        eprintln!("{reason}");
        std::process::exit(2);
    }
    let runtime_dir = std::path::PathBuf::from(&dir);
    // Parent watch only for an embedder-owned host (--token-fd); a launchd or hand-started host is unchanged.
    let watch_parent = (token_from_fd && !no_parent_watch) || exit_when_parent_dies;
    let provider: std::sync::Arc<dyn monio_native_core::capture::Provider> = if synthetic {
        SyntheticProvider::lab(Duration::from_millis(10))
    } else if x11 {
        x11_provider(x11_display.clone(), x11_full, x11_no_shm)
    } else if let Some(ref h) = helper {
        match monio_native_host::helper::HelperProvider::spawn_with(
            std::path::Path::new(h),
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
            "unsupported: pass --synthetic (SIMULATED), --helper <monio-capture-helper>, or --x11 (Linux)"
        );
        std::process::exit(3);
    };
    let provider_label = {
        let (n, sim) = (provider.name(), provider.is_simulated());
        format!("{n}{}", if sim { " (synthetic, simulated)" } else { "" })
    };
    if let Some(r) = &peer_requirement {
        if let Err(e) = monio_native_host::peer::validate_requirement_with_anchor(
            r,
            &peer_anchor,
            allow_weak_peer,
        ) {
            eprintln!("--peer-requirement rejected: {e}");
            std::process::exit(2);
        }
        if monio_native_host::peer::is_unpinned_apple_generic_requirement(r, &peer_anchor) {
            eprintln!(
                "warning: peer requirement uses `anchor apple generic` + `identifier` without a team/leaf/root/cdhash pin; any Apple-issued signing certificate can satisfy it"
            );
        }
    } else if peer_anchor_explicit {
        eprintln!("warning: --peer-anchor is ignored when --peer-requirement is not set");
    }
    #[allow(unused_mut)]
    let mut desktop = monio_native_host::DesktopBackends::default();
    #[cfg(feature = "window")]
    {
        use monio_native_core::window::{
            SyntheticWindowManage, SyntheticWindows, WindowManageProvider, WindowProvider,
        };
        if synthetic {
            let synth_windows = std::sync::Arc::new(SyntheticWindows::lab());
            desktop.windows = Some(synth_windows.clone() as std::sync::Arc<dyn WindowProvider>);
            desktop.window_manage = Some(std::sync::Arc::new(SyntheticWindowManage::with_windows(
                synth_windows,
            ))
                as std::sync::Arc<dyn WindowManageProvider>);
        } else {
            desktop.windows = if let Some(p) = &window_helper {
                match monio_native_host::line_helper::HelperWindows::spawn(std::path::Path::new(p))
                {
                    Ok(w) => Some(std::sync::Arc::new(w)),
                    Err(e) => {
                        eprintln!("cannot start window helper {p}: {e}");
                        std::process::exit(3);
                    }
                }
            } else {
                #[cfg(windows)]
                {
                    Some(
                        std::sync::Arc::new(monio_native_windows::desktop::Win32WindowProvider)
                            as std::sync::Arc<dyn WindowProvider>,
                    )
                }
                #[cfg(not(windows))]
                {
                    None
                }
            };
            desktop.window_manage = if let Some(p) = &window_manage_helper {
                match monio_native_host::line_helper::HelperWindowManage::spawn(
                    std::path::Path::new(p),
                ) {
                    Ok(m) => Some(std::sync::Arc::new(m)),
                    Err(e) => {
                        eprintln!("cannot start window manage helper {p}: {e}");
                        std::process::exit(3);
                    }
                }
            } else if let Some(p) = discover_sibling_helper(
                "monio-window-manage-helper",
                window_helper.as_deref().or(helper.as_deref()),
            ) {
                monio_native_host::line_helper::HelperWindowManage::spawn(&p)
                    .ok()
                    .map(|m| std::sync::Arc::new(m) as std::sync::Arc<dyn WindowManageProvider>)
            } else {
                None
            };
        }
    }
    #[cfg(feature = "ui-tree")]
    {
        use monio_native_core::uitree::{SyntheticUiTree, UiTreeProvider};
        desktop.ui = if synthetic {
            Some(std::sync::Arc::new(SyntheticUiTree::lab()) as std::sync::Arc<dyn UiTreeProvider>)
        } else if let Some(p) = &ui_tree_helper {
            match monio_native_host::line_helper::HelperUiTree::spawn(std::path::Path::new(p)) {
                Ok(u) => Some(std::sync::Arc::new(u)),
                Err(e) => {
                    eprintln!("cannot start ui-tree helper {p}: {e}");
                    std::process::exit(3);
                }
            }
        } else {
            None
        };
    }
    #[cfg(feature = "input-control")]
    {
        use monio_native_core::input::{InputProvider, SyntheticInput};
        desktop.input = if synthetic {
            Some(std::sync::Arc::new(SyntheticInput::lab()) as std::sync::Arc<dyn InputProvider>)
        } else if let Some(p) = &input_helper {
            match monio_native_host::line_helper::HelperInput::spawn(std::path::Path::new(p)) {
                Ok(i) => Some(std::sync::Arc::new(i)),
                Err(e) => {
                    eprintln!("cannot start input helper {p}: {e}");
                    std::process::exit(3);
                }
            }
        } else {
            #[cfg(windows)]
            {
                Some(
                    std::sync::Arc::new(monio_native_windows::desktop::Win32InputProvider)
                        as std::sync::Arc<dyn InputProvider>,
                )
            }
            #[cfg(not(windows))]
            {
                None
            }
        };
    }
    #[cfg(feature = "display")]
    {
        use monio_native_core::display::{DisplayProvider, SyntheticDisplays};
        desktop.display = if synthetic {
            Some(std::sync::Arc::new(SyntheticDisplays::lab())
                as std::sync::Arc<dyn DisplayProvider>)
        } else if let Some(p) = &display_helper {
            match monio_native_host::line_helper::HelperDisplay::spawn_v2(std::path::Path::new(p)) {
                Ok(d) => Some(std::sync::Arc::new(d)),
                Err(e) => {
                    eprintln!("cannot start display helper {p}: {e}");
                    std::process::exit(3);
                }
            }
        } else {
            #[cfg(all(target_os = "linux", feature = "x11"))]
            {
                monio_native_linux::x11::X11DisplayProvider::connect(
                    monio_native_linux::x11::X11DisplayOptions {
                        display: x11_display.clone(),
                        use_shm: !x11_no_shm,
                    },
                )
                .ok()
                .map(|d| std::sync::Arc::new(d) as std::sync::Arc<dyn DisplayProvider>)
            }
            #[cfg(windows)]
            {
                Some(
                    std::sync::Arc::new(monio_native_windows::desktop::Win32DisplayProvider)
                        as std::sync::Arc<dyn DisplayProvider>,
                )
            }
            #[cfg(all(not(all(target_os = "linux", feature = "x11")), not(windows)))]
            {
                None
            }
        };
    }
    #[cfg(feature = "record")]
    {
        desktop.record = Some(rec.into_config());
    }
    #[cfg(feature = "trajectory")]
    {
        desktop.trajectory = Some(traj.into_config());
    }
    #[cfg(not(any(feature = "input-hook", feature = "input-inject")))]
    let _ = (hook_policy, hook_indicator);
    #[cfg(any(feature = "input-hook", feature = "input-inject"))]
    {
        desktop.input_hook = Some(input_hook_config(
            synthetic,
            hook_policy.as_deref(),
            hook_indicator,
        ));
    }
    #[cfg(feature = "menu")]
    {
        use monio_native_core::menu::{MenuProvider, SyntheticMenu};
        desktop.menu = if let Some(p) = &menu_helper {
            if !std::path::Path::new(p).is_file() {
                eprintln!("cannot find menu helper {p}");
                std::process::exit(3);
            }
            Some(
                std::sync::Arc::new(monio_native_host::menu::HelperMenu::new(p))
                    as std::sync::Arc<dyn MenuProvider>,
            )
        } else if synthetic {
            Some(std::sync::Arc::new(SyntheticMenu::lab()) as std::sync::Arc<dyn MenuProvider>)
        } else {
            None
        };
    }
    #[cfg(feature = "cursor")]
    {
        use monio_native_core::cursor::{CursorProvider, SyntheticCursor};
        if synthetic {
            desktop.cursor =
                Some(std::sync::Arc::new(SyntheticCursor::new())
                    as std::sync::Arc<dyn CursorProvider>);
            desktop.auto_cursor = auto_cursor && !no_auto_cursor;
        } else if let Some(p) = &cursor_helper {
            if !std::path::Path::new(p).is_file() {
                eprintln!("cannot find cursor helper {p}");
                std::process::exit(3);
            }
            desktop.cursor = Some(
                std::sync::Arc::new(monio_native_host::cursor::HelperCursor::new(p))
                    as std::sync::Arc<dyn CursorProvider>,
            );
            desktop.auto_cursor = !no_auto_cursor;
        } else if let Some(p) =
            discover_sibling_helper("monio-cursor-helper", input_helper.as_deref())
        {
            desktop.cursor = Some(
                std::sync::Arc::new(monio_native_host::cursor::HelperCursor::new(p))
                    as std::sync::Arc<dyn CursorProvider>,
            );
            desktop.auto_cursor = !no_auto_cursor;
        } else {
            desktop.cursor = None;
            desktop.auto_cursor = false;
        }
    }
    #[cfg(feature = "annotation")]
    {
        use monio_native_core::annotation::{AnnotationProvider, SyntheticAnnotation};
        if let Some(p) = &annotation_helper {
            if !std::path::Path::new(p).is_file() {
                eprintln!("cannot find annotation helper {p}");
                std::process::exit(3);
            }
            desktop.annotation = Some(std::sync::Arc::new(
                monio_native_host::annotation::HelperAnnotation::new(p),
            ) as std::sync::Arc<dyn AnnotationProvider>);
        } else if synthetic {
            desktop.annotation = Some(std::sync::Arc::new(SyntheticAnnotation::new())
                as std::sync::Arc<dyn AnnotationProvider>);
        } else {
            #[cfg(all(target_os = "linux", feature = "x11"))]
            {
                desktop.annotation =
                    monio_native_linux::x11::X11AnnotationProvider::connect(x11_display.clone())
                        .ok()
                        .map(|a| std::sync::Arc::new(a) as std::sync::Arc<dyn AnnotationProvider>);
            }
            #[cfg(windows)]
            {
                desktop.annotation = Some(std::sync::Arc::new(
                    monio_native_windows::annotation::Win32AnnotationProvider::new(),
                )
                    as std::sync::Arc<dyn AnnotationProvider>);
            }
            #[cfg(all(not(windows), not(all(target_os = "linux", feature = "x11"))))]
            {
                desktop.annotation = discover_sibling_helper(
                    "monio-cursor-helper",
                    cursor_helper.as_deref().or(input_helper.as_deref()),
                )
                .map(|p| {
                    std::sync::Arc::new(monio_native_host::annotation::HelperAnnotation::new(p))
                        as std::sync::Arc<dyn AnnotationProvider>
                });
            }
        }
    }
    #[cfg(feature = "encode")]
    {
        use monio_native_core::encode::{EncoderProvider, SyntheticEncoder};
        desktop.encode = if let Some(p) = &encode_helper {
            if !std::path::Path::new(p).is_file() {
                eprintln!("cannot find encode helper {p}");
                std::process::exit(3);
            }
            Some(
                std::sync::Arc::new(monio_native_host::encode::HelperEncoder::new(p))
                    as std::sync::Arc<dyn EncoderProvider>,
            )
        } else if synthetic {
            Some(std::sync::Arc::new(SyntheticEncoder::new()) as std::sync::Arc<dyn EncoderProvider>)
        } else {
            None
        };
    }
    #[cfg(feature = "scroll-capture")]
    {
        use monio_native_core::scroll_capture::{ScrollCaptureProvider, SyntheticScrollCapture};
        desktop.scroll_capture = if synthetic {
            Some(
                std::sync::Arc::new(SyntheticScrollCapture::with_dimensions(100, 320, 160))
                    as std::sync::Arc<dyn ScrollCaptureProvider>,
            )
        } else if let Some(p) = &scroll_helper {
            if !std::path::Path::new(p).is_file() {
                eprintln!("cannot find scroll helper {p}");
                std::process::exit(3);
            }
            Some(
                std::sync::Arc::new(monio_native_host::scroll_capture::HelperScrollCapture::new(
                    p,
                )) as std::sync::Arc<dyn ScrollCaptureProvider>,
            )
        } else if let Some(p) = discover_sibling_helper("monio-scroll-helper", helper.as_deref()) {
            Some(
                std::sync::Arc::new(monio_native_host::scroll_capture::HelperScrollCapture::new(
                    p,
                )) as std::sync::Arc<dyn ScrollCaptureProvider>,
            )
        } else {
            None
        };
    }
    #[cfg(feature = "obs")]
    {
        desktop.obs_enabled = synthetic || enable_obs;
    }
    let _ = (
        &x11_display,
        x11_no_shm,
        &window_helper,
        &window_manage_helper,
        &ui_tree_helper,
        &input_helper,
        &display_helper,
        &menu_helper,
        &cursor_helper,
        auto_cursor,
        no_auto_cursor,
        &encode_helper,
        &scroll_helper,
        enable_obs,
    );
    let mut host_opts = monio_native_host::HostOptions::default();
    host_opts.peer_anchor = peer_anchor;
    match monio_native_host::start_with_backends_and_options(
        HostConfig {
            runtime_dir: runtime_dir.clone(),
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
            target_policy: target_approval_cmd.map(|c| {
                monio_native_host::approval::target_command_policy(
                    c.into(),
                    std::time::Duration::from_secs(60),
                )
            }),
            require_challenge,
            peer_requirement,
        },
        provider,
        desktop,
        host_opts,
    ) {
        Ok(h) => {
            // Credentials live in a 0600 file, never argv/env/logs.
            eprintln!(
                "monio-host ready socket={} provider={}",
                h.socket.display(),
                provider_label
            );
            let (tx, rx) = std::sync::mpsc::channel();
            if watch_parent {
                monio_native_host::parent_watch::spawn(start_ppid, tx.clone());
            }
            // Wait for the embedder to die (watcher sends once) or for SIGTERM/SIGINT.
            let why = loop {
                if STOP_SIGNAL.load(Ordering::SeqCst) {
                    break "signal";
                }
                if rx.try_recv().is_ok() {
                    break "parent";
                }
                std::thread::sleep(Duration::from_millis(25));
            };
            eprintln!("monio-host: {why} received; shutting down");
            // A second signal only re-sets the flag. A shutdown that cannot finish must still end the process.
            std::thread::spawn(|| {
                std::thread::sleep(Duration::from_millis(2500));
                eprintln!("monio-host: shutdown timed out; exiting");
                std::process::exit(1);
            });
            // Same path as a normal stop: recordings finalized, socket and token removed while we hold the lock.
            h.shutdown();
            let _ = std::fs::remove_file(runtime_dir.join("host.lock"));
            let _ = std::fs::remove_dir(&runtime_dir); // only if empty: never deletes an embedder's files
            std::process::exit(0);
        }
        Err(e) => {
            eprintln!("start failed: {e}");
            std::process::exit(1);
        }
    }
}

/// The X11 provider, or exit 3 with the typed refusal.
#[cfg(all(target_os = "linux", feature = "x11"))]
fn x11_provider(
    display: Option<String>,
    full: bool,
    no_shm: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    use monio_native_linux::x11::{X11Options, X11Provider};
    match X11Provider::connect(X11Options {
        display,
        full,
        use_shm: !no_shm,
        ..Default::default()
    }) {
        Ok(p) => std::sync::Arc::new(p),
        Err(r) => {
            eprintln!("unsupported: {r}");
            std::process::exit(3);
        }
    }
}

#[cfg(all(target_os = "linux", not(feature = "x11")))]
fn x11_provider(
    _: Option<String>,
    _: bool,
    _: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    eprintln!("unsupported: NOT_COMPILED_IN: this monio-host was built without the `x11` feature");
    std::process::exit(3);
}

#[cfg(not(target_os = "linux"))]
fn x11_provider(
    _: Option<String>,
    _: bool,
    _: bool,
) -> std::sync::Arc<dyn monio_native_core::capture::Provider> {
    eprintln!("unsupported: UNSUPPORTED_ON_PLATFORM: --x11 exists only on Linux");
    std::process::exit(3);
}

#[cfg(any(
    feature = "window",
    feature = "cursor",
    feature = "annotation",
    feature = "record",
    feature = "scroll-capture"
))]
fn discover_sibling_helper(name: &str, hint_helper: Option<&str>) -> Option<std::path::PathBuf> {
    let mut candidates = Vec::new();
    if let Some(p) = hint_helper
        && let Some(dir) = std::path::Path::new(p).parent()
    {
        candidates.push(dir.join(name));
    }
    if let Ok(exe) = std::env::current_exe()
        && let Some(dir) = exe.parent()
    {
        candidates.push(dir.join(name));
        candidates.push(dir.join(format!("../Helpers/{name}")));
    }
    candidates.into_iter().find(|p| is_executable_file(p))
}

#[cfg(any(
    feature = "window",
    feature = "cursor",
    feature = "annotation",
    feature = "record",
    feature = "scroll-capture"
))]
fn is_executable_file(path: &std::path::Path) -> bool {
    #[cfg(unix)]
    {
        if !path.is_file() {
            return false;
        }
        use std::os::unix::fs::PermissionsExt;
        std::fs::metadata(path)
            .map(|m| (m.permissions().mode() & 0o111) != 0)
            .unwrap_or(false)
    }
    #[cfg(not(unix))]
    {
        path.is_file()
    }
}

/// Group `record` flags. Parsing refuses anything ambiguous (exit 2) instead of guessing.
#[derive(Default)]
#[cfg_attr(not(feature = "record"), allow(dead_code))]
struct RecordFlags {
    provider: Option<String>,
    helper: Option<String>,
    source: Option<String>,
    dir: Option<String>,
    max_seconds: Option<u64>,
    max_bytes: Option<u64>,
    min_free: Option<u64>,
    max_concurrent: Option<u32>,
    indicator: Option<String>,
}

#[cfg_attr(not(feature = "record"), allow(dead_code))]
impl RecordFlags {
    fn set(&mut self, flag: &str, v: Option<String>) {
        let Some(v) = v.filter(|v| !v.is_empty()) else {
            eprintln!("{flag} needs a value");
            std::process::exit(2);
        };
        let num = |v: &str| -> u64 {
            // Zero would mean "no limit" to a provider: refused.
            match v.parse::<u64>() {
                Ok(n) if n > 0 => n,
                _ => {
                    eprintln!("{flag} needs a positive integer");
                    std::process::exit(2);
                }
            }
        };
        match flag {
            "--record-provider" if v == "synthetic" || v == "real" => self.provider = Some(v),
            "--record-provider" => {
                eprintln!("--record-provider: expected `synthetic` or `real`");
                std::process::exit(2);
            }
            "--record-source"
                if matches!(v.as_str(), "synthetic" | "screen" | "window" | "auto") =>
            {
                self.source = Some(v)
            }
            "--record-source" => {
                eprintln!("--record-source: expected synthetic|screen|window|auto");
                std::process::exit(2);
            }
            "--record-max-concurrent" => {
                let n = num(&v);
                if !(1..=2).contains(&n) {
                    eprintln!("--record-max-concurrent must be 1 or 2");
                    std::process::exit(2);
                }
                self.max_concurrent = Some(n as u32);
            }
            "--record-helper" if v.starts_with('/') => self.helper = Some(v),
            "--record-helper" => {
                eprintln!("--record-helper needs the ABSOLUTE path of monio-record-helper");
                std::process::exit(2);
            }
            "--recordings-dir" if v.starts_with('/') => self.dir = Some(v),
            "--recordings-dir" => {
                eprintln!("--recordings-dir needs an ABSOLUTE path");
                std::process::exit(2);
            }
            "--record-max-seconds" => self.max_seconds = Some(num(&v)),
            "--record-max-bytes" => self.max_bytes = Some(num(&v)),
            "--record-min-free-bytes" => self.min_free = Some(num(&v)),
            "--record-indicator" if v == "none" => self.indicator = None,
            "--record-indicator" if v == "stderr" => {
                if !cfg!(debug_assertions) {
                    eprintln!(
                        "--record-indicator stderr is for tests only and refused in a release build"
                    );
                    std::process::exit(2);
                }
                self.indicator = Some(v);
            }
            _ => {
                eprintln!("{flag}: expected stderr|none");
                std::process::exit(2);
            }
        }
    }

    #[cfg(feature = "record")]
    fn into_config(self) -> monio_native_host::RecordConfig {
        use monio_native_core::record::{
            IndicatorHook, RecordLimits, SyntheticRecorder, SystemClock,
        };
        use std::sync::{Arc, Mutex};
        let mut limits = RecordLimits::default();
        if let Some(n) = self.max_seconds {
            limits.max_duration_s = n;
        }
        if let Some(n) = self.max_bytes {
            limits.max_bytes = n;
        }
        if let Some(n) = self.min_free {
            limits.min_free_bytes = n;
        }
        if let Some(n) = self.max_concurrent {
            limits.max_concurrent = n;
        }
        let clock = Arc::new(SystemClock);
        let synthetic_mode = self.provider.as_deref() == Some("synthetic");
        let real_mode = self.provider.as_deref() == Some("real");
        if synthetic_mode && self.helper.is_some() {
            eprintln!("--record-helper and --record-provider synthetic are exclusive");
            std::process::exit(2);
        }
        let resolved_helper = self.helper.clone().or_else(|| {
            real_mode.then(|| {
                discover_sibling_helper("monio-record-helper", None)
                    .map(|p| p.to_string_lossy().into_owned())
                    .unwrap_or_else(|| {
                        eprintln!(
                            "--record-provider real requested but monio-record-helper not found"
                        );
                        std::process::exit(3);
                    })
            })
        });
        if let Some(h) = &resolved_helper
            && !std::path::Path::new(h).is_file()
        {
            eprintln!("cannot find record helper {h}");
            std::process::exit(3);
        }
        let use_v2_worker = real_mode || limits.max_concurrent > 1;
        let source_name = self.source.clone().unwrap_or_else(|| {
            if real_mode {
                "auto".into()
            } else {
                "synthetic".into()
            }
        });
        let (provider, backend, provider_name, simulated) = if let Some(h) = resolved_helper {
            if use_v2_worker {
                let is_sim = source_name == "synthetic";
                let wb = Arc::new(
                    monio_native_host::record_helper::WorkerRecordBackend::new(
                        h,
                        limits.max_concurrent,
                    )
                    .with_source(source_name),
                );
                (
                    None,
                    Some(wb as Arc<dyn monio_native_core::record::ConcurrentRecordBackend>),
                    if is_sim {
                        "helper-v2-synthetic"
                    } else {
                        "screencapturekit"
                    },
                    is_sim,
                )
            } else {
                (
                    Some(
                        Arc::new(Mutex::new(monio_native_host::HelperRecorder::new(h)))
                            as monio_native_host::SharedRecorder,
                    ),
                    None,
                    "helper-synthetic",
                    true,
                )
            }
        } else if synthetic_mode {
            (
                Some(Arc::new(Mutex::new(SyntheticRecorder::new(clock.clone())))
                    as monio_native_host::SharedRecorder),
                None,
                "synthetic",
                true,
            )
        } else {
            (None, None, "none", false)
        };
        monio_native_host::RecordConfig {
            dir: self.dir.map(std::path::PathBuf::from),
            limits,
            indicator: self.indicator.map(|_| {
                Arc::new(|e| eprintln!("monio-host record-indicator {e:?}")) as IndicatorHook
            }),
            detailed_indicator: None,
            provider,
            backend,
            provider_name,
            simulated,
            clock,
        }
    }
}

/// Group `trajectory` flags. Parsing refuses anything ambiguous (exit 2) instead of guessing.
#[derive(Default)]
#[cfg_attr(not(feature = "trajectory"), allow(dead_code))]
struct TrajFlags {
    dir: Option<String>,
    max_turns: Option<u64>,
    max_bytes: Option<u64>,
    retain_none: bool,
    export_allow: bool,
}

#[cfg_attr(not(feature = "trajectory"), allow(dead_code))]
impl TrajFlags {
    fn set(&mut self, flag: &str, v: Option<String>) {
        let Some(v) = v.filter(|v| !v.is_empty()) else {
            eprintln!("{flag} needs a value");
            std::process::exit(2);
        };
        let num = |v: &str| -> u64 {
            match v.parse::<u64>() {
                Ok(n) if n > 0 => n,
                _ => {
                    eprintln!("{flag} needs a positive integer");
                    std::process::exit(2);
                }
            }
        };
        match (flag, v.as_str()) {
            ("--trajectory-dir", d) if d.starts_with('/') => self.dir = Some(v),
            ("--trajectory-dir", _) => {
                eprintln!("--trajectory-dir needs an ABSOLUTE path");
                std::process::exit(2);
            }
            ("--trajectory-max-turns", n) => self.max_turns = Some(num(n)),
            ("--trajectory-max-bytes", n) => {
                let n = num(n);
                // Same floor as core `trajectory::STUB_RESERVE` (that module is absent without the feature).
                if n <= 1024 {
                    eprintln!("--trajectory-max-bytes must exceed 1024");
                    std::process::exit(2);
                }
                self.max_bytes = Some(n)
            }
            ("--trajectory-retain", "none") => self.retain_none = true,
            ("--trajectory-retain", "session") => self.retain_none = false,
            ("--trajectory-export", "allow") => self.export_allow = true,
            ("--trajectory-export", "deny") => self.export_allow = false,
            _ => {
                eprintln!("{flag}: unexpected value (retain: none|session, export: allow|deny)");
                std::process::exit(2);
            }
        }
    }

    #[cfg(feature = "trajectory")]
    fn into_config(self) -> monio_native_host::TrajectoryConfig {
        use monio_native_core::trajectory::Limits;
        let mut limits = Limits::default();
        if let Some(n) = self.max_turns {
            limits.max_turns = n;
        }
        if let Some(n) = self.max_bytes {
            limits.max_bytes = n;
        }
        monio_native_host::TrajectoryConfig {
            dir: self.dir.map(std::path::PathBuf::from),
            limits,
            retain: if self.retain_none {
                monio_native_host::Retain::None
            } else {
                monio_native_host::Retain::Session
            },
            // The CLI host's consent hook is the operator's flag; an embedder installs its own (default deny).
            export_policy: self.export_allow.then(|| {
                std::sync::Arc::new(|_: &monio_native_host::ExportRequest| true)
                    as monio_native_host::ExportPolicy
            }),
        }
    }
}

/// Groups `input-hook` / `input-inject`: policy (an invalid or insecure file is a launch error, exit 2), providers
/// (SIMULATED with `--synthetic`, REAL on macOS, `platformNotImplemented` elsewhere) and the indicator.
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
fn input_hook_config(
    synthetic: bool,
    policy: Option<&str>,
    indicator: bool,
) -> monio_native_host::InputHookConfig {
    use monio_native_core::inputhook::{
        InputHookProvider, InputInjectProvider, SyntheticInputHook, SyntheticInputInject,
        UnimplementedPlatform,
    };
    use std::sync::Arc;
    let policy =
        policy.map(
            |p| match monio_native_host::input_hook::load_policy(std::path::Path::new(p)) {
                Ok(p) => Arc::new(p),
                Err(e) => {
                    eprintln!("--input-hook-policy rejected: {e}");
                    std::process::exit(2);
                }
            },
        );
    // Each provider is constructed only when its own feature is on, so a single-group build links only that
    // group's OS code (e.g. an inject-only build has no CGEventTap code).
    let synth_hook = synthetic.then(|| Arc::new(SyntheticInputHook::lab()));
    #[allow(unused_variables)]
    let real = !synthetic;
    #[cfg(feature = "input-hook")]
    let hook: Option<Arc<dyn InputHookProvider>> = Some(match &synth_hook {
        Some(h) => h.clone(),
        #[cfg(target_os = "macos")]
        None => Arc::new(monio_native_host::input_hook::mac::MacInputHook::default()),
        #[cfg(not(target_os = "macos"))]
        None => Arc::new(UnimplementedPlatform),
    });
    #[cfg(not(feature = "input-hook"))]
    let hook: Option<Arc<dyn InputHookProvider>> = None;
    #[cfg(feature = "input-inject")]
    let inject: Option<Arc<dyn InputInjectProvider>> = Some(if real {
        #[cfg(target_os = "macos")]
        {
            Arc::new(monio_native_host::input_hook::mac::MacInputInject)
        }
        #[cfg(not(target_os = "macos"))]
        {
            Arc::new(UnimplementedPlatform)
        }
    } else {
        // Linked to the SIMULATED hook only when that group is compiled in.
        Arc::new(SyntheticInputInject::new(
            synth_hook.clone().filter(|_| cfg!(feature = "input-hook")),
        ))
    });
    #[cfg(not(feature = "input-inject"))]
    let inject: Option<Arc<dyn InputInjectProvider>> = None;
    let _ = (
        &synth_hook,
        UnimplementedPlatform,
        &SyntheticInputInject::new,
    );
    monio_native_host::InputHookConfig {
        policy,
        hook,
        inject,
        indicator: indicator.then(|| {
            Arc::new(monio_native_host::StderrIndicator)
                as Arc<dyn monio_native_host::HookIndicator>
        }),
        clock: Arc::new(monio_native_core::inputhook::SystemHookClock),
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
