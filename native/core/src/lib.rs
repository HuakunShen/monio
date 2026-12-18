//! Monio native host core. No OS dependencies: protocol types, framing,
//! error model, latest-frame queues, permission model, and a capture hub with a
//! synthetic provider. Platform providers plug in behind [`capture::Provider`].
//!
//! Status: design proposal v0.1 (2026-12-17), first slice. Everything produced by
//! the synthetic provider is SIMULATED, never a real-system result.

// RpcError is intentionally a rich, flat struct; error paths are cold.
#![allow(clippy::result_large_err)]

#[cfg(feature = "annotation")]
pub mod annotation;
#[cfg(feature = "audio")]
pub mod audio;
pub mod capture;
#[cfg(feature = "cursor")]
pub mod cursor;
#[cfg(feature = "display")]
pub mod display;
#[cfg(feature = "encode")]
pub mod encode;
pub mod error;
#[cfg(feature = "input-control")]
pub mod input;
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub mod inputhook;
#[cfg(feature = "menu")]
pub mod menu;
pub mod permissions;
pub mod permissions_guide;
pub mod protocol;
pub mod queue;
#[cfg(feature = "record")]
pub mod record;
pub mod registry;
pub mod script;
#[cfg(feature = "scroll-capture")]
pub mod scroll_capture;
#[cfg(feature = "trajectory")]
pub mod trajectory;
#[cfg(feature = "ui-tree")]
pub mod uitree;
#[cfg(feature = "window")]
pub mod window;
pub mod wire;

pub use error::{ErrorCode, RpcError};
pub use protocol::PROTOCOL_MAJOR;
