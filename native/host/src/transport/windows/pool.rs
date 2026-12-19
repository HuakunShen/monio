use super::OwnedHandle;
use super::pipe::{PIPE_BUFFER_BYTES, PipeStream};
use super::security::{
    apply_hardened_pipe_dacl, create_non_inheritable_event, create_pipe_instance_inner,
    narrow_pipe_handle, verify_hardened_pipe_dacl,
};
use std::collections::VecDeque;
use std::io::{self, Write};
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Condvar, Mutex, mpsc};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};
#[cfg(test)]
use windows::Win32::Foundation::{CloseHandle, STATUS_PENDING};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_PIPE_CONNECTED, ERROR_PIPE_NOT_CONNECTED,
    GetLastError, HANDLE, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Pipes::{ConnectNamedPipe, DisconnectNamedPipe, PeekNamedPipe};
use windows::Win32::System::Threading::{SetEvent, WaitForMultipleObjects, WaitForSingleObject};

const CLOSING_DRAIN_BUDGET: Duration = Duration::from_millis(250);
const CLOSING_POLL_STEP: Duration = Duration::from_millis(10);
const POOL_JOIN_TIMEOUT: Duration = Duration::from_secs(5);

/// Writes a diagnostic line to stderr without ever panicking if stderr is a broken/closed pipe
/// (MF-7: avoids unwinding out of `PoolLock::drop` or `run_pool_thread`).
fn log_stderr(args: std::fmt::Arguments<'_>) {
    let mut err = io::stderr();
    let _ = err.write_fmt(args);
    let _ = err.write_all(b"\n");
}

struct AcceptQueueState {
    stopped: bool,
    queue: VecDeque<io::Result<PipeStream>>,
}

struct AcceptQueue {
    state: Mutex<AcceptQueueState>,
    cv: Condvar,
}

impl AcceptQueue {
    fn new() -> Self {
        Self {
            state: Mutex::new(AcceptQueueState {
                stopped: false,
                queue: VecDeque::new(),
            }),
            cv: Condvar::new(),
        }
    }

    /// Enqueues an accepted stream unless stopped; returns `Some(item)` on stop so the caller
    /// drops `PipeStream` outside every mutex (`14` §3 note 2).
    fn push(&self, item: io::Result<PipeStream>) -> Option<io::Result<PipeStream>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.stopped {
            return Some(item);
        }
        st.queue.push_back(item);
        self.cv.notify_one();
        None
    }

    /// Marks stopped, drains queued items so the caller drops them outside mutex, and wakes all
    /// threads blocked in `accept` / `accept_timeout` (MF-6).
    fn stop_and_drain(&self) -> Vec<io::Result<PipeStream>> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        st.stopped = true;
        let drained: Vec<_> = st.queue.drain(..).collect();
        self.cv.notify_all();
        drained
    }

    fn pop_blocking(&self) -> io::Result<PipeStream> {
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.stopped {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "listener stopped",
                ));
            }
            if let Some(item) = st.queue.pop_front() {
                return item;
            }
            st = self.cv.wait(st).unwrap_or_else(|e| e.into_inner());
        }
    }

    fn pop_timeout(&self, timeout: Duration) -> io::Result<PipeStream> {
        let deadline = Instant::now() + timeout;
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        loop {
            if st.stopped {
                return Err(io::Error::new(
                    io::ErrorKind::ConnectionAborted,
                    "listener stopped",
                ));
            }
            if let Some(item) = st.queue.pop_front() {
                return item;
            }
            let Some(rem) = deadline.checked_duration_since(Instant::now()) else {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "accept timed out"));
            };
            let (next_st, wait_res) = self
                .cv
                .wait_timeout(st, rem)
                .unwrap_or_else(|e| e.into_inner());
            st = next_st;
            if wait_res.timed_out() && st.queue.is_empty() && !st.stopped {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "accept timed out"));
            }
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum RunState {
    Running,
    Stopping,
    Released,
}

/// Wrapper around a pipe handle that decrements `PoolCore.open_handles` on close.
pub(crate) struct TrackedPipeHandle {
    handle: Option<OwnedHandle>,
    open_counter: Arc<AtomicUsize>,
}

impl TrackedPipeHandle {
    fn new(handle: OwnedHandle, open_counter: Arc<AtomicUsize>) -> Self {
        open_counter.fetch_add(1, Ordering::SeqCst);
        Self {
            handle: Some(handle),
            open_counter,
        }
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.handle.as_ref().expect("pipe handle present").raw()
    }
}

impl Drop for TrackedPipeHandle {
    fn drop(&mut self) {
        if let Some(h) = self.handle.take() {
            drop(h);
            self.open_counter.fetch_sub(1, Ordering::SeqCst);
        }
    }
}

struct ClosingEntry {
    slot: usize,
    handle: TrackedPipeHandle,
    since: Instant,
}

struct PoolState {
    run: RunState,
    closing: Vec<ClosingEntry>,
    rearm: Vec<(usize, TrackedPipeHandle)>,
    parked: Vec<TrackedPipeHandle>,
}

