//! MIT-SHM segment backed by a `memfd`, passed to the X server with `ShmAttachFd` (SHM 1.2). The
//! server writes the picture into the shared memory and the reply carries no pixel bytes.
//! If any step is missing or refused, the caller falls back to the core `GetImage` request.

use std::os::fd::{FromRawFd, OwnedFd};
use x11rb::protocol::shm;
use x11rb::rust_connection::RustConnection;

pub(crate) struct ShmSeg {
    pub seg: shm::Seg,
    map: *mut u8,
    pub cap: usize,
}

// SAFETY: the mapping is owned by this value alone and is only read through `&self`.
unsafe impl Send for ShmSeg {}

impl ShmSeg {
    /// Create `cap` bytes and attach them. `Err` carries the reason; nothing is left attached.
    pub fn create(conn: &RustConnection, cap: usize) -> Result<Self, String> {
        use x11rb::connection::Connection;
        // SAFETY: plain syscalls; every failure path closes what it opened.
        unsafe {
            let fd = libc::memfd_create(c"monio-x11-shm".as_ptr(), libc::MFD_CLOEXEC);
            if fd < 0 {
                return Err(format!("memfd_create: {}", std::io::Error::last_os_error()));
            }
            let fd = OwnedFd::from_raw_fd(fd);
            let raw = std::os::fd::AsRawFd::as_raw_fd(&fd);
            if libc::ftruncate(raw, cap as libc::off_t) != 0 {
                return Err(format!("ftruncate: {}", std::io::Error::last_os_error()));
            }
            let map = libc::mmap(
                std::ptr::null_mut(),
                cap,
                libc::PROT_READ,
                libc::MAP_SHARED,
                raw,
                0,
            );
            if map == libc::MAP_FAILED {
                return Err(format!("mmap: {}", std::io::Error::last_os_error()));
            }
            let seg = conn.generate_id().map_err(|e| e.to_string())?;
            let sent = fd.try_clone().map_err(|e| e.to_string()).and_then(|dup| {
                shm::attach_fd(conn, seg, dup, false)
                    .map_err(|e| e.to_string())?
                    .check()
                    .map_err(|e| e.to_string())
            });
            if let Err(e) = sent {
                libc::munmap(map, cap);
                return Err(format!("ShmAttachFd: {e}"));
            }
            Ok(Self {
                seg,
                map: map as *mut u8,
                cap,
            })
        }
    }

    pub fn bytes(&self, len: usize) -> &[u8] {
        assert!(len <= self.cap);
        // SAFETY: `map` is a live shared mapping of `cap` bytes; the X server only writes to it
        // before it sends the reply that the caller has already received.
        unsafe { std::slice::from_raw_parts(self.map, len) }
    }

    pub fn detach(self, conn: &RustConnection) {
        let _ = shm::detach(conn, self.seg);
        // munmap runs in Drop
    }
}

impl Drop for ShmSeg {
    fn drop(&mut self) {
        // SAFETY: `map`/`cap` came from a successful mmap and are unmapped once.
        unsafe { libc::munmap(self.map as *mut _, self.cap) };
    }
}
