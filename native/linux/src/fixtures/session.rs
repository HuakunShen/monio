//! `require_private_session()`: the check every fixture binary and the test window manager runs
//! before it connects to any X server (review 10 R-01 item 5, review 31 D1). A failed check exits
//! with status 77, and the test then reports BLOCKED, never PASS.
//!
//! The harness (LS-B) gives its children `XAUTHORITY`, `HOME`, `XDG_RUNTIME_DIR` and
//! `DBUS_SESSION_BUS_ADDRESS` inside its private directory, and writes the start marker
//! `session.ok` there. The check reads only those variables. It never falls back to a default
//! display: `DISPLAY` must be exactly `:N` with N in 600 to 699, and the `x11rb` connection gets that
//! validated string, not the raw environment value.
//!
//! Process uid: `/proc/self` is owned by the process's effective uid, so its owner is what the
//! directory must match.

use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// Exit status of a refused fixture.
pub const EXIT_REFUSED: u8 = 77;
/// Start marker that the harness writes into its private directory.
pub const START_MARKER: &str = "session.ok";
/// The display numbers the harness reserves for itself.
pub const DISPLAY_MIN: u16 = 600;
pub const DISPLAY_MAX: u16 = 699;

/// What the check accepted: the validated display string and the private directory.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PrivateSession {
    pub display: String,
    pub dir: PathBuf,
}

/// Parse `DISPLAY` strictly: `:N`, digits only, N in the reserved range. Paths, screen suffixes
/// (`:600.0`), signs, spaces and the owner's display are all refused.
pub fn parse_display(value: &str) -> Result<u16, String> {
    let digits = value
        .strip_prefix(':')
        .ok_or_else(|| format!("DISPLAY must be :N, got {value:?}"))?;
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(format!(
            "DISPLAY must be :N with digits only, got {value:?}"
        ));
    }
    let n: u16 = digits
        .parse()
        .map_err(|_| format!("DISPLAY number out of range: {value:?}"))?;
    if !(DISPLAY_MIN..=DISPLAY_MAX).contains(&n) {
        return Err(format!(
            "DISPLAY :{n} is outside {DISPLAY_MIN}-{DISPLAY_MAX}"
        ));
    }
    Ok(n)
}

/// Owner uid of the running process, read from `/proc/self`.
pub fn process_uid() -> Result<u32, String> {
    fs::metadata("/proc/self")
        .map(|m| m.uid())
        .map_err(|e| format!("cannot read process owner: {e}"))
}

/// Check the directory: a real directory (not a symlink), mode 0700, owned by `uid`.
fn check_dir(dir: &Path, uid: u32) -> Result<(), String> {
    let meta = fs::symlink_metadata(dir).map_err(|e| format!("private dir {dir:?}: {e}"))?;
    if !meta.is_dir() {
        return Err(format!("private dir {dir:?} is not a real directory"));
    }
    if meta.mode() & 0o777 != 0o700 {
        return Err(format!("private dir {dir:?} mode is not 0700"));
    }
    if meta.uid() != uid {
        return Err(format!(
            "private dir {dir:?} is not owned by the process uid"
        ));
    }
    Ok(())
}

/// Check the start marker: a regular file, not a symlink.
fn check_marker(dir: &Path) -> Result<(), String> {
    let path = dir.join(START_MARKER);
    let meta = fs::symlink_metadata(&path).map_err(|e| format!("start marker {path:?}: {e}"))?;
    if !meta.is_file() {
        return Err(format!("start marker {path:?} is not a regular file"));
    }
    Ok(())
}

