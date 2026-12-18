//! App-level shared private host lifecycle manager (H1):
//! coalesces concurrent acquires onto one `HostHandle`, tracks generation-scoped leases and work
//! references, reclaims idle hosts after a configurable grace period, and drains cleanly on exit.
use crate::Client;
use crate::handle::{HostError, HostHandle, HostOptions};
use std::collections::HashSet;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Runtime lifecycle states: `Idle -> Starting -> Ready -> Draining -> Stopped`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RuntimeState {
    Idle,
    Starting,
    Ready,
    Draining,
    Stopped,
}

/// Configuration owned solely by the host application entrypoint; never exposed through `RuntimeLease`.
#[derive(Debug, Clone)]
pub struct RuntimeConfig {
    pub host_options: HostOptions,
    pub idle_timeout: Duration,
    pub max_start_retries: u32,
    pub drain_timeout: Duration,
}

impl RuntimeConfig {
    /// Creates defaults matching H1: 30 s idle timeout, 1 bounded retry, 5 s drain timeout.
    pub fn new(host_options: HostOptions) -> Self {
        Self {
            host_options,
            idle_timeout: Duration::from_secs(30),
            max_start_retries: 1,
            drain_timeout: Duration::from_secs(5),
        }
    }
}

/// Observable lifecycle transitions emitted outside internal locks.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuntimeEvent {
    Starting { attempt: u32 },
    Ready { generation: u64, pid: u32 },
    Draining { generation: u64 },
    HostLost { generation: u64 },
    Stopped,
}

/// Point-in-time summary of runtime state and reference counts.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RuntimeSnapshot {
    pub state: RuntimeState,
    pub generation: u64,
    pub pid: Option<u32>,
    pub active_leases: usize,
    pub active_work: usize,
}

type Listener = Arc<dyn Fn(&RuntimeEvent) + Send + Sync + 'static>;

struct CoreState {
    state: RuntimeState,
    generation: u64,
    handle: Option<HostHandle>,
    last_error: Option<String>,
    attempt: u64,
    next_id: u64,
    leases: HashSet<u64>,
    work: HashSet<u64>,
    idle_deadline: Option<Instant>,
    reaper_running: bool,
    shutting_down: bool,
}

struct Inner {
    cfg: RuntimeConfig,
    mu: Mutex<CoreState>,
    cv: Condvar,
    listeners: Mutex<Vec<Listener>>,
}

/// Single-owner manager keeping at most one live private `monio-host` for an app/profile.
#[derive(Clone)]
pub struct RuntimeManager {
    inner: Arc<Inner>,
}

/// Generation-scoped capability lease returned by `RuntimeManager::acquire`.
/// Intentionally omits `stop()`, `restart()`, boot tokens, and raw launch flags.
pub struct RuntimeLease {
    inner: Arc<Inner>,
    id: u64,
    generation: u64,
    pid: u32,
    profile: String,
    released: AtomicBool,
}

/// Keeps the host alive across client disconnects while finalizing or exporting.
pub struct RuntimeWorkGuard {
    inner: Arc<Inner>,
    id: u64,
    generation: u64,
    released: AtomicBool,
}

fn lock_mu<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn emit(inner: &Inner, ev: RuntimeEvent) {
    let list: Vec<Listener> = lock_mu(&inner.listeners).clone();
    for l in list {
        l(&ev);
    }
}