pub(crate) struct PoolCore {
    state: Mutex<PoolState>,
    accept_q: AcceptQueue,
    stop_ev: OwnedHandle,
    wake_ev: OwnedHandle,
    open_handles: Arc<AtomicUsize>,
    #[cfg(test)]
    test_skip_stop_on_drop: AtomicBool,
    #[cfg(test)]
    test_v03_close_before_unlink: AtomicBool,
    #[cfg(test)]
    test_buggy_close_all_on_stop: AtomicBool,
    #[cfg(test)]
    test_all_raw_handles: Mutex<Vec<usize>>,
    #[cfg(test)]
    test_join_timed_out: AtomicBool,
    #[cfg(test)]
    test_stall_gate: Mutex<Option<mpsc::Receiver<()>>>,
    #[cfg(test)]
    test_stall_before_park_gate: Mutex<Option<mpsc::Receiver<()>>>,
    #[cfg(test)]
    test_skip_accept_wake_on_stop: AtomicBool,
    #[cfg(test)]
    test_skip_park_on_panic: AtomicBool,
    #[cfg(test)]
    test_rearm_count: AtomicUsize,
    #[cfg(test)]
    test_panic_on_stop: AtomicBool,
    #[cfg(test)]
    test_panic_while_running: AtomicBool,
}

impl PoolCore {
    pub(crate) fn open_handle_count(&self) -> usize {
        self.open_handles.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn test_counts(&self) -> (usize, usize, usize) {
        let st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.closing.len(), st.rearm.len(), st.parked.len())
    }

