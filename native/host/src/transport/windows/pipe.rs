use super::OwnedHandle;
use super::pool::{PoolCore, TrackedPipeHandle};
use super::security::create_non_inheritable_event;
use std::io;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use windows::Win32::Foundation::{
    ERROR_BROKEN_PIPE, ERROR_IO_PENDING, ERROR_NO_DATA, ERROR_OPERATION_ABORTED,
    ERROR_PIPE_NOT_CONNECTED, GetLastError, HANDLE, WAIT_EVENT, WAIT_OBJECT_0, WAIT_TIMEOUT,
};
use windows::Win32::Storage::FileSystem::{ReadFile, WriteFile};
use windows::Win32::System::IO::{CancelIoEx, GetOverlappedResult, OVERLAPPED};
use windows::Win32::System::Threading::{INFINITE, SetEvent, WaitForMultipleObjects};

/// Pipe pool size planned for M-02 (<= 63 so WaitForMultipleObjects covers all connect events + stop).
#[allow(dead_code)]
pub(crate) const PIPE_POOL: u32 = 48;
/// Advisory buffer size requested for pipe inbound/outbound buffers (64 KiB).
#[allow(dead_code)]
pub(crate) const PIPE_BUFFER_BYTES: u32 = 64 * 1024;
/// Per-chunk overlapped write size (16 KiB) per v0.3/01 §3.2.
pub(crate) const MAX_WRITE_CHUNK: usize = 16 * 1024;

enum PipeSlotHandle {
    Standalone(OwnedHandle),
    Pooled {
        handle: Option<TrackedPipeHandle>,
        slot: usize,
        pool: Arc<PoolCore>,
    },
}

impl PipeSlotHandle {
    fn raw(&self) -> HANDLE {
        match self {
            Self::Standalone(h) => h.raw(),
            Self::Pooled { handle, .. } => handle.as_ref().expect("pipe handle present").raw(),
        }
    }
}

impl Drop for PipeSlotHandle {
    fn drop(&mut self) {
        if let Self::Pooled { handle, slot, pool } = self
            && let Some(h) = handle.take()
        {
            pool.return_handle(*slot, h);
        }
    }
}

struct Inner {
    handle: PipeSlotHandle,
    closed: AtomicBool,
    closed_event: OwnedHandle,
    prefix: Mutex<Option<(usize, [u8; 4])>>,
    write_timeout: Mutex<Option<Duration>>,
    read_timeout: Mutex<Option<Duration>>,
    client_token: Mutex<Option<OwnedHandle>>,
    #[cfg(test)]
    fault_fail_restricted_query: AtomicBool,
    #[cfg(test)]
    test_write_chunk_bytes: std::sync::atomic::AtomicUsize,
}

/// Overlapped named pipe stream with `closed_event` + `CancelIoEx` cancellation and
/// 16 KiB chunked write timeouts. When created via `new_pooled`, the last clone returns the
/// pipe handle to `PoolCore` for 250 ms closing drain / H17c Mode A parking / re-arming.
#[derive(Clone)]
pub(crate) struct PipeStream {
    inner: Arc<Inner>,
}

impl PipeStream {
    pub(crate) fn new_standalone(handle: OwnedHandle) -> io::Result<Self> {
        let closed_event = create_non_inheritable_event(true, false)?;
        Ok(Self {
            inner: Arc::new(Inner {
                handle: PipeSlotHandle::Standalone(handle),
                closed: AtomicBool::new(false),
                closed_event,
                prefix: Mutex::new(None),
                write_timeout: Mutex::new(None),
                read_timeout: Mutex::new(None),
                client_token: Mutex::new(None),
                #[cfg(test)]
                fault_fail_restricted_query: AtomicBool::new(false),
                #[cfg(test)]
                test_write_chunk_bytes: std::sync::atomic::AtomicUsize::new(MAX_WRITE_CHUNK),
            }),
        })
    }

    pub(crate) fn new_pooled_with_event(
        handle: TrackedPipeHandle,
        slot: usize,
        pool: Arc<PoolCore>,
        closed_event: OwnedHandle,
    ) -> Self {
        Self {
            inner: Arc::new(Inner {
                handle: PipeSlotHandle::Pooled {
                    handle: Some(handle),
                    slot,
                    pool,
                },
                closed: AtomicBool::new(false),
                closed_event,
                prefix: Mutex::new(None),
                write_timeout: Mutex::new(None),
                read_timeout: Mutex::new(None),
                client_token: Mutex::new(None),
                #[cfg(test)]
                fault_fail_restricted_query: AtomicBool::new(false),
                #[cfg(test)]
                test_write_chunk_bytes: std::sync::atomic::AtomicUsize::new(MAX_WRITE_CHUNK),
            }),
        }
    }

