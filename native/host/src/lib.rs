//! Monio sidecar host: private local IPC (Unix domain socket, 4-byte length +
//! JSON-RPC 2.0), authenticated sessions bound to a control connection, and the
//! capture hub. No TCP, no network, no models.
#![allow(clippy::result_large_err)]
pub mod approval;
#[cfg(feature = "display")]
pub mod display;
pub mod helper;
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub mod input_hook;
#[cfg(any(
    feature = "window",
    feature = "ui-tree",
    feature = "input-control",
    feature = "display"
))]
pub mod line_helper;
pub mod parent_watch;
pub mod peer;
#[cfg(feature = "record")]
pub mod record;
#[cfg(feature = "record")]
pub mod record_helper;
pub mod server;
#[cfg(feature = "trajectory")]
pub mod trajectory;
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub use input_hook::{HookIndicator, HookIndicatorEvent, InputHookConfig, StderrIndicator};
pub use peer::PeerInfo;
#[cfg(feature = "record")]
pub use record::{RecordConfig, SharedRecorder};
#[cfg(feature = "record")]
pub use record_helper::{HelperRecorder, Timeouts as HelperTimeouts};
pub use server::{
    Approve, DesktopBackends, HostConfig, RunningHost, SessionPolicy, start, start_with,
};
#[cfg(feature = "trajectory")]
pub use trajectory::{ExportPolicy, ExportRequest, Retain, TrajectoryConfig};