fn clean_stale_runtime_files(dir: &std::path::Path) {
    for name in [
        "host.sock",
        "host.tmp",
        "host.token",
        "host.token.tmp",
        "host.lock",
    ] {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

fn spawn_reaper(inner: Arc<Inner>) {
    std::thread::spawn(move || {
        loop {
            let mut st = lock_mu(&inner.mu);
            if st.shutting_down || st.state != RuntimeState::Ready {
                st.reaper_running = false;
                return;
            }
            if !st.leases.is_empty() || !st.work.is_empty() {
                st.idle_deadline = None;
                st.reaper_running = false;
                return;
            }
            let Some(deadline) = st.idle_deadline else {
                st.reaper_running = false;
                return;
            };
            let now = Instant::now();
            if now < deadline {
                let wait_for = deadline
                    .saturating_duration_since(now)
                    .min(Duration::from_millis(50));
                let (guard, _) = inner
                    .cv
                    .wait_timeout(st, wait_for)
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                if st.state != RuntimeState::Ready || !st.leases.is_empty() || !st.work.is_empty() {
                    st.idle_deadline = None;
                    st.reaper_running = false;
                    return;
                }
                continue;
            }
            // Idle timeout expired: drain cleanly outside the lock.
            let epoch = st.generation;
            st.state = RuntimeState::Draining;
            st.idle_deadline = None;
            st.reaper_running = false;
            let handle = st.handle.take();
            drop(st);

            emit(&inner, RuntimeEvent::Draining { generation: epoch });
            if let Some(h) = handle {
                let _ = h.stop();
            }

            let mut st = lock_mu(&inner.mu);
            if st.shutting_down {
                st.state = RuntimeState::Stopped;
            } else {
                st.state = RuntimeState::Idle;
            }
            inner.cv.notify_all();
            return;
        }
    });
}

fn launch_once_with_retries(inner: &Arc<Inner>) {
    let total_attempts = inner.cfg.max_start_retries.saturating_add(1);
    let mut last_err: Option<HostError> = None;
    let mut handle: Option<HostHandle> = None;

    for idx in 0..total_attempts {
        if lock_mu(&inner.mu).shutting_down {
            last_err = Some(HostError::NotRunning);
            break;
        }
        emit(inner, RuntimeEvent::Starting { attempt: idx + 1 });
        match HostHandle::start(inner.cfg.host_options.clone()) {
            Ok(h) => {
                handle = Some(h);
                break;
            }
            Err(e) => {
                clean_stale_runtime_files(&inner.cfg.host_options.runtime_dir);
                last_err = Some(e);
            }
        }
    }

    let mut ready_ev = None;
    {
        let mut st = lock_mu(&inner.mu);
        if st.shutting_down {
            let dead = handle.take();
            st.state = RuntimeState::Stopped;
            st.last_error = Some("runtime stopped during startup".into());
            drop(st);
            if let Some(h) = dead {
                let _ = h.stop();
            }
            inner.cv.notify_all();
            return;
        }
        if let Some(h) = handle {
            st.generation += 1;
            let epoch = st.generation;
            let pid = h.pid();
            st.handle = Some(h);
            st.state = RuntimeState::Ready;
            st.last_error = None;
            st.idle_deadline = None;
            ready_ev = Some(RuntimeEvent::Ready {
                generation: epoch,
                pid,
            });
        } else {
            st.state = RuntimeState::Idle;
            st.last_error = Some(
                last_err
                    .map(|e| e.to_string())
                    .unwrap_or_else(|| "host launch failed".into()),
            );
        }
        inner.cv.notify_all();
    }

    if let Some(ev) = ready_ev {
        emit(inner, ev);
    }
}

impl RuntimeManager {
    /// Creates a new manager in `Idle` state. Spawns no process until `acquire` is called.
    pub fn new(cfg: RuntimeConfig) -> Self {
        Self {
            inner: Arc::new(Inner {
                cfg,
                mu: Mutex::new(CoreState {
                    state: RuntimeState::Idle,
                    generation: 0,
                    handle: None,
                    last_error: None,
                    attempt: 0,
                    next_id: 1,
                    leases: HashSet::new(),
                    work: HashSet::new(),
                    idle_deadline: None,
                    reaper_running: false,
                    shutting_down: false,
                }),
                cv: Condvar::new(),
                listeners: Mutex::new(Vec::new()),
            }),
        }
    }

    /// Registers a lifecycle observer called outside internal locks.
    pub fn on_event(&self, f: impl Fn(&RuntimeEvent) + Send + Sync + 'static) {
        lock_mu(&self.inner.listeners).push(Arc::new(f));
    }

    /// Returns a snapshot of current state, active generation, child PID, and reference counts.
    pub fn snapshot(&self) -> RuntimeSnapshot {
        let st = lock_mu(&self.inner.mu);
        RuntimeSnapshot {
            state: st.state,
            generation: st.generation,
            pid: st
                .handle
                .as_ref()
                .filter(|h| h.is_running())
                .map(|h| h.pid()),
            active_leases: st.leases.len(),
            active_work: st.work.len(),
        }
    }

    /// Acquires a lease on the single shared private host for `profile`.
    pub fn acquire(&self, profile: &str) -> Result<RuntimeLease, HostError> {
        let never = AtomicBool::new(false);
        self.acquire_with_cancel(profile, &never)
    }

    /// Acquires a lease, aborting cleanly if `cancel` becomes true while awaiting startup.
    pub fn acquire_with_cancel(
        &self,
        profile: &str,
        cancel: &AtomicBool,
    ) -> Result<RuntimeLease, HostError> {
        loop {
            if cancel.load(Ordering::SeqCst) {
                return Err(HostError::Io("acquire cancelled".into()));
            }
            let mut st = lock_mu(&self.inner.mu);

            if st.shutting_down || st.state == RuntimeState::Stopped {
                return Err(HostError::NotRunning);
            }

            if st.state == RuntimeState::Ready {
                let alive = st.handle.as_ref().is_some_and(|h| h.is_running());
                if alive {
                    let id = st.next_id;
                    st.next_id += 1;
                    let epoch = st.generation;
                    let pid = st.handle.as_ref().unwrap().pid();
                    st.leases.insert(id);
                    st.idle_deadline = None;
                    return Ok(RuntimeLease {
                        inner: self.inner.clone(),
                        id,
                        generation: epoch,
                        pid,
                        profile: profile.to_string(),
                        released: AtomicBool::new(false),
                    });
                }
                // Detect unexpected child crash: emit HostLost once, clear stale state, then spawn fresh on next pass.
                let lost_gen = st.generation;
                st.handle.take();
                st.leases.clear();
                st.work.clear();
                st.idle_deadline = None;
                st.state = RuntimeState::Idle;
                drop(st);
                emit(
                    &self.inner,
                    RuntimeEvent::HostLost {
                        generation: lost_gen,
                    },
                );
                continue;
            }

            if st.state == RuntimeState::Starting || st.state == RuntimeState::Draining {
                let my_attempt = st.attempt;
                let (guard, _) = self
                    .inner
                    .cv
                    .wait_timeout(st, Duration::from_millis(15))
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
                if cancel.load(Ordering::SeqCst) {
                    return Err(HostError::Io("acquire cancelled".into()));
                }
                // If our starting attempt completed with an error back to Idle, fail fast instead of looping infinitely.
                if st.state == RuntimeState::Idle
                    && st.attempt == my_attempt
                    && let Some(err) = st.last_error.clone()
                {
                    return Err(HostError::Spawn(err));
                }
                continue;
            }

            // Transition Idle -> Starting atomically, release lock, then launch once outside the lock.
            st.attempt += 1;
            st.state = RuntimeState::Starting;
            st.last_error = None;
            st.leases.clear();
            st.work.clear();
            drop(st);

            launch_once_with_retries(&self.inner);

            let st = lock_mu(&self.inner.mu);
            if st.state == RuntimeState::Idle
                && let Some(err) = st.last_error.clone()
            {
                return Err(HostError::Spawn(err));
            }
        }
    }

    /// Owner teardown: transitions to `Draining`, waits up to `drain_timeout` for active leases/work,
    /// stops the private host cleanly, and enters `Stopped`.
    pub fn shutdown(&self) {
        let deadline = Instant::now() + self.inner.cfg.drain_timeout;
        let epoch = {
            let mut st = lock_mu(&self.inner.mu);
            if st.state == RuntimeState::Stopped {
                return;
            }
            st.shutting_down = true;
            st.idle_deadline = None;
            if st.state == RuntimeState::Ready {
                st.state = RuntimeState::Draining;
            }
            self.inner.cv.notify_all();
            st.generation
        };
        emit(&self.inner, RuntimeEvent::Draining { generation: epoch });

        let handle = {
            let mut st = lock_mu(&self.inner.mu);
            while (st.state == RuntimeState::Starting
                || !st.leases.is_empty()
                || !st.work.is_empty())
                && Instant::now() < deadline
            {
                let rem = deadline
                    .saturating_duration_since(Instant::now())
                    .min(Duration::from_millis(25));
                let (guard, _) = self
                    .inner
                    .cv
                    .wait_timeout(st, rem)
                    .unwrap_or_else(|e| e.into_inner());
                st = guard;
            }
            st.leases.clear();
            st.work.clear();
            st.handle.take()
        };

        if let Some(h) = handle {
            let _ = h.stop();
        }
        {
            let mut st = lock_mu(&self.inner.mu);
            st.state = RuntimeState::Stopped;
            self.inner.cv.notify_all();
        }
        emit(&self.inner, RuntimeEvent::Stopped);
    }
}

impl RuntimeLease {
    pub fn generation(&self) -> u64 {
        self.generation
    }

    pub fn pid(&self) -> u32 {
        self.pid
    }

    pub fn profile(&self) -> &str {
        &self.profile
    }

    /// Opens an authenticated client to this host generation. Fails with `NotRunning` if this
    /// lease is from an earlier generation or the host is no longer running.
    pub fn open_client(&self, purpose: &str) -> Result<Client, HostError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(HostError::NotRunning);
        }
        let handle = {
            let st = lock_mu(&self.inner.mu);
            if st.shutting_down
                || st.state != RuntimeState::Ready
                || st.generation != self.generation
            {
                return Err(HostError::NotRunning);
            }
            st.handle.clone().ok_or(HostError::NotRunning)?
        };
        handle.connect(purpose)
    }

    /// Retains an active work reference so idle reclaim waits until finalization/transfer completes.
    pub fn retain_work(&self) -> Result<RuntimeWorkGuard, HostError> {
        if self.released.load(Ordering::SeqCst) {
            return Err(HostError::NotRunning);
        }
        let mut st = lock_mu(&self.inner.mu);
        if st.shutting_down || st.state != RuntimeState::Ready || st.generation != self.generation {
            return Err(HostError::NotRunning);
        }
        let id = st.next_id;
        st.next_id += 1;
        st.work.insert(id);
        st.idle_deadline = None;
        Ok(RuntimeWorkGuard {
            inner: self.inner.clone(),
            id,
            generation: self.generation,
            released: AtomicBool::new(false),
        })
    }

    /// Releases this lease early. Releasing a stale lease from a prior generation is a safe no-op.
    pub fn close(self) {
        drop(self);
    }
}

fn release_ref(inner: &Arc<Inner>, id: u64, generation: u64, is_work: bool) {
    let mut should_spawn_reaper = false;
    {
        let mut st = lock_mu(&inner.mu);
        if st.generation != generation {
            return; // Stale-generation ref must never mutate a newer generation's counters.
        }
        if is_work {
            st.work.remove(&id);
        } else {
            st.leases.remove(&id);
        }
        if st.state == RuntimeState::Ready
            && st.leases.is_empty()
            && st.work.is_empty()
            && !st.shutting_down
        {
            st.idle_deadline = Some(Instant::now() + inner.cfg.idle_timeout);
            if !st.reaper_running {
                st.reaper_running = true;
                should_spawn_reaper = true;
            }
        }
        inner.cv.notify_all();
    }
    if should_spawn_reaper {
        spawn_reaper(inner.clone());
    }
}

impl Drop for RuntimeLease {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            release_ref(&self.inner, self.id, self.generation, false);
        }
    }
}

impl Drop for RuntimeWorkGuard {
    fn drop(&mut self) {
        if !self.released.swap(true, Ordering::SeqCst) {
            release_ref(&self.inner, self.id, self.generation, true);
        }
    }
}