    #[cfg(test)]
    pub(crate) fn set_test_write_chunk_bytes(&self, bytes: usize) {
        self.inner
            .test_write_chunk_bytes
            .store(bytes.max(1), Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn set_fault_fail_restricted_query(&self, fail: bool) {
        self.inner
            .fault_fail_restricted_query
            .store(fail, Ordering::SeqCst);
    }

    #[cfg(test)]
    pub(crate) fn fault_fail_restricted_query(&self) -> bool {
        self.inner
            .fault_fail_restricted_query
            .load(Ordering::SeqCst)
    }

    pub(crate) fn handle(&self) -> HANDLE {
        self.inner.handle.raw()
    }

    pub(crate) fn set_prefix(&self, prefix: [u8; 4]) {
        *self.inner.prefix.lock().unwrap() = Some((0, prefix));
    }

    pub(crate) fn set_client_token(&self, token: OwnedHandle) {
        *self.inner.client_token.lock().unwrap() = Some(token);
    }

    pub(crate) fn try_clone(&self) -> io::Result<Self> {
        Ok(Self {
            inner: self.inner.clone(),
        })
    }

    pub(crate) fn set_write_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        *self.inner.write_timeout.lock().unwrap() = dur;
        Ok(())
    }

    pub(crate) fn set_read_timeout(&self, dur: Option<Duration>) -> io::Result<()> {
        *self.inner.read_timeout.lock().unwrap() = dur;
        Ok(())
    }

    /// Cancels all pending overlapped operations on the handle without calling
    /// `DisconnectNamedPipe` so any already-buffered reply remains readable by the client.
    pub(crate) fn shutdown(&self, _how: std::net::Shutdown) -> io::Result<()> {
        self.inner.closed.store(true, Ordering::SeqCst);
        unsafe {
            SetEvent(self.inner.closed_event.raw()).map_err(|_| io::Error::last_os_error())?;
            let _ = CancelIoEx(self.inner.handle.raw(), None);
        }
        Ok(())
    }

    /// Reads exactly 4 bytes bounded by the single absolute deadline `due`, aborting promptly
    /// if `shutdown` fires. Used by `admit` before impersonation.
    pub(crate) fn read_prefix_until(&self, buf: &mut [u8; 4], due: Instant) -> io::Result<()> {
        let mut off = 0usize;
        while off < 4 {
            let now = Instant::now();
            if now >= due {
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "pre-auth admission deadline expired",
                ));
            }
            let rem = due.saturating_duration_since(now);
            let n = self.overlapped_read(&mut buf[off..], Some(rem))?;
            if n == 0 {
                return Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    "client closed pipe before sending 4-byte prefix",
                ));
            }
            off += n;
        }
        Ok(())
    }

    fn overlapped_read(&self, buf: &mut [u8], timeout: Option<Duration>) -> io::Result<usize> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Ok(0);
        }
        let op_ev = create_non_inheritable_event(true, false)?;
        let mut ov = OVERLAPPED {
            hEvent: op_ev.raw(),
            ..Default::default()
        };
        let mut n = 0u32;
        let to_read = buf.len().min(u32::MAX as usize) as u32;
        let r = unsafe {
            ReadFile(
                self.inner.handle.raw(),
                Some(&mut buf[..to_read as usize]),
                Some(&mut n),
                Some(&mut ov),
            )
        };
        match r {
            Ok(()) => Ok(n as usize),
            Err(_) => {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return map_read_error(err, self.inner.closed.load(Ordering::SeqCst));
                }
                let wait_ms = timeout_to_ms(timeout);
                let waits = [op_ev.raw(), self.inner.closed_event.raw()];
                let w = unsafe { WaitForMultipleObjects(&waits, false, wait_ms) };
                if w == WAIT_OBJECT_0 {
                    let mut tr = 0u32;
                    let gor =
                        unsafe { GetOverlappedResult(self.inner.handle.raw(), &ov, &mut tr, true) };
                    return match gor {
                        Ok(()) => Ok(tr as usize),
                        Err(_) => {
                            let e = unsafe { GetLastError() };
                            map_read_error(e, self.inner.closed.load(Ordering::SeqCst))
                        }
                    };
                }
                // closed_event or timeout: cancel this op and wait for completion before ov/buf drop.
                unsafe {
                    let _ = CancelIoEx(self.inner.handle.raw(), Some(&ov));
                    let mut tr = 0u32;
                    let gor = GetOverlappedResult(self.inner.handle.raw(), &ov, &mut tr, true);
                    if gor.is_ok() {
                        return Ok(tr as usize);
                    }
                    let e = GetLastError();
                    if w == WAIT_EVENT(WAIT_OBJECT_0.0 + 1)
                        || self.inner.closed.load(Ordering::SeqCst)
                    {
                        return Ok(0);
                    }
                    if w == WAIT_TIMEOUT && e == ERROR_OPERATION_ABORTED {
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "pipe read timed out",
                        ));
                    }
                    map_read_error(e, false)
                }
            }
        }
    }

    fn overlapped_write_chunk(&self, buf: &[u8], timeout: Option<Duration>) -> io::Result<usize> {
        if self.inner.closed.load(Ordering::SeqCst) {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
        }
        let op_ev = create_non_inheritable_event(true, false)?;
        let mut ov = OVERLAPPED {
            hEvent: op_ev.raw(),
            ..Default::default()
        };
        let mut n = 0u32;
        #[cfg(test)]
        let max_chunk = self.inner.test_write_chunk_bytes.load(Ordering::SeqCst);
        #[cfg(not(test))]
        let max_chunk = MAX_WRITE_CHUNK;
        let to_write = buf.len().min(max_chunk) as u32;
        let r = unsafe {
            WriteFile(
                self.inner.handle.raw(),
                Some(&buf[..to_write as usize]),
                Some(&mut n),
                Some(&mut ov),
            )
        };
        match r {
            Ok(()) => Ok(n as usize),
            Err(_) => {
                let err = unsafe { GetLastError() };
                if err != ERROR_IO_PENDING {
                    return map_write_error(err);
                }
                let wait_ms = timeout_to_ms(timeout);
                let waits = [op_ev.raw(), self.inner.closed_event.raw()];
                let w = unsafe { WaitForMultipleObjects(&waits, false, wait_ms) };
                if w == WAIT_OBJECT_0 {
                    let mut tr = 0u32;
                    let gor =
                        unsafe { GetOverlappedResult(self.inner.handle.raw(), &ov, &mut tr, true) };
                    return match gor {
                        Ok(()) => Ok(tr as usize),
                        Err(_) => map_write_error(unsafe { GetLastError() }),
                    };
                }
                unsafe {
                    let _ = CancelIoEx(self.inner.handle.raw(), Some(&ov));
                    let mut tr = 0u32;
                    let gor = GetOverlappedResult(self.inner.handle.raw(), &ov, &mut tr, true);
                    if w == WAIT_EVENT(WAIT_OBJECT_0.0 + 1)
                        || self.inner.closed.load(Ordering::SeqCst)
                    {
                        return Err(io::Error::new(io::ErrorKind::BrokenPipe, "pipe closed"));
                    }
                    if w == WAIT_TIMEOUT {
                        // v0.3/01 §3.3: close stream after timed-out write; never continue.
                        let _ = self.shutdown(std::net::Shutdown::Both);
                        if gor.is_ok() && tr > 0 {
                            return Err(io::Error::new(
                                io::ErrorKind::TimedOut,
                                "pipe write timed out after partial send",
                            ));
                        }
                        return Err(io::Error::new(
                            io::ErrorKind::TimedOut,
                            "pipe write timed out",
                        ));
                    }
                    match gor {
                        Ok(()) => Ok(tr as usize),
                        Err(_) => map_write_error(GetLastError()),
                    }
                }
            }
        }
    }
}

