use super::OwnedHandle;
use super::pipe::{PIPE_BUFFER_BYTES, PipeStream};
use super::security::{create_non_inheritable_event, create_pipe_instance_with_flags};
use std::collections::VecDeque;
use std::io;
use std::path::PathBuf;
#[cfg(test)]
use std::sync::atomic::AtomicBool;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, mpsc};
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
    test_rearm_count: AtomicUsize,
    #[cfg(test)]
    test_panic_on_stop: AtomicBool,
}

impl PoolCore {
    pub(crate) fn open_handle_count(&self) -> usize {
        self.open_handles.load(Ordering::SeqCst)
    }

    #[cfg(test)]
    pub(crate) fn test_counts(&self) -> (usize, usize, usize) {
        let st = self.state.lock().unwrap();
        (st.closing.len(), st.rearm.len(), st.parked.len())
    }

    #[cfg(test)]
    pub(crate) fn test_rearm_count(&self) -> usize {
        self.test_rearm_count.load(Ordering::SeqCst)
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
    pub(crate) fn set_test_panic_on_stop(&self, panic_on_stop: bool) {
        self.test_panic_on_stop
            .store(panic_on_stop, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn test_force_stop_and_release(&self, th: Option<JoinHandle<()>>) {
        {
            let mut st = self.state.lock().unwrap();
            if st.run == RunState::Running {
                st.run = RunState::Stopping;
            }
        }
        unsafe {
            let _ = SetEvent(self.stop_ev.raw());
            let _ = SetEvent(self.wake_ev.raw());
        }
        if let Some(t) = th {
            let _ = t.join();
        }
        let to_close = {
            let mut st = self.state.lock().unwrap();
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
            let mut st = self.state.lock().unwrap();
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
        let mut st = self.state.lock().unwrap();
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
    accept_rx_for_cleanup: Option<mpsc::Receiver<io::Result<PipeStream>>>,
}

impl PoolLock {
    pub(crate) fn core(&self) -> &Arc<PoolCore> {
        &self.core
    }

    pub(crate) fn set_endpoint_path(&mut self, path: PathBuf) {
        self.endpoint_path = Some(path);
    }

    pub(crate) fn attach_cleanup_rx(&mut self, rx: mpsc::Receiver<io::Result<PipeStream>>) {
        self.accept_rx_for_cleanup = Some(rx);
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
            let mut st = self.core.state.lock().unwrap();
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
                        eprintln!(
                            "monio: failed to remove endpoint file {} before closing pipes: {e}",
                            ep.display()
                        );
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

        // Step 2: drain any unconsumed accepted streams before joining pool thread.
        if let Some(rx) = self.accept_rx_for_cleanup.take() {
            while let Ok(item) = rx.try_recv() {
                drop(item);
            }
        }

        // Step 2b: stop pool if still Running (covers failed start after bind/publish per Q-01).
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
                eprintln!(
                    "monio: pool thread did not exit within {:?}; keeping handles and lock file until process exit",
                    self.join_timeout
                );
                #[cfg(test)]
                self.core.test_join_timed_out.store(true, Ordering::SeqCst);
                // v0.5 §1.1: do not close handles the pool thread may still use; keep lock file
                // locked until process exit.
                std::mem::forget(self.core.clone());
                if let Some(lf) = self._lock_file.take() {
                    std::mem::forget(lf);
                }
                std::mem::forget(th);
                return;
            }
        }

        // Step 4: transition to Released and close all parked handles outside mutex.
        let to_close = {
            let mut st = self.core.state.lock().unwrap();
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
    accept_rx: Mutex<Option<mpsc::Receiver<io::Result<PipeStream>>>>,
    ready_queue: Mutex<VecDeque<PipeStream>>,
}

impl PipePoolListener {
    /// Creates all `pool_size` instances (instance 0 with `FILE_FLAG_FIRST_PIPE_INSTANCE`),
    /// arms every instance before returning, and starts the single pool thread.
    pub(crate) fn bind(
        pipe_name: &str,
        sddl: &str,
        pool_size: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_with_max(pipe_name, sddl, pool_size, pool_size, lock_file)
    }

    pub(crate) fn bind_with_max(
        pipe_name: &str,
        sddl: &str,
        pool_size: u32,
        max_instances: u32,
        lock_file: Option<OwnedHandle>,
    ) -> io::Result<(Self, PoolLock)> {
        Self::bind_inner(
            pipe_name,
            sddl,
            pool_size,
            max_instances,
            lock_file,
            #[cfg(test)]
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
        sddl: &str,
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
            sddl,
            pool_size,
            pool_size,
            lock_file,
            drop_audit,
            |f| spawner(Box::new(f)),
        )
    }

    fn bind_inner<F>(
        pipe_name: &str,
        sddl: &str,
        pool_size: u32,
        max_instances: u32,
        lock_file: Option<OwnedHandle>,
        #[cfg(test)] drop_audit: Option<Arc<SlotDropAudit>>,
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
            let h = create_pipe_instance_with_flags(
                pipe_name,
                i == 0,
                max_instances,
                sddl,
                PIPE_BUFFER_BYTES,
                true,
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

        // Arm all instances before exposing the listener or writing any endpoint file (M-02 I-1/I-2).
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
            test_rearm_count: AtomicUsize::new(0),
            #[cfg(test)]
            test_panic_on_stop: AtomicBool::new(false),
        });

        let (tx, rx) = mpsc::channel();
        let (done_tx, done_rx) = mpsc::channel();
        let core_th = core.clone();
        let done_guard = PoolDoneGuard(Some(done_tx));
        let pool_thread = spawner(Box::new(move || {
            run_pool_thread(done_guard, core_th, slots, tx);
        }))?;

        let listener = Self {
            core: core.clone(),
            accept_rx: Mutex::new(Some(rx)),
            ready_queue: Mutex::new(VecDeque::new()),
        };
        let lock = PoolLock {
            core,
            pool_thread: Some(pool_thread),
            pool_done_rx: Some(done_rx),
            join_timeout: POOL_JOIN_TIMEOUT,
            endpoint_path: None,
            _lock_file: lock_file,
            accept_rx_for_cleanup: None,
        };
        Ok((listener, lock))
    }

    pub(crate) fn accept(&self) -> io::Result<PipeStream> {
        if let Some(s) = self.ready_queue.lock().unwrap().pop_front() {
            return Ok(s);
        }
        let rx_guard = self.accept_rx.lock().unwrap();
        let Some(rx) = rx_guard.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "listener stopped",
            ));
        };
        match rx.recv() {
            Ok(res) => res,
            Err(_) => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "listener stopped",
            )),
        }
    }

    #[cfg(test)]
    pub(crate) fn accept_timeout(&self, timeout: Duration) -> io::Result<PipeStream> {
        if let Some(s) = self.ready_queue.lock().unwrap().pop_front() {
            return Ok(s);
        }
        let rx_guard = self.accept_rx.lock().unwrap();
        let Some(rx) = rx_guard.as_ref() else {
            return Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "listener stopped",
            ));
        };
        match rx.recv_timeout(timeout) {
            Ok(res) => res,
            Err(mpsc::RecvTimeoutError::Timeout) => {
                Err(io::Error::new(io::ErrorKind::TimedOut, "accept timed out"))
            }
            Err(mpsc::RecvTimeoutError::Disconnected) => Err(io::Error::new(
                io::ErrorKind::ConnectionAborted,
                "listener stopped",
            )),
        }
    }

    /// Stops the pool (used by `RunningHost::stop_inner`). Stops the pool thread FIRST so any
    /// blocked `accept()` unblocks and releases the `accept_rx` mutex before draining.
    pub(crate) fn stop(&self, lock: &mut PoolLock) {
        lock.stop_pool();
        if let Some(rx) = self.accept_rx.lock().unwrap().take() {
            lock.attach_cleanup_rx(rx);
        }
        self.ready_queue.lock().unwrap().clear();
    }

    #[cfg(test)]
    pub(crate) fn test_stop_deadlock_order(&self, lock: &mut PoolLock) {
        if let Some(rx) = self.accept_rx.lock().unwrap().take() {
            lock.attach_cleanup_rx(rx);
        }
        self.ready_queue.lock().unwrap().clear();
        lock.stop_pool();
    }

    pub(crate) fn open_handle_count(&self) -> usize {
        self.core.open_handle_count()
    }
}

