//! Host lifecycle for one `monio-host` child process: start, restart, stop, crash detection.
//! std only. The child is a real process; which provider it serves depends on `args`
//! (`--synthetic` is the SIMULATED provider).
//!
//! On Unix (P2-6 / F9 / N4 / N8), `HostHandle` passes a fresh random token to `monio-host` over an
//! inherited socketpair fd (`--token-fd <fd>=10+ --require-challenge`), so NO `host.token` file is
//! written and `parent_watch` is enabled automatically. Because no token file exists, external
//! `Client::connect(dir)` and `monio mcp` (which refuses `--token-env`) cannot attach to a
//! handle-spawned host on Unix. Caller-supplied `--token-fd` in `HostOptions::args` is rejected.
//! On Windows, `HostHandle` passes `--require-challenge` and keeps the file token until inherited
//! handle handoff is implemented in `monio-host`.
use crate::Client;
use std::collections::HashMap;
use std::io::{BufRead, BufReader};
use std::path::PathBuf;
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc::{self, RecvTimeoutError};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, Weak};
use std::time::{Duration, Instant};

const START_TIMEOUT: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostError {
    /// The child did not print its "ready" line within the start timeout (it is killed).
    StartTimeout,
    /// The handle has no live child (stopped, crashed, or never started).
    NotRunning,
    /// The child could not be spawned, or exited before it was ready.
    Spawn(String),
    /// Connecting or other I/O against the host failed.
    Io(String),
    /// Another live host already owns this runtime dir with different launch options.
    OptionsMismatch(String),
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::StartTimeout => write!(f, "host did not report ready within 10 s"),
            HostError::NotRunning => write!(f, "host is not running"),
            HostError::Spawn(s) => write!(f, "cannot start host: {s}"),
            HostError::Io(s) => write!(f, "host i/o: {s}"),
            HostError::OptionsMismatch(s) => write!(f, "host options mismatch: {s}"),
        }
    }
}

impl std::error::Error for HostError {}

/// How to start one host. `args` are extra host flags, e.g. `--synthetic --approve all --grant screen.read`.
/// `--runtime-dir` is added by `HostHandle::start`. Caller-supplied `--token-fd` is rejected.
#[derive(Debug, Clone)]
pub struct HostOptions {
    pub host_bin: PathBuf,
    pub runtime_dir: PathBuf,
    pub args: Vec<String>,
}

impl HostOptions {
    /// Creates launch options for `host_bin` and `runtime_dir` with no extra flags.
    pub fn new(host_bin: impl Into<PathBuf>, runtime_dir: impl Into<PathBuf>) -> Self {
        Self {
            host_bin: host_bin.into(),
            runtime_dir: runtime_dir.into(),
            args: Vec::new(),
        }
    }

    /// Appends extra CLI flags to pass to `monio-host`.
    pub fn with_args(mut self, args: impl IntoIterator<Item = String>) -> Self {
        self.args.extend(args);
        self
    }
}

struct State {
    child: Option<Child>,
    pid: u32,
    generation: u64,
    stopped: bool,
    /// In-memory token handed to the current child over `--token-fd` (Unix only).
    token: Option<String>,
}

/// Lifecycle event of a handle. `Restarted` fires once per successful `restart()`, after the new child is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    Restarted { generation: u64 },
}

type Listener = Arc<dyn Fn(&HostEvent) + Send + Sync>;

struct Inner {
    opts: HostOptions,
    /// Startup-time canonical snapshot of `opts.host_bin` so later symlink retargeting
    /// cannot make a different binary match this live handle.
    launch_host_bin_key: PathBuf,
    state: Mutex<State>,
    /// Bumped BEFORE a restart kills the old child. Clients from `connect` hold the value they saw, so their next
    /// call fails `stopped` + `hostRestarted` instead of a generic I/O error, and they never reach the new child.
    restarts: Arc<AtomicU64>,
    listeners: Mutex<Vec<Listener>>,
}

/// Cloneable handle to one host child. All clones share the child; the last drop kills it.
#[derive(Clone)]
pub struct HostHandle {
    inner: Arc<Inner>,
}

