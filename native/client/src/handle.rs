//! Host lifecycle for one `monio-host` child process: start, restart, stop, crash detection.
//! std only. The child is a real process; which provider it serves depends on `args`
//! (`--synthetic` is the SIMULATED provider).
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
}

impl std::fmt::Display for HostError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            HostError::StartTimeout => write!(f, "host did not report ready within 10 s"),
            HostError::NotRunning => write!(f, "host is not running"),
            HostError::Spawn(s) => write!(f, "cannot start host: {s}"),
            HostError::Io(s) => write!(f, "host i/o: {s}"),
        }
    }
}

impl std::error::Error for HostError {}

/// How to start one host. `args` are extra host flags, e.g. `--synthetic --approve all --grant screen.read`.
/// `--runtime-dir` is added by `HostHandle::start`.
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
}

/// Lifecycle event of a handle. `Restarted` fires once per successful `restart()`, after the new child is ready.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum HostEvent {
    Restarted { generation: u64 },
}

type Listener = Arc<dyn Fn(&HostEvent) + Send + Sync>;

struct Inner {
    opts: HostOptions,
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

/// Spawn the child and return it with a channel that fires once its stderr says "ready".
/// A thread keeps draining stderr for the child's whole life so the pipe never fills up.
fn spawn_child(opts: &HostOptions) -> Result<(Child, mpsc::Receiver<()>), HostError> {
    let mut child = Command::new(&opts.host_bin)
        .arg("--runtime-dir")
        .arg(&opts.runtime_dir)
        .args(&opts.args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| HostError::Spawn(e.to_string()))?;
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
    Ok((child, rx))
}

/// Start a child and wait for its ready line. On failure the child is killed and reaped.
fn launch(opts: &HostOptions) -> Result<(Child, u32), HostError> {
    let (mut child, ready) = spawn_child(opts)?;
    let pid = child.id();
    match ready.recv_timeout(START_TIMEOUT) {
        Ok(()) => Ok((child, pid)),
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
    /// Start a host for `opts.runtime_dir`, or return the live handle that already owns it.
    /// Concurrent callers are serialized by the registry lock, so only one child is spawned.
    pub fn start(opts: HostOptions) -> Result<HostHandle, HostError> {
        let mut reg = lock(registry());
        if let Some(inner) = reg.get(&opts.runtime_dir).and_then(Weak::upgrade)
            && inner.is_running()
        {
            return Ok(HostHandle { inner });
        }
        let (child, pid) = launch(&opts)?;
        let inner = Arc::new(Inner {
            opts: opts.clone(),
            state: Mutex::new(State {
                child: Some(child),
                pid,
                generation: 1,
                stopped: false,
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

    /// True while the child process is alive and the handle was not stopped.
    pub fn is_running(&self) -> bool {
        self.inner.is_running()
    }

    /// Connect a new authenticated client to this host's runtime dir.
    pub fn connect(&self, label: &str) -> Result<Client, HostError> {
        if !self.is_running() {
            return Err(HostError::NotRunning);
        }
        let mut c = Client::connect(&self.inner.opts.runtime_dir, label)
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
            let (child, pid) = launch(&self.inner.opts)?;
            st.child = Some(child);
            st.pid = pid;
            st.generation += 1;
            st.stopped = false;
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