fn run_pool_thread(
    _done_guard: PoolDoneGuard,
    core: Arc<PoolCore>,
    mut slots: Vec<WaitingSlot>,
    tx: mpsc::Sender<io::Result<PipeStream>>,
) {
    let mut unsent_drops: Vec<PipeStream> = Vec::new();
    let mut park_buf: Vec<TrackedPipeHandle> = Vec::new();

    loop {
        // Drop any streams returned from failed sends outside `core.state` mutex!
        unsent_drops.clear();

        // Check stop + collect re-arm requests & process non-blocking closing drains.
        let (stopping, has_closing, rearm_list) = {
            let mut st = core.state.lock().unwrap();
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
                    park_buf.push(h);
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
            if core.test_panic_on_stop.load(Ordering::SeqCst) {
                panic!("injected pool thread panic while slots are armed");
            }
            for s in &mut slots {
                if let Some(h) = s.cancel_and_park() {
                    park_buf.push(h);
                }
            }
            {
                let mut st = core.state.lock().unwrap();
                st.parked.append(&mut park_buf);
            }
            #[cfg(test)]
            if let Some(gate) = core.test_stall_gate.lock().unwrap().take() {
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
            let s = &mut slots[slot_idx];
            s.handle = Some(h);
            s.armed = false;
            if let Err(e) = s.arm() {
                eprintln!("monio: failed to re-arm pipe slot {slot_idx}: {e}");
                if let Some(bad_h) = s.handle.take() {
                    park_buf.push(bad_h);
                }
            } else {
                #[cfg(test)]
                core.test_rearm_count.fetch_add(1, Ordering::SeqCst);
            }
        }
        if !park_buf.is_empty() {
            let mut st = core.state.lock().unwrap();
            st.parked.append(&mut park_buf);
        }

        // Build WFMO handle array: stop_ev at index 0 (priority), wake_ev at index 1, then waiting slots.
        let mut wait_handles: Vec<HANDLE> = Vec::with_capacity(slots.len() + 2);
        wait_handles.push(core.stop_ev.raw());
        wait_handles.push(core.wake_ev.raw());
        let mut wait_slot_indices: Vec<usize> = Vec::with_capacity(slots.len());
        for s in &slots {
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
            if unsafe { WaitForSingleObject(core.stop_ev.raw(), 0) } == WAIT_OBJECT_0 {
                break;
            }
            if unsafe { WaitForSingleObject(slots[slot_idx].connect_ev.raw(), 0) } != WAIT_OBJECT_0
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
            let s = &mut slots[slot_idx];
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
                    eprintln!("monio: failed to re-arm pipe slot {slot_idx}: {e}");
                    if let Some(bad_h) = s.handle.take() {
                        park_buf.push(bad_h);
                    }
                } else {
                    #[cfg(test)]
                    core.test_rearm_count.fetch_add(1, Ordering::SeqCst);
                }
                continue;
            }
            let stream = PipeStream::new_pooled_with_event(h, slot_idx, core.clone(), closed_ev);
            if let Err(mpsc::SendError(Ok(returned))) = tx.send(Ok(stream)) {
                // Do NOT drop while holding mutex (14 §3 note 2): queue for drop at loop top.
                unsent_drops.push(returned);
            }
        }
        if !park_buf.is_empty() {
            let mut st = core.state.lock().unwrap();
            st.parked.append(&mut park_buf);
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