/// Process-wide registry: runtime dir -> the live handle that owns its child. Weak, so it never keeps a host alive.
fn registry() -> &'static Mutex<HashMap<PathBuf, Weak<Inner>>> {
    static REGISTRY: OnceLock<Mutex<HashMap<PathBuf, Weak<Inner>>>> = OnceLock::new();
    REGISTRY.get_or_init(|| Mutex::new(HashMap::new()))
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn canonical_bin_key(path: &std::path::Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// Returns a redacted conflict summary naming only the differing field(s) (`host_bin`, `args`)
/// without echoing paths or argument values, so neither `Display` nor `Debug` can leak them.
fn options_conflict_reason(
    launch_host_bin_key: &std::path::Path,
    existing_args: &[String],
    requested: &HostOptions,
) -> Option<String> {
    let mut diffs = Vec::new();
    if launch_host_bin_key != canonical_bin_key(&requested.host_bin) {
        diffs.push("host_bin");
    }
    if existing_args != requested.args.as_slice() {
        diffs.push("args");
    }
    if diffs.is_empty() {
        None
    } else {
        Some(diffs.join(", "))
    }
}

fn rejects_caller_token_fd(args: &[String]) -> Result<(), HostError> {
    if args
        .iter()
        .any(|a| a == "--token-fd" || a.starts_with("--token-fd="))
    {
        return Err(HostError::Spawn(
            "caller-supplied --token-fd is managed by HostHandle".into(),
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn dup_fd_cloexec_ge_10(raw: std::os::fd::RawFd) -> std::io::Result<std::os::fd::OwnedFd> {
    use std::os::fd::FromRawFd;
    let new_fd = unsafe { libc::fcntl(raw, libc::F_DUPFD_CLOEXEC, 10) };
    if new_fd < 0 {
        return Err(std::io::Error::last_os_error());
    }
    Ok(unsafe { std::os::fd::OwnedFd::from_raw_fd(new_fd) })
}

#[cfg(unix)]
fn write_all_nosigpipe(fd: &std::os::fd::OwnedFd, data: &[u8]) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let raw = fd.as_raw_fd();
    #[cfg(target_os = "macos")]
    {
        let one: libc::c_int = 1;
        unsafe {
            libc::setsockopt(
                raw,
                libc::SOL_SOCKET,
                libc::SO_NOSIGPIPE,
                (&one as *const libc::c_int).cast(),
                std::mem::size_of::<libc::c_int>() as libc::socklen_t,
            );
        }
    }
    #[cfg(target_os = "linux")]
    let flags: libc::c_int = libc::MSG_NOSIGNAL;
    #[cfg(not(target_os = "linux"))]
    let flags: libc::c_int = 0;

    let mut off = 0usize;
    while off < data.len() {
        let n = unsafe { libc::send(raw, data[off..].as_ptr().cast(), data.len() - off, flags) };
        if n < 0 {
            let e = std::io::Error::last_os_error();
            if e.kind() == std::io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if n == 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::WriteZero,
                "token socket closed before write completed",
            ));
        }
        off += n as usize;
    }
    // Deliver EOF even if another descriptor copy leaked across threads.
    let _ = unsafe { libc::shutdown(raw, libc::SHUT_WR) };
    Ok(())
}

/// Spawn the child and return it with a channel that fires once its stderr says "ready".
/// A thread keeps draining stderr for the child's whole life so the pipe never fills up.
fn spawn_child(
    opts: &HostOptions,
) -> Result<(Child, Option<String>, mpsc::Receiver<()>), HostError> {
    rejects_caller_token_fd(&opts.args)?;

    let mut cmd = Command::new(&opts.host_bin);
    cmd.arg("--runtime-dir")
        .arg(&opts.runtime_dir)
        .args(&opts.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped());

    if !opts.args.iter().any(|a| a == "--require-challenge") {
        cmd.arg("--require-challenge");
    }

    #[cfg(unix)]
    let (token_opt, token_write_fd, token_read_fd) = {
        use std::os::fd::AsRawFd;
        use std::os::unix::net::UnixStream;
        use std::os::unix::process::CommandExt;

        let (r_stream, w_stream) =
            UnixStream::pair().map_err(|e| HostError::Spawn(format!("socketpair: {e}")))?;
        let read_owned = dup_fd_cloexec_ge_10(r_stream.as_raw_fd())
            .map_err(|e| HostError::Spawn(format!("dup read fd: {e}")))?;
        let write_owned = dup_fd_cloexec_ge_10(w_stream.as_raw_fd())
            .map_err(|e| HostError::Spawn(format!("dup write fd: {e}")))?;
        // Close original low fds immediately (N8).
        drop(r_stream);
        drop(w_stream);

        let read_raw = read_owned.as_raw_fd();
        cmd.arg("--token-fd").arg(read_raw.to_string());
        // SAFETY: closure runs between fork() and exec() and invokes only async-signal-safe fcntl().
        // No dup2 is used because read_raw >= 10 with FD_CLOEXEC cleared explicitly.
        unsafe {
            cmd.pre_exec(move || {
                let flags = libc::fcntl(read_raw, libc::F_GETFD);
                if flags < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                if libc::fcntl(read_raw, libc::F_SETFD, flags & !libc::FD_CLOEXEC) < 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let tok = monio_native_core::protocol::random_hex(32);
        (Some(tok), Some(write_owned), Some(read_owned))
    };

    #[cfg(not(unix))]
    let token_opt: Option<String> = None;

    let mut child = cmd.spawn().map_err(|e| HostError::Spawn(e.to_string()))?;

    #[cfg(unix)]
    {
        // Parent immediately closes its copy of the read end after spawn (N8).
        drop(token_read_fd);
        if let (Some(write_fd), Some(tok)) = (token_write_fd, token_opt.as_deref()) {
            let res = write_all_nosigpipe(&write_fd, tok.as_bytes());
            drop(write_fd);
            if let Err(e) = res {
                let _ = child.kill();
                let _ = child.wait();
                return Err(HostError::Spawn(format!("token handoff: {e}")));
            }
        }
    }

    let Some(stderr) = child.stderr.take() else {
        let _ = child.kill();
        let _ = child.wait();
        return Err(HostError::Spawn("no stderr pipe".into()));
    };
    let (tx, rx) = mpsc::channel();
    std::thread::spawn(move || {
        let mut reader = BufReader::new(stderr);
        let mut buf = Vec::new();
        let mut sent = false;
        loop {
            buf.clear();
            match reader.read_until(b'\n', &mut buf) {
                Ok(0) | Err(_) => break,
                Ok(_) => {
                    if !sent && String::from_utf8_lossy(&buf).contains("ready") {
                        sent = true;
                        let _ = tx.send(());
                    }
                }
            }
        }
    });
    Ok((child, token_opt, rx))
}

/// Start a child and wait for its ready line. On failure the child is killed and reaped.
fn launch(opts: &HostOptions) -> Result<(Child, u32, Option<String>), HostError> {
    let (mut child, token, ready) = spawn_child(opts)?;
    let pid = child.id();
    match ready.recv_timeout(START_TIMEOUT) {
        Ok(()) => Ok((child, pid, token)),
        Err(RecvTimeoutError::Timeout) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(HostError::StartTimeout)
        }
        Err(RecvTimeoutError::Disconnected) => {
            let _ = child.kill();
            let _ = child.wait();
            Err(HostError::Spawn("host exited before it was ready".into()))
        }
    }
}

impl Inner {
    fn is_running(&self) -> bool {
        let mut st = lock(&self.state);
        if st.stopped {
            return false;
        }
        match st.child.as_mut() {
            Some(c) => matches!(c.try_wait(), Ok(None)),
            None => false,
        }
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        let st = self.state.get_mut().unwrap_or_else(|e| e.into_inner());
        if let Some(mut c) = st.child.take() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl HostHandle {
    /// Start a host for `opts.runtime_dir`, or return the live handle that already owns it
    /// when launch options match (`host_bin` canonicalized and exact ordered `args`).
    /// Returns `HostError::OptionsMismatch` if the live handle was started with differing options.
    /// Concurrent callers are serialized by the registry lock, so only one child is spawned.
    pub fn start(opts: HostOptions) -> Result<HostHandle, HostError> {
        let mut reg = lock(registry());
        if let Some(inner) = reg.get(&opts.runtime_dir).and_then(Weak::upgrade)
            && inner.is_running()
        {
            if let Some(reason) =
                options_conflict_reason(&inner.launch_host_bin_key, &inner.opts.args, &opts)
            {
                return Err(HostError::OptionsMismatch(reason));
            }
            return Ok(HostHandle { inner });
        }
        let launch_host_bin_key = canonical_bin_key(&opts.host_bin);
        let (child, pid, token) = launch(&opts)?;
        let inner = Arc::new(Inner {
            opts: opts.clone(),
            launch_host_bin_key,
            state: Mutex::new(State {
                child: Some(child),
                pid,
                generation: 1,
                stopped: false,
                token,
            }),
            restarts: Arc::new(AtomicU64::new(0)),
            listeners: Mutex::new(Vec::new()),
        });
        reg.retain(|_, w| w.strong_count() > 0);
        reg.insert(opts.runtime_dir, Arc::downgrade(&inner));
        Ok(HostHandle { inner })
    }

    /// Generation of this host: 1 after start, +1 on every successful restart.
    pub fn generation(&self) -> u64 {
        lock(&self.inner.state).generation
    }

    /// Process id of the current (or last) child.
    pub fn pid(&self) -> u32 {
        lock(&self.inner.state).pid
    }

    /// In-memory token handed to the current child over `--token-fd` (`None` on Windows file-token mode).
    /// Secret credential: MUST NOT be logged or persisted.
    pub fn token(&self) -> Option<String> {
        lock(&self.inner.state).token.clone()
    }

    /// True while the child process is alive and the handle was not stopped.
    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    /// Connect a new authenticated client to this host's runtime dir.
    pub fn connect(&self, label: &str) -> Result<Client, HostError> {
        let token = {
            let mut st = lock(&self.inner.state);
            let running = !st.stopped
                && st
                    .child
                    .as_mut()
                    .is_some_and(|c| matches!(c.try_wait(), Ok(None)));
            if !running {
                return Err(HostError::NotRunning);
            }
            st.token.clone()
        };
        let mut c = match token {
            Some(tok) => Client::connect_with_token(&self.inner.opts.runtime_dir, label, &tok),
            None => Client::connect(&self.inner.opts.runtime_dir, label),
        }
        .map_err(|e| HostError::Io(e.to_string()))?;
        c.bind_generation(self.inner.restarts.clone());
        Ok(c)
    }

    /// Registers a listener for `HostEvent`s (called on the thread that caused the event, outside every lock).
    pub fn on_event(&self, f: impl Fn(&HostEvent) + Send + Sync + 'static) {
        lock(&self.inner.listeners).push(Arc::new(f));
    }

    /// Kill the old child, start a new one, and bump the generation. Clients connected before
    /// this call fail their next call. Returns the new generation.
    pub fn restart(&self) -> Result<u64, HostError> {
        let mut reg = lock(registry());
        let dir = self.inner.opts.runtime_dir.clone();
        if let Some(other) = reg.get(&dir).and_then(Weak::upgrade)
            && !Arc::ptr_eq(&other, &self.inner)
            && other.is_running()
        {
            return Err(HostError::Io(
                "another live handle owns this runtime dir".into(),
            ));
        }
        let generation = {
            let mut st = lock(&self.inner.state);
            // Invalidate first (fail closed): from here on, old clients get `hostRestarted`, even if the launch fails.
            self.inner.restarts.fetch_add(1, Ordering::SeqCst);
            if let Some(mut old) = st.child.take() {
                let _ = old.kill();
                let _ = old.wait();
            }
            let (child, pid, token) = launch(&self.inner.opts)?;
            st.child = Some(child);
            st.pid = pid;
            st.generation += 1;
            st.stopped = false;
            st.token = token;
            reg.insert(dir, Arc::downgrade(&self.inner));
            st.generation
        };
        drop(reg);
        let listeners: Vec<Listener> = lock(&self.inner.listeners).clone();
        let ev = HostEvent::Restarted { generation };
        for l in listeners {
            l(&ev);
        }
        Ok(generation)
    }

    /// Kill and reap the child. Idempotent: a second call is a no-op returning Ok.
    pub fn stop(&self) -> Result<(), HostError> {
        let mut st = lock(&self.inner.state);
        if st.stopped {
            return Ok(());
        }
        st.stopped = true;
        st.token = None;
        if let Some(mut c) = st.child.take() {
            let _ = c.kill();
            c.wait().map_err(|e| HostError::Io(e.to_string()))?;
        }
        Ok(())
    }

    /// Wait up to `timeout` for the child to exit on its own (for example a crash).
    /// Returns its status, or None on timeout or when there is no child.
    pub fn wait_for_exit(&self, timeout: Duration) -> Option<ExitStatus> {
        let deadline = Instant::now() + timeout;
        loop {
            let polled = {
                let mut st = lock(&self.inner.state);
                let c = st.child.as_mut()?;
                c.try_wait()
            };
            match polled {
                Ok(Some(status)) => return Some(status),
                Ok(None) => {}
                Err(_) => return None,
            }
            if Instant::now() >= deadline {
                return None;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn options_conflict_reason_redacts_paths_and_args_in_display_and_debug() {
        let dir = PathBuf::from("/tmp/monio-opt-test-rt");
        let old_bin = "/tmp/OLD_SENTINEL_BIN_ALPHA";
        let new_bin = "/tmp/NEW_SENTINEL_BIN_BETA";
        let old_arg = "OLD_SENTINEL_ARG_ALPHA";
        let new_arg = "NEW_SENTINEL_ARG_BETA";

        let base =
            HostOptions::new(old_bin, &dir).with_args(["--synthetic".into(), old_arg.into()]);
        let launch_key = canonical_bin_key(&base.host_bin);
        assert_eq!(
            options_conflict_reason(&launch_key, &base.args, &base),
            None
        );

        let diff_all =
            HostOptions::new(new_bin, &dir).with_args(["--synthetic".into(), new_arg.into()]);
        let reason = options_conflict_reason(&launch_key, &base.args, &diff_all).unwrap();
        assert_eq!(reason, "host_bin, args");

        let err = HostError::OptionsMismatch(reason);
        let displayed = err.to_string();
        let debugged = format!("{err:?}");
        for text in [&displayed, &debugged] {
            assert!(text.contains("host_bin"), "{text}");
            assert!(text.contains("args"), "{text}");
            assert!(!text.contains(old_bin), "leaked old bin in {text}");
            assert!(!text.contains(new_bin), "leaked new bin in {text}");
            assert!(!text.contains(old_arg), "leaked old arg in {text}");
            assert!(!text.contains(new_arg), "leaked new arg in {text}");
        }
    }

    #[cfg(unix)]
    #[test]
    fn options_conflict_snapshot_accepts_alias_and_rejects_retargeted_symlink() {
        let stamp = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!("monio-hh-opt-sym-{stamp}"));
        std::fs::create_dir_all(&root).unwrap();
        let target1 = root.join("target1");
        let target2 = root.join("target2");
        let alias_a = root.join("aliasA");
        let alias_b = root.join("aliasB");
        std::fs::write(&target1, b"stub1").unwrap();
        std::fs::write(&target2, b"stub2").unwrap();
        std::os::unix::fs::symlink(&target1, &alias_a).unwrap();
        std::os::unix::fs::symlink(&target1, &alias_b).unwrap();

        // Snapshot captured at startup time against aliasA -> target1.
        let opts_a = HostOptions::new(&alias_a, root.join("rt"));
        let launch_key = canonical_bin_key(&opts_a.host_bin);

        // Caller 2 via aliasB -> target1 matches the startup snapshot.
        let opts_b = HostOptions::new(&alias_b, root.join("rt"));
        assert_eq!(
            options_conflict_reason(&launch_key, &opts_a.args, &opts_b),
            None
        );

        // Repoint BOTH aliasA (original launch symlink) and aliasB to target2.
        // Comparing against the startup snapshot must still reject target2!
        std::fs::remove_file(&alias_a).unwrap();
        std::fs::remove_file(&alias_b).unwrap();
        std::os::unix::fs::symlink(&target2, &alias_a).unwrap();
        std::os::unix::fs::symlink(&target2, &alias_b).unwrap();

        let reason_a = options_conflict_reason(&launch_key, &opts_a.args, &opts_a).unwrap();
        let reason_b = options_conflict_reason(&launch_key, &opts_a.args, &opts_b).unwrap();
        assert_eq!(reason_a, "host_bin");
        assert_eq!(reason_b, "host_bin");

        let _ = std::fs::remove_dir_all(&root);
    }
}