/// Check the whole session. `env` reads one variable (so tests can pass a fake environment), and
/// `uid` is the expected owner of the private directory.
pub fn check_with(
    env: &dyn Fn(&str) -> Option<OsString>,
    uid: u32,
) -> Result<PrivateSession, String> {
    let display_raw = env("DISPLAY").ok_or("DISPLAY is not set")?;
    let display_str = display_raw.to_str().ok_or("DISPLAY is not valid UTF-8")?;
    let number = parse_display(display_str)?;

    let xauth = env("XAUTHORITY").ok_or("XAUTHORITY is not set")?;
    let xauth = PathBuf::from(xauth);
    if !xauth.is_absolute() {
        return Err("XAUTHORITY must be an absolute path".into());
    }
    let dir = xauth
        .parent()
        .ok_or("XAUTHORITY has no parent directory")?
        .to_path_buf();

    check_dir(&dir, uid)?;
    check_marker(&dir)?;

    let home = env("HOME").ok_or("HOME is not set")?;
    if !Path::new(&home).starts_with(&dir) {
        return Err("HOME is not inside the private directory".into());
    }
    let runtime = env("XDG_RUNTIME_DIR").ok_or("XDG_RUNTIME_DIR is not set")?;
    if !Path::new(&runtime).starts_with(&dir) {
        return Err("XDG_RUNTIME_DIR is not inside the private directory".into());
    }
    if let Some(bus) = env("DBUS_SESSION_BUS_ADDRESS") {
        let bus = bus.to_str().ok_or("D-Bus address is not valid UTF-8")?;
        let path = bus
            .strip_prefix("unix:path=")
            .ok_or("D-Bus address must be unix:path= inside the private directory")?;
        if !Path::new(path).starts_with(&dir) {
            return Err("D-Bus address is outside the private directory".into());
        }
    }

    Ok(PrivateSession {
        display: format!(":{number}"),
        dir,
    })
}