impl io::Read for PipeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        {
            let mut guard = self.inner.prefix.lock().unwrap();
            if let Some((off, p)) = *guard {
                let avail = 4 - off;
                let n = avail.min(buf.len());
                buf[..n].copy_from_slice(&p[off..off + n]);
                if off + n >= 4 {
                    *guard = None;
                } else {
                    *guard = Some((off + n, p));
                }
                return Ok(n);
            }
        }
        let timeout = *self.inner.read_timeout.lock().unwrap();
        self.overlapped_read(buf, timeout)
    }
}

impl io::Write for PipeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        let timeout = *self.inner.write_timeout.lock().unwrap();
        self.overlapped_write_chunk(buf, timeout)
    }

    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

fn timeout_to_ms(dur: Option<Duration>) -> u32 {
    match dur {
        None => INFINITE,
        Some(d) => d.as_millis().clamp(1, u32::MAX as u128 - 1) as u32,
    }
}

fn map_read_error(
    err: windows::Win32::Foundation::WIN32_ERROR,
    is_closed: bool,
) -> io::Result<usize> {
    if err == ERROR_BROKEN_PIPE
        || err == ERROR_PIPE_NOT_CONNECTED
        || err == ERROR_NO_DATA
        || (is_closed && err == ERROR_OPERATION_ABORTED)
    {
        Ok(0)
    } else {
        Err(io::Error::from_raw_os_error(err.0 as i32))
    }
}

fn map_write_error(err: windows::Win32::Foundation::WIN32_ERROR) -> io::Result<usize> {
    if err == ERROR_BROKEN_PIPE
        || err == ERROR_PIPE_NOT_CONNECTED
        || err == ERROR_NO_DATA
        || err == ERROR_OPERATION_ABORTED
    {
        Err(io::Error::new(
            io::ErrorKind::BrokenPipe,
            format!("pipe write closed ({})", err.0),
        ))
    } else {
        Err(io::Error::from_raw_os_error(err.0 as i32))
    }
}
