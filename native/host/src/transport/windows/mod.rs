#![allow(unsafe_op_in_unsafe_fn)]
// W-S1a H17c-independent + pool-parking building blocks; wired into production transport in W-S1a/b.
#![allow(dead_code)]
pub(crate) mod admit;
pub(crate) mod pipe;
pub(crate) mod pool;
pub(crate) mod security;

#[cfg(test)]
mod tests;

use std::ffi::OsStr;
use std::os::windows::ffi::OsStrExt;
use windows::Win32::Foundation::{CloseHandle, GetHandleInformation, HANDLE, HANDLE_FLAG_INHERIT};

pub(crate) fn wide(s: &str) -> Vec<u16> {
    OsStr::new(s).encode_wide().chain(Some(0)).collect()
}

pub(crate) struct OwnedHandle(pub(crate) HANDLE);

// Safety: Win32 kernel handles (`pipe`, `event`, `token`, `process`) may be transferred and
// closed across threads; interior concurrency is synchronized explicitly via `Inner`.
unsafe impl Send for OwnedHandle {}
unsafe impl Sync for OwnedHandle {}

impl OwnedHandle {
    pub(crate) fn new(h: HANDLE) -> Self {
        Self(h)
    }

    pub(crate) fn raw(&self) -> HANDLE {
        self.0
    }

    pub(crate) fn is_non_inheritable(&self) -> bool {
        let mut flags = 0u32;
        let ok = unsafe { GetHandleInformation(self.0, &mut flags).is_ok() };
        ok && (flags & HANDLE_FLAG_INHERIT.0) == 0
    }
}

impl Drop for OwnedHandle {
    fn drop(&mut self) {
        if !self.0.is_invalid() && !self.0.0.is_null() {
            unsafe {
                let _ = CloseHandle(self.0);
            }
        }
    }
}
