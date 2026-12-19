//! Monio sidecar host: private local IPC (Unix domain socket, 4-byte length +
//! JSON-RPC 2.0), authenticated sessions bound to a control connection, and the
//! capture hub. No TCP, no network, no models.
#![allow(clippy::result_large_err)]
#[cfg(feature = "annotation")]
pub mod annotation;
pub mod approval;
#[cfg(feature = "cursor")]
pub mod cursor;
#[cfg(feature = "display")]
pub mod display;
#[cfg(feature = "display")]
pub mod display_transport;
#[cfg(feature = "encode")]
pub mod encode;
pub mod helper;
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub mod input_hook;
#[cfg(any(
    feature = "window",
    feature = "ui-tree",
    feature = "input-control",
    feature = "display",
    feature = "menu",
    feature = "cursor",
    feature = "display",
    feature = "annotation",
    feature = "encode",
    feature = "scroll-capture"
))]
pub mod line_helper;
#[cfg(feature = "menu")]
pub mod menu;
#[cfg(feature = "obs")]
pub mod obs;
mod options;
pub mod parent_watch;
pub mod peer;
#[cfg(feature = "record")]
pub mod record;
#[cfg(feature = "record")]
pub mod record_helper;
#[cfg(feature = "scroll-capture")]
pub mod scroll_capture;
pub mod server;
#[cfg(feature = "trajectory")]
pub mod trajectory;
pub mod transport;
pub use approval::{
    DialogGate, TargetApprovalRequest, TargetApprovalSubject, TargetPolicy, validate_approver_path,
};
#[cfg(any(feature = "input-hook", feature = "input-inject"))]
pub use input_hook::{HookIndicator, HookIndicatorEvent, InputHookConfig, StderrIndicator};
pub use options::HostOptions;
pub use peer::{PeerAnchor, PeerInfo};
#[cfg(feature = "record")]
pub use record::{RecordConfig, SharedRecorder};
#[cfg(feature = "record")]
pub use record_helper::{HelperRecorder, Timeouts as HelperTimeouts};
pub use server::{
    Approve, DesktopBackends, HostConfig, RunningHost, SessionPolicy, start, start_with,
    start_with_backends_and_options, start_with_options,
};
#[cfg(feature = "trajectory")]
pub use trajectory::{ExportPolicy, ExportRequest, Retain, TrajectoryConfig};