/// The check on the real environment. Every fixture binary calls this before `connect`.
pub fn require_private_session() -> Result<PrivateSession, String> {
    let uid = process_uid()?;
    check_with(&|name| std::env::var_os(name), uid)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashMap;
    use std::os::unix::fs::PermissionsExt;

    /// A private directory in the test temp dir (TMPDIR, on Data2 for this task), removed on drop.
    struct TempSession {
        root: PathBuf,
    }

    impl TempSession {
        fn new(tag: &str) -> Self {
            let root = std::env::temp_dir()
                .join(format!("monio-lsd-session-{}-{tag}", std::process::id()));
            let _ = fs::remove_dir_all(&root);
            fs::create_dir_all(&root).unwrap();
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            fs::write(root.join(START_MARKER), b"").unwrap();
            fs::create_dir_all(root.join("home")).unwrap();
            fs::create_dir_all(root.join("rt")).unwrap();
            fs::write(root.join("xauth"), b"").unwrap();
            Self { root }
        }

        fn env(&self) -> HashMap<String, OsString> {
            let mut m = HashMap::new();
            m.insert("DISPLAY".into(), ":600".into());
            m.insert("XAUTHORITY".into(), self.root.join("xauth").into());
            m.insert("HOME".into(), self.root.join("home").into());
            m.insert("XDG_RUNTIME_DIR".into(), self.root.join("rt").into());
            m.insert(
                "DBUS_SESSION_BUS_ADDRESS".into(),
                format!("unix:path={}/rt/bus", self.root.display()).into(),
            );
            m
        }
    }

    impl Drop for TempSession {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.root);
        }
    }

    fn check(map: &HashMap<String, OsString>, uid: u32) -> Result<PrivateSession, String> {
        check_with(&|name| map.get(name).cloned(), uid)
    }

    fn uid() -> u32 {
        process_uid().unwrap()
    }

    #[test]
    fn a_complete_private_session_is_accepted() {
        let s = TempSession::new("ok");
        let got = check(&s.env(), uid()).unwrap();
        assert_eq!(got.display, ":600");
        assert_eq!(got.dir, s.root);
    }

    #[test]
    fn display_must_be_plain_colon_n_in_range() {
        for ok in [":600", ":650", ":699"] {
            assert!(parse_display(ok).is_ok(), "{ok}");
        }
        for bad in [
            "",
            ":",
            ":0",
            ":599",
            ":700",
            ":600.0",
            ":+601",
            ":60 1",
            ":6x",
            "/tmp/.X11-unix/X0",
            "/some/dir/socket",
            "600",
            "unix:/tmp/x",
            ":-1",
            ":99999999999",
        ] {
            assert!(parse_display(bad).is_err(), "{bad:?} must be refused");
        }
    }

    #[test]
    fn a_display_path_is_refused_even_with_a_valid_session() {
        // Review 31 D1: DISPLAY as a path must never reach x11rb's fallback to the owner's display.
        let s = TempSession::new("path");
        let mut env = s.env();
        env.insert("DISPLAY".into(), s.root.join("sock").into());
        assert!(check(&env, uid()).is_err());
    }

    #[test]
    fn the_owners_display_is_refused() {
        let s = TempSession::new("zero");
        let mut env = s.env();
        env.insert("DISPLAY".into(), ":0".into());
        assert!(check(&env, uid()).is_err());
    }

    #[test]
    fn missing_variables_are_refused() {
        let s = TempSession::new("missing");
        for name in ["DISPLAY", "XAUTHORITY", "HOME", "XDG_RUNTIME_DIR"] {
            let mut env = s.env();
            env.remove(name);
            assert!(check(&env, uid()).is_err(), "{name} missing must refuse");
        }
    }

    #[test]
    fn relative_xauthority_is_refused() {
        let s = TempSession::new("rel");
        let mut env = s.env();
        env.insert("XAUTHORITY".into(), "xauth".into());
        assert!(check(&env, uid()).is_err());
    }

    #[test]
    fn a_directory_that_is_not_0700_is_refused() {
        let s = TempSession::new("mode");
        fs::set_permissions(&s.root, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(check(&s.env(), uid()).is_err());
    }

    #[test]
    fn a_directory_owned_by_another_uid_is_refused() {
        let s = TempSession::new("owner");
        assert!(check(&s.env(), uid().wrapping_add(1)).is_err());
    }

    #[test]
    fn a_missing_start_marker_is_refused() {
        let s = TempSession::new("nomarker");
        fs::remove_file(s.root.join(START_MARKER)).unwrap();
        assert!(check(&s.env(), uid()).is_err());
    }

    #[test]
    fn a_symlinked_start_marker_is_refused() {
        let s = TempSession::new("symmarker");
        let target = s.root.join("elsewhere");
        fs::write(&target, b"").unwrap();
        fs::remove_file(s.root.join(START_MARKER)).unwrap();
        std::os::unix::fs::symlink(&target, s.root.join(START_MARKER)).unwrap();
        assert!(check(&s.env(), uid()).is_err());
    }

    #[test]
    fn a_home_or_runtime_dir_outside_the_session_is_refused() {
        let s = TempSession::new("outside");
        let mut env = s.env();
        env.insert("HOME".into(), "/home/someone".into());
        assert!(check(&env, uid()).is_err());
        let mut env = s.env();
        env.insert("XDG_RUNTIME_DIR".into(), "/run/user/1000".into());
        assert!(check(&env, uid()).is_err());
    }

    #[test]
    fn a_d_bus_address_outside_the_session_is_refused() {
        let s = TempSession::new("bus");
        let mut env = s.env();
        env.insert(
            "DBUS_SESSION_BUS_ADDRESS".into(),
            "unix:path=/run/user/1000/bus".into(),
        );
        assert!(check(&env, uid()).is_err());
        let mut env = s.env();
        env.insert(
            "DBUS_SESSION_BUS_ADDRESS".into(),
            "tcp:host=127.0.0.1".into(),
        );
        assert!(check(&env, uid()).is_err());
        let mut env = s.env();
        env.remove("DBUS_SESSION_BUS_ADDRESS");
        assert!(
            check(&env, uid()).is_ok(),
            "no bus is allowed: fixtures do not use it"
        );
    }
}
