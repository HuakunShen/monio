//! Linux providers for the Monio native host (LS-0 skeleton).
//!
//! The whole crate is compiled only on Linux. On every other target it is an empty library, so the
//! macOS and Windows workspace builds do not see it or pull any of its dependencies.
#![cfg(target_os = "linux")]

pub mod fixtures;
pub mod probe;
pub mod x11;
