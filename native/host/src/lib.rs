//! Monio sidecar host: private local IPC (Unix domain socket, 4-byte length +
//! JSON-RPC 2.0), authenticated sessions bound to a control connection, and the
//! capture hub. No TCP, no network, no models.
#![allow(clippy::result_large_err)]
pub mod approval;
pub mod helper;
mod options;
pub mod peer;
pub mod server;
pub mod transport;
pub use options::HostOptions;
pub use peer::PeerInfo;
pub use server::{Approve, HostConfig, RunningHost, SessionPolicy, start, start_with};