    #[cfg(test)]
    pub(crate) fn test_rearm_count(&self) -> usize {
        self.test_rearm_count.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn test_raw_handle(&self, idx: usize) -> usize {
        self.test_all_raw_handles.lock().unwrap()[idx]
    }

    #[cfg(test)]
    pub(crate) fn test_join_timed_out(&self) -> bool {
        self.test_join_timed_out.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn set_test_stall_rx(&self, rx: mpsc::Receiver<()>) {
        *self.test_stall_gate.lock().unwrap() = Some(rx);
    }

    #[cfg(test)]
    pub(crate) fn set_test_stall_before_park_rx(&self, rx: mpsc::Receiver<()>) {
        *self.test_stall_before_park_gate.lock().unwrap() = Some(rx);
    }

    #[cfg(test)]
    pub(crate) fn set_test_skip_accept_wake_on_stop(&self, skip: bool) {
        self.test_skip_accept_wake_on_stop
            .store(skip, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_test_skip_park_on_panic(&self, skip: bool) {
        self.test_skip_park_on_panic.store(skip, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_test_panic_on_stop(&self, panic_on_stop: bool) {
        self.test_panic_on_stop
            .store(panic_on_stop, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_test_panic_while_running(&self, panic_running: bool) {
        self.test_panic_while_running
            .store(panic_running, Ordering::SeqCst);
        unsafe {
            let _ = SetEvent(self.wake_ev.raw());
        }
    }

    #[cfg(test)]
    pub(crate) fn test_force_stop_and_release(&self, th: Option<JoinHandle<()>>) {
        {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.run == RunState::Running {
                st.run = RunState::Stopping;
            }
        }
        unsafe {
            let _ = SetEvent(self.stop_ev.raw());
            let _ = SetEvent(self.wake_ev.raw());
        }
        let drained = self.accept_q.stop_and_drain();
        drop(drained);
        if let Some(t) = th {
            let _ = t.join();
        }
        let to_close = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            st.run = RunState::Released;
            let mut v = Vec::new();
            v.append(&mut st.parked);
            for c in st.closing.drain(..) {
                v.push(c.handle);
            }
            for (_, h) in st.rearm.drain(..) {
                v.push(h);
            }
            v
        };
        drop(to_close);
    }

    pub(crate) fn return_handle(&self, slot: usize, handle: TrackedPipeHandle) {
        let run = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            match st.run {
                RunState::Running => {
                    st.closing.push(ClosingEntry {
                        slot,
                        handle,
                        since: Instant::now(),
                    });
                    drop(st);
                    unsafe {
                        let _ = SetEvent(self.wake_ev.raw());
                    }
                    return;
                }
                r => r,
            }
        };

        if run == RunState::Released {
            // Released: drop handle directly outside mutex.
            drop(handle);
            return;
        }

        // Stopping: disconnect outside the pool mutex (14 §3 note 2), then park or close.
        unsafe {
            let _ = CancelIoEx(handle.raw(), None);
            let _ = DisconnectNamedPipe(handle.raw());
        }
        let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
        match st.run {
            RunState::Stopping | RunState::Running => st.parked.push(handle),
            RunState::Released => {
                drop(st);
                drop(handle);
            }
        }
    }
}

struct SendOverlapped(OVERLAPPED);

// Safety: each Box<SendOverlapped> is owned exclusively by the single pool thread once started.
unsafe impl Send for SendOverlapped {}

#[cfg(test)]
pub(crate) struct SlotDropAudit {
    pub(crate) armed_on_drop: AtomicUsize,
    pub(crate) completed_on_drop: AtomicUsize,
    pub(crate) still_pending_after_drop: AtomicUsize,
}

#[cfg(test)]
impl SlotDropAudit {
    pub(crate) fn new() -> Arc<Self> {
        Arc::new(Self {
            armed_on_drop: AtomicUsize::new(0),
            completed_on_drop: AtomicUsize::new(0),
            still_pending_after_drop: AtomicUsize::new(0),
        })
    }
}

struct PoolDoneGuard(Option<mpsc::Sender<()>>);

impl Drop for PoolDoneGuard {
    fn drop(&mut self) {
        if let Some(tx) = self.0.take() {
            let _ = tx.send(());
        }
    }
}

struct WaitingSlot {
    slot: usize,
    handle: Option<TrackedPipeHandle>,
    connect_ev: OwnedHandle,
    ov: Box<SendOverlapped>,
    armed: bool,
    #[cfg(test)]
    drop_audit: Option<Arc<SlotDropAudit>>,
}

impl Drop for WaitingSlot {
    fn drop(&mut self) {
        let was_armed = self.armed;
        if self.armed {
            if let Some(h) = self.handle.as_ref() {
                unsafe {
                    let _ = CancelIoEx(h.raw(), Some(&self.ov.0));
                    let mut tr = 0u32;
                    let _ = GetOverlappedResult(h.raw(), &self.ov.0, &mut tr, true);
                    let _ = DisconnectNamedPipe(h.raw());
                }
            }
            self.armed = false;
        }
        #[cfg(test)]
        if was_armed && let Some(audit) = self.drop_audit.as_ref() {
            audit.armed_on_drop.fetch_add(1, Ordering::SeqCst);
            if self.ov.0.Internal == STATUS_PENDING.0 as usize {
                audit
                    .still_pending_after_drop
                    .fetch_add(1, Ordering::SeqCst);
            } else {
                audit.completed_on_drop.fetch_add(1, Ordering::SeqCst);
            }
        }
        #[cfg(not(test))]
        let _ = was_armed;
    }
}

impl WaitingSlot {
    fn arm(&mut self) -> io::Result<()> {
        let h = self.handle.as_ref().expect("slot handle missing for arm");
        unsafe {
            let _ = windows::Win32::System::Threading::ResetEvent(self.connect_ev.raw());
        }
        self.ov.0 = OVERLAPPED {
            hEvent: self.connect_ev.raw(),
            ..Default::default()
        };
        let r = unsafe { ConnectNamedPipe(h.raw(), Some(&mut self.ov.0)) };
        if r.is_ok() {
            self.armed = true;
            unsafe {
                let _ = SetEvent(self.connect_ev.raw());
            }
            return Ok(());
        }
        let err = unsafe { GetLastError() };
        if err == ERROR_IO_PENDING {
            self.armed = true;
            Ok(())
        } else if err == ERROR_PIPE_CONNECTED {
            self.armed = true;
            unsafe {
                let _ = SetEvent(self.connect_ev.raw());
            }
            Ok(())
        } else {
            Err(io::Error::from_raw_os_error(err.0 as i32))
        }
    }

    fn cancel_and_park(&mut self) -> Option<TrackedPipeHandle> {
        let h = self.handle.take()?;
        if self.armed {
            unsafe {
                let _ = CancelIoEx(h.raw(), Some(&self.ov.0));
                let mut tr = 0u32;
                let _ = GetOverlappedResult(h.raw(), &self.ov.0, &mut tr, true);
                // H17c Mode A: DisconnectNamedPipe succeeds 48/48 and blocks late CreateFileW (231).
                let _ = DisconnectNamedPipe(h.raw());
            }
            self.armed = false;
        } else {
            unsafe {
                let _ = DisconnectNamedPipe(h.raw());
            }
        }
        Some(h)
    }
}

/// Lifetime guard owning parked handles (closed after `endpoint_path` is removed) and the
/// pool thread join handle (joined without holding `pool.state` mutex per Q-01 / P-01).
pub(crate) struct PoolLock {
    core: Arc<PoolCore>,
    pool_thread: Option<JoinHandle<()>>,
    pool_done_rx: Option<mpsc::Receiver<()>>,
    join_timeout: Duration,
    endpoint_path: Option<PathBuf>,
    _lock_file: Option<OwnedHandle>,
}

impl PoolLock {
    pub(crate) fn core(&self) -> &Arc<PoolCore> {
        &self.core
    }

    pub(crate) fn set_endpoint_path(&mut self, path: PathBuf) {
        self.endpoint_path = Some(path);
    }

    #[cfg(test)]
    pub(crate) fn is_pool_thread_finished(&self) -> bool {
        self.pool_thread.as_ref().is_none_or(|t| t.is_finished())
    }

    #[cfg(test)]
    pub(crate) fn set_join_timeout(&mut self, timeout: Duration) {
        self.join_timeout = timeout;
    }

    #[cfg(test)]
    pub(crate) fn set_test_skip_stop_on_drop(&self, skip: bool) {
        self.core
            .test_skip_stop_on_drop
            .store(skip, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_test_v03_close_before_unlink(&self, buggy: bool) {
        self.core
            .test_v03_close_before_unlink
            .store(buggy, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_test_buggy_close_all_on_stop(&self, buggy: bool) {
        self.core
            .test_buggy_close_all_on_stop
            .store(buggy, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn test_take_thread(&mut self) -> Option<JoinHandle<()>> {
        let _ = self.pool_done_rx.take();
        self.pool_thread.take()
    }

    pub(crate) fn stop_pool(&self) {
        let should_wake = {
            let mut st = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.run == RunState::Running {
                st.run = RunState::Stopping;
                true
            } else {
                false
            }
        };
        if should_wake {
            unsafe {
                let _ = SetEvent(self.core.stop_ev.raw());
                let _ = SetEvent(self.core.wake_ev.raw());
            }
        }
        #[cfg(test)]
        let skip_accept_wake = self
            .core
            .test_skip_accept_wake_on_stop
            .load(Ordering::SeqCst);
        #[cfg(not(test))]
        let skip_accept_wake = false;
        if !skip_accept_wake {
            let drained = self.core.accept_q.stop_and_drain();
            drop(drained);
        }
    }

    fn remove_endpoint_path(&mut self) {
        if let Some(ep) = self.endpoint_path.take() {
            let deadline = Instant::now() + Duration::from_millis(500);
            while ep.exists() {
                match std::fs::remove_file(&ep) {
                    Ok(()) => break,
                    Err(e) if e.kind() == io::ErrorKind::NotFound => break,
                    Err(e) if Instant::now() < deadline => {
                        let _ = e;
                        std::thread::sleep(Duration::from_millis(10));
                    }
                    Err(e) => {
                        log_stderr(format_args!(
                            "monio: failed to remove endpoint file {} before closing pipes: {e}",
                            ep.display()
                        ));
                        break;
                    }
                }
            }
        }
    }
}

impl Drop for PoolLock {
    fn drop(&mut self) {
        #[cfg(test)]
        let v03_buggy_order = self
            .core
            .test_v03_close_before_unlink
            .load(Ordering::SeqCst);
        #[cfg(not(test))]
        let v03_buggy_order = false;

        // v0.5 §1.1 step 1: remove endpoint file first (retry up to 500 ms; log & continue on error).
        if !v03_buggy_order {
            self.remove_endpoint_path();
        }

        #[cfg(test)]
        if self.core.test_skip_stop_on_drop.load(Ordering::SeqCst) {
            return;
        }

        // Step 2: stop pool and wake/drain accept queue immediately (covers failed start & MF-6).
        self.stop_pool();

        // Step 3: wait for pool thread WITHOUT holding core.state mutex, bounded by `join_timeout`.
        if let Some(th) = self.pool_thread.take() {
            let finished = match self.pool_done_rx.take() {
                Some(rx) => matches!(
                    rx.recv_timeout(self.join_timeout),
                    Ok(()) | Err(mpsc::RecvTimeoutError::Disconnected)
                ),
                None => true,
            };
            if finished {
                let _ = th.join();
            } else {
                // v0.5 §1.1 + MF-7: retain handles, thread, and lock file BEFORE logging.
                #[cfg(test)]
                self.core.test_join_timed_out.store(true, Ordering::SeqCst);
                std::mem::forget(self.core.clone());
                if let Some(lf) = self._lock_file.take() {
                    std::mem::forget(lf);
                }
                std::mem::forget(th);
                log_stderr(format_args!(
                    "monio: pool thread did not exit within {:?}; keeping handles and lock file until process exit",
                    self.join_timeout
                ));
                return;
            }
        }

        // Step 4: transition to Released and close all parked handles outside mutex.
        let to_close = {
            let mut st = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            st.run = RunState::Released;
            let mut v = Vec::new();
            v.append(&mut st.parked);
            for c in st.closing.drain(..) {
                v.push(c.handle);
            }
            for (_, h) in st.rearm.drain(..) {
                v.push(h);
            }
            v
        };
        #[cfg(test)]
        let parked_raws: std::collections::HashSet<usize> =
            to_close.iter().map(|h| h.raw().0 as usize).collect();

        drop(to_close);

        #[cfg(test)]
        if self
            .core
            .test_buggy_close_all_on_stop
            .load(Ordering::SeqCst)
        {
            let all = self.core.test_all_raw_handles.lock().unwrap();
            for &raw in all.iter() {
                if !parked_raws.contains(&raw) {
                    unsafe {
                        let _ = CloseHandle(HANDLE(raw as *mut _));
                    }
                }
            }
        }

        if v03_buggy_order {
            std::thread::sleep(Duration::from_millis(250));
            self.remove_endpoint_path();
        }
        // Step 5: `_lock_file` drops last when `self` finishes dropping.
    }
}

pub(crate) struct PipePoolListener {
    core: Arc<PoolCore>,
}

impl PipePoolListener {
    /// Creates all `pool_size` instances (instance 0 with `FILE_FLAG_FIRST_PIPE_INSTANCE` and
    /// handle-only `WRITE_DAC`), applies Phase-2 `hardened_sddl` via `SetSecurityInfo`, calls
    /// `DisconnectNamedPipe` on every instance to sever any Phase-1 foreign handle, verifies the
    /// read-back DACL, narrows handle 0 via `DuplicateHandle(..., 0x0012_019B)` and closes the
    /// original handle, and only then arms `ConnectNamedPipe` and starts the pool thread.
    pub(crate) fn bind(
        pipe_name: &str,
        init_sddl: &str,
        hardened_sddl: &str,
        pool_size: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_with_max(
            pipe_name,
            init_sddl,
            hardened_sddl,
            pool_size,
            pool_size,
            lock_file,
        )
    }

    pub(crate) fn bind_with_max(
        pipe_name: &str,
        init_sddl: &str,
        hardened_sddl: &str,
        pool_size: u32,
        max_instances: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_inner(
            pipe_name,
            init_sddl,
            Some(hardened_sddl),
            pool_size,
            max_instances,
            lock_file,
            #[cfg(test)]
            None,
            #[cfg(test)]
            None,
            #[cfg(test)]
            None,
            |f| {
                std::thread::Builder::new()
                    .name("monio-pipe-pool".into())
                    .spawn(f)
            },
        )
    }

    /// Test-only un-hardened single-phase bind for custom-SDDL fixtures and negative controls.
    #[cfg(test)]
    pub(crate) fn bind_unhardened(
        pipe_name: &str,
        sddl: &str,
        pool_size: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_with_max_unhardened(pipe_name, sddl, pool_size, pool_size, lock_file)
    }

    /// Test-only un-hardened single-phase bind with explicit `max_instances`.
    #[cfg(test)]
    pub(crate) fn bind_with_max_unhardened(
        pipe_name: &str,
        sddl: &str,
        pool_size: u32,
        max_instances: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_inner(
            pipe_name,
            sddl,
            None,
            pool_size,
            max_instances,
            lock_file,
            None,
            None,
            None,
            |f| {
                std::thread::Builder::new()
                    .name("monio-pipe-pool".into())
                    .spawn(f)
            },
        )
    }

    #[cfg(test)]
    pub(crate) fn bind_with_test_hooks<F>(
        pipe_name: &str,
        init_sddl: &str,
        hardened_sddl: &str,
        pool_size: u32,
        lock_file: Option<OwnedHandle>,
        drop_audit: Option<Arc<SlotDropAudit>>,
        spawner: F,
    ) -> io::Result<(Self, PoolLock)>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<JoinHandle<()>>,
    {
        Self::bind_inner(
            pipe_name,
            init_sddl,
            Some(hardened_sddl),
            pool_size,
            pool_size,
            lock_file,
            drop_audit,
            None,
            None,
            |f| spawner(Box::new(f)),
        )
    }

    #[cfg(test)]
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn bind_with_phase_hooks(
        pipe_name: &str,
        init_sddl: &str,
        hardened_sddl: &str,
        pool_size: u32,
        max_instances: u32,
        drop_audit: Option<Arc<SlotDropAudit>>,
        after_create: Option<Box<dyn FnOnce()>>,
        before_readback: Option<Box<dyn FnOnce(HANDLE)>>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_inner(
            pipe_name,
            init_sddl,
            Some(hardened_sddl),
            pool_size,
            max_instances,
            None,
            drop_audit,
            after_create,
            before_readback,
            |f| {
                std::thread::Builder::new()
                    .name("monio-pipe-pool".into())
                    .spawn(f)
            },
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn bind_inner<F>(
        pipe_name: &str,
        init_sddl: &str,
        hardened_sddl: Option<&str>,
        pool_size: u32,
        max_instances: u32,
        lock_file: Option<OwnedHandle>,
        #[cfg(test)] drop_audit: Option<Arc<SlotDropAudit>>,
        #[cfg(test)] after_create: Option<Box<dyn FnOnce()>>,
        #[cfg(test)] before_readback: Option<Box<dyn FnOnce(HANDLE)>>,
        spawner: F,
    ) -> io::Result<(Self, PoolLock)>
    where
        F: FnOnce(Box<dyn FnOnce() + Send>) -> io::Result<JoinHandle<()>>,
    {
        assert!((1..=61).contains(&pool_size), "WaitForMultipleObjects cap");
        let open_handles = Arc::new(AtomicUsize::new(0));
        let stop_ev = create_non_inheritable_event(true, false)?;
        let wake_ev = create_non_inheritable_event(false, false)?;

        #[cfg(test)]
        let mut raw_handles = Vec::with_capacity(pool_size as usize);

        let mut slots = Vec::with_capacity(pool_size as usize);
        for i in 0..pool_size {
            // P2-8 Phase 1: grant `WRITE_DAC` only as a handle access flag on instance 0 when
            // Phase-2 tightening is requested (never in any SDDL ACE). B3-4 narrows handle 0 via
            // DuplicateHandle(..., 0x0012_019B) and closes the original before arming.
            let grant_write_dac = i == 0 && hardened_sddl.is_some();
            let h = create_pipe_instance_inner(
                pipe_name,
                i == 0,
                max_instances,
                init_sddl,
                PIPE_BUFFER_BYTES,
                true,
                grant_write_dac,
            )?;
            #[cfg(test)]
            raw_handles.push(h.raw().0 as usize);
            let connect_ev = create_non_inheritable_event(true, false)?;
            slots.push(WaitingSlot {
                slot: i as usize,
                handle: Some(TrackedPipeHandle::new(h, open_handles.clone())),
                connect_ev,
                ov: Box::new(SendOverlapped(OVERLAPPED::default())),
                armed: false,
                #[cfg(test)]
                drop_audit: drop_audit.clone(),
            });
        }

        #[cfg(test)]
        if let Some(hook) = after_create {
            hook();
        }

        // B3-1 & B3-4: Harden BEFORE arming (`ConnectNamedPipe`) or publishing any endpoint file.
        // Order proven on Win11 kernel:
        //   1. SetSecurityInfo(inst0, hardened_sddl)
        //   2. DisconnectNamedPipe(0..n-1) — severs any foreign WRITE_DAC handle opened in Phase 1
        //      (subsequent foreign SetSecurityInfo fails with ERROR_PIPE_NOT_CONNECTED = 233)
        //   3. GetSecurityInfo read-back verification against canonical hardened DACL (fail closed)
        //   4. DuplicateHandle(inst0, 0x0012_019B) + close original WRITE_DAC handle
        if let Some(hardened) = hardened_sddl {
            let h0 = slots[0]
                .handle
                .as_ref()
                .expect("slot 0 handle present during bind")
                .raw();
            apply_hardened_pipe_dacl(h0, hardened)?;
            for s in &slots {
                let h = s
                    .handle
                    .as_ref()
                    .expect("slot handle present during Phase-2 disconnect")
                    .raw();
                unsafe {
                    DisconnectNamedPipe(h).map_err(|_| io::Error::last_os_error())?;
                }
            }
            #[cfg(test)]
            if let Some(hook) = before_readback {
                hook(h0);
            }
            verify_hardened_pipe_dacl(h0, hardened)?;
            let narrowed = narrow_pipe_handle(h0)?;
            #[cfg(test)]
            {
                raw_handles[0] = narrowed.raw().0 as usize;
            }
            // Swap in narrowed handle and drop old TrackedPipeHandle (closing original WRITE_DAC handle).
            let old = slots[0]
                .handle
                .replace(TrackedPipeHandle::new(narrowed, open_handles.clone()));
            drop(old);
        }

        // Arm all instances strictly after Phase-2 hardening & handle narrowing (M-02 I-1/I-2, B3-1).
        for s in &mut slots {
            if let Err(e) = s.arm() {
                for slot in &mut slots {
                    drop(slot.cancel_and_park());
                }
                return Err(e);
            }
        }

        let core = Arc::new(PoolCore {
            state: Mutex::new(PoolState {
                run: RunState::Running,
                closing: Vec::new(),
                rearm: Vec::new(),
                parked: Vec::new(),
            }),
            accept_q: AcceptQueue::new(),
            stop_ev,
            wake_ev,
            open_handles,
            #[cfg(test)]
            test_skip_stop_on_drop: AtomicBool::new(false),
            #[cfg(test)]
            test_v03_close_before_unlink: AtomicBool::new(false),
            #[cfg(test)]
            test_buggy_close_all_on_stop: AtomicBool::new(false),
            #[cfg(test)]
            test_all_raw_handles: Mutex::new(raw_handles),
            #[cfg(test)]
            test_join_timed_out: AtomicBool::new(false),
            #[cfg(test)]
            test_stall_gate: Mutex::new(None),
            #[cfg(test)]
            test_stall_before_park_gate: Mutex::new(None),
            #[cfg(test)]
            test_skip_accept_wake_on_stop: AtomicBool::new(false),
            #[cfg(test)]
            test_skip_park_on_panic: AtomicBool::new(false),
            #[cfg(test)]
            test_rearm_count: AtomicUsize::new(0),
            #[cfg(test)]
            test_panic_on_stop: AtomicBool::new(false),
            #[cfg(test)]
            test_panic_while_running: AtomicBool::new(false),
        });

        let (done_tx, done_rx) = mpsc::channel();
        let core_th = core.clone();
        let done_guard = PoolDoneGuard(Some(done_tx));
        let pool_thread = spawner(Box::new(move || {
            run_pool_thread(done_guard, core_th, slots);
        }))?;

        let listener = Self { core: core.clone() };
        let lock = PoolLock {
            core,
            pool_thread: Some(pool_thread),
            pool_done_rx: Some(done_rx),
            join_timeout: POOL_JOIN_TIMEOUT,
            endpoint_path: None,
            _lock_file: lock_file,
        };
        Ok((listener, lock))
    }

    pub(crate) fn accept(&self) -> io::Result<PipeStream> {
        self.core.accept_q.pop_blocking()
    }

    #[cfg(test)]
    pub(crate) fn accept_timeout(&self, timeout: Duration) -> io::Result<PipeStream> {
        self.core.accept_q.pop_timeout(timeout)
    }

    /// Stops the pool (used by `RunningHost::stop_inner`). Wakes any blocked `accept()`
    /// immediately via `AcceptQueue::stop_and_drain` even if the pool thread is wedged (MF-6).
    pub(crate) fn stop(&self, lock: &mut PoolLock) {
        lock.stop_pool();
    }

    pub(crate) fn open_handle_count(&self) -> usize {
        self.core.open_handle_count()
    }
}

/// Ensures that even if `run_pool_thread` unwinds via panic while `RunState::Running`, all
/// remaining waiting/closing/rearm handles are cancelled and **parked** (not closed while
/// `host.endpoint` may still exist on disk) and any blocked `accept()` is woken (MF-7).
struct PoolSlotsGuard {
    core: Arc<PoolCore>,
    slots: Vec<WaitingSlot>,
    unsent_drops: Vec<PipeStream>,
    park_buf: Vec<TrackedPipeHandle>,
}

impl PoolSlotsGuard {
    fn park_remaining(&mut self) {
        self.unsent_drops.clear();
        let (closing_handles, rearm_handles) = {
            let mut st = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.run == RunState::Running {
                st.run = RunState::Stopping;
            }
            let c: Vec<TrackedPipeHandle> = st.closing.drain(..).map(|e| e.handle).collect();
            let r: Vec<TrackedPipeHandle> = st.rearm.drain(..).map(|(_, h)| h).collect();
            (c, r)
        };
        unsafe {
            let _ = SetEvent(self.core.stop_ev.raw());
            let _ = SetEvent(self.core.wake_ev.raw());
        }
        let drained = self.core.accept_q.stop_and_drain();
        drop(drained);

        for h in closing_handles.into_iter().chain(rearm_handles) {
            unsafe {
                let _ = CancelIoEx(h.raw(), None);
                let _ = DisconnectNamedPipe(h.raw());
            }
            self.park_buf.push(h);
        }
        for s in &mut self.slots {
            if let Some(h) = s.cancel_and_park() {
                self.park_buf.push(h);
            }
        }
        if !self.park_buf.is_empty() {
            let mut st = self.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.run == RunState::Released {
                let to_drop = std::mem::take(&mut self.park_buf);
                drop(st);
                drop(to_drop);
            } else {
                st.parked.append(&mut self.park_buf);
            }
        }
    }
}

impl Drop for PoolSlotsGuard {
    fn drop(&mut self) {
        self.unsent_drops.clear();
        #[cfg(test)]
        if self.core.test_skip_park_on_panic.load(Ordering::SeqCst) {
            // Negative control (MF-7c): still wake accept, but let `WaitingSlot::drop` close
            // handles directly instead of parking them while `endpoint` exists.
            let drained = self.core.accept_q.stop_and_drain();
            drop(drained);
            return;
        }
        self.park_remaining();
    }
}

fn run_pool_thread(_done_guard: PoolDoneGuard, core: Arc<PoolCore>, slots: Vec<WaitingSlot>) {
    let mut guard = PoolSlotsGuard {
        core,
        slots,
        unsent_drops: Vec::new(),
        park_buf: Vec::new(),
    };

    loop {
        // Drop any streams returned from failed sends outside `core.state` mutex!
        guard.unsent_drops.clear();

        #[cfg(test)]
        if guard.core.test_panic_while_running.load(Ordering::SeqCst) {
            panic!("injected pool thread panic while Running");
        }

        // Check stop + collect re-arm requests & process non-blocking closing drains.
        let (stopping, has_closing, rearm_list) = {
            let mut st = guard.core.state.lock().unwrap_or_else(|e| e.into_inner());
            if st.run != RunState::Running {
                let mut closing_handles: Vec<TrackedPipeHandle> =
                    st.closing.drain(..).map(|c| c.handle).collect();
                let mut rearm_handles: Vec<TrackedPipeHandle> =
                    st.rearm.drain(..).map(|(_, h)| h).collect();
                drop(st);
                for h in closing_handles.drain(..).chain(rearm_handles.drain(..)) {
                    unsafe {
                        let _ = CancelIoEx(h.raw(), None);
                        let _ = DisconnectNamedPipe(h.raw());
                    }
                    guard.park_buf.push(h);
                }
                (true, false, Vec::new())
            } else {
                // Poll all Closing entries without blocking (v0.3/01 §3.4: PeekNamedPipe or 250 ms).
                let now = Instant::now();
                let mut still_closing = Vec::new();
                let mut ready_to_rearm = std::mem::take(&mut st.rearm);
                for entry in st.closing.drain(..) {
                    if client_gone_or_expired(&entry.handle, entry.since, now) {
                        ready_to_rearm.push((entry.slot, entry.handle));
                    } else {
                        still_closing.push(entry);
                    }
                }
                st.closing = still_closing;
                (false, !st.closing.is_empty(), ready_to_rearm)
            }
        };

        if stopping {
            #[cfg(test)]
            if guard.core.test_panic_on_stop.load(Ordering::SeqCst) {
                panic!("injected pool thread panic while slots are armed");
            }
            #[cfg(test)]
            if let Some(gate) = guard
                .core
                .test_stall_before_park_gate
                .lock()
                .unwrap()
                .take()
            {
                let _ = gate.recv();
            }
            guard.park_remaining();
            #[cfg(test)]
            if let Some(gate) = guard.core.test_stall_gate.lock().unwrap().take() {
                let _ = gate.recv();
            }
            return;
        }

        // Disconnect and re-arm returned handles outside `core.state` mutex!
        for (slot_idx, h) in rearm_list {
            unsafe {
                let _ = CancelIoEx(h.raw(), None);
                let _ = DisconnectNamedPipe(h.raw());
            }
            let s = &mut guard.slots[slot_idx];
            s.handle = Some(h);
            s.armed = false;
            if let Err(e) = s.arm() {
                log_stderr(format_args!(
                    "monio: failed to re-arm pipe slot {slot_idx}: {e}"
                ));
                if let Some(bad_h) = s.handle.take() {
                    guard.park_buf.push(bad_h);
                }
            } else {
                #[cfg(test)]
                guard.core.test_rearm_count.fetch_add(1, Ordering::SeqCst);
            }
        }
        if !guard.park_buf.is_empty() {
            let mut st = guard.core.state.lock().unwrap_or_else(|e| e.into_inner());
            st.parked.append(&mut guard.park_buf);
        }

        // Build WFMO handle array: stop_ev at index 0 (priority), wake_ev at index 1, then waiting slots.
        let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(guard.slots.len() + 2);
        wait_handles.push(guard.core.stop_ev.raw());
        wait_handles.push(guard.core.wake_ev.raw());
        let mut wait_slot_indices: Vec<usize> = Vec::with_capacity(guard.slots.len());
        for s in &guard.slots {
            if s.armed && s.handle.is_some() {
                wait_handles.push(s.connect_ev.raw());
                wait_slot_indices.push(s.slot);
            }
        }

        let timeout_ms = if has_closing {
            CLOSING_POLL_STEP.as_millis() as u32
        } else {
            windows::Win32::System::Threading::INFINITE
        };
        let w = unsafe { WaitForMultipleObjects(&wait_handles, false, timeout_ms) };
        if w == WAIT_TIMEOUT {
            continue;
        }
        let idx = w.0.wrapping_sub(WAIT_OBJECT_0.0) as usize;
        if idx == 0 || idx == 1 {
            continue; // top of loop handles Stopping or processes closing/rearm
        }
        let slot_pos = idx - 2;
        if slot_pos >= wait_slot_indices.len() {
            std::thread::sleep(Duration::from_millis(5));
            continue;
        }
        // Sweep all signalled connect events (O-07) unless stop_ev fires.
        for &slot_idx in &wait_slot_indices[slot_pos..] {
            if unsafe { WaitForSingleObject(guard.core.stop_ev.raw(), 0) } == WAIT_OBJECT_0 {
                break;
            }
            if unsafe { WaitForSingleObject(guard.slots[slot_idx].connect_ev.raw(), 0) }
                != WAIT_OBJECT_0
            {
                continue;
            }
            let closed_ev = match create_non_inheritable_event(true, false) {
                Ok(ev) => ev,
                Err(_) => {
                    std::thread::sleep(Duration::from_millis(5));
                    break;
                }
            };
            let s = &mut guard.slots[slot_idx];
            let mut tr = 0u32;
            let gor = unsafe {
                GetOverlappedResult(s.handle.as_ref().unwrap().raw(), &s.ov.0, &mut tr, true)
            };
            s.armed = false;
            let h = s.handle.take().unwrap();
            if gor.is_err() {
                // Re-arm slot if ConnectNamedPipe failed spuriously.
                unsafe {
                    let _ = DisconnectNamedPipe(h.raw());
                }
                s.handle = Some(h);
                if let Err(e) = s.arm() {
                    log_stderr(format_args!(
                        "monio: failed to re-arm pipe slot {slot_idx}: {e}"
                    ));
                    if let Some(bad_h) = s.handle.take() {
                        guard.park_buf.push(bad_h);
                    }
                } else {
                    #[cfg(test)]
                    guard.core.test_rearm_count.fetch_add(1, Ordering::SeqCst);
                }
                continue;
            }
            let stream =
                PipeStream::new_pooled_with_event(h, slot_idx, guard.core.clone(), closed_ev);
            if let Some(Ok(returned)) = guard.core.accept_q.push(Ok(stream)) {
                // Do NOT drop while holding mutex (14 §3 note 2): queue for drop at loop top.
                guard.unsent_drops.push(returned);
            }
        }
        if !guard.park_buf.is_empty() {
            let mut st = guard.core.state.lock().unwrap_or_else(|e| e.into_inner());
            st.parked.append(&mut guard.park_buf);
        }
    }
}

fn client_gone_or_expired(h: &TrackedPipeHandle, since: Instant, now: Instant) -> bool {
    if now.saturating_duration_since(since) >= CLOSING_DRAIN_BUDGET {
        return true;
    }
    let mut avail = 0u32;
    let ok = unsafe { PeekNamedPipe(h.raw(), None, 0, None, Some(&mut avail), None).is_ok() };
    if ok {
        return false;
    }
    let err = unsafe { GetLastError() };
    err == ERROR_BROKEN_PIPE || err == ERROR_PIPE_NOT_CONNECTED
}
