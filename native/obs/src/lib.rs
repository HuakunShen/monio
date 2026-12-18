//! Loopback-only HTTP + WebSocket OBS browser-source bridge (`MonioOBSBridge` port).
//!
//! Serves a static HTML/JS canvas + AudioWorklet receiver page on `127.0.0.1:<port>`
//! and streams per-publication JPEG video and float32 PCM audio over WebSocket.
//! Security model:
//! - Loopback-only `127.0.0.1:0` bind plus peer-address loopback checks.
//! - Ephemeral 128-bit hex token per publication kept in the URL fragment (`/#<token>`).
//! - Exact `Host` and same-origin `Origin` checks (DNS-rebinding defense).
//! - Constant-time token match over `Sec-WebSocket-Protocol: monio.<token>` with progressive backoff.
//! - Read-only viewer sockets (client commands ignored; only Ping and Close handled).

#![forbid(unsafe_code)]

mod crypto;
mod page;
mod server;
mod ws;

use std::fmt;
use std::net::SocketAddr;
use std::sync::Arc;

use crate::server::BridgeInner;

/// Video and/or audio track identifiers attached to a bridge publication.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct PublicationSpec {
    pub video: Option<String>,
    pub audio: Option<String>,
}

impl PublicationSpec {
    /// Creates a publication specification for optional video and audio track identifiers.
    pub fn new(video: Option<String>, audio: Option<String>) -> Self {
        Self { video, audio }
    }
}

/// Metadata and Browser Source URL for an active publication.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PublicationInfo {
    pub id: String,
    pub token: String,
    pub url: String,
    pub port: u16,
    pub spec: PublicationSpec,
}

/// One JPEG-encoded video frame pushed to matching bridge publications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsVideoFrame {
    pub pts_ns: u64,
    pub width: u32,
    pub height: u32,
    pub jpeg: Vec<u8>,
}

/// One interleaved little-endian float32 PCM audio chunk pushed to matching bridge publications.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ObsAudioChunk {
    pub pts_ns: u64,
    pub sample_rate: u32,
    pub channels: u16,
    pub frames: u32,
    pub f32le: Vec<u8>,
}

/// Errors produced while starting or publishing on [`ObsBridge`].
#[derive(Debug)]
#[non_exhaustive]
pub enum ObsError {
    /// Binding or operating the loopback TCP listener failed.
    Io(std::io::Error),
    /// The bound socket address was not a valid loopback endpoint.
    NonLoopbackBind(SocketAddr),
    /// `publish` was called before the bridge listener was started.
    NotListening,
    /// Generating cryptographic random bytes via the OS RNG failed.
    Random(getrandom::Error),
}

impl fmt::Display for ObsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io(err) => write!(f, "loopback OBS bridge I/O failed: {err}"),
            Self::NonLoopbackBind(addr) => {
                write!(f, "OBS bridge bound to non-loopback address {addr}")
            }
            Self::NotListening => {
                write!(
                    f,
                    "OBS bridge is not listening; call start() before publish()"
                )
            }
            Self::Random(err) => {
                write!(f, "failed to generate cryptographic random bytes: {err}")
            }
        }
    }
}

impl std::error::Error for ObsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io(err) => Some(err),
            Self::NonLoopbackBind(_) | Self::NotListening | Self::Random(_) => None,
        }
    }
}

impl From<std::io::Error> for ObsError {
    fn from(err: std::io::Error) -> Self {
        Self::Io(err)
    }
}

impl From<getrandom::Error> for ObsError {
    fn from(err: getrandom::Error) -> Self {
        Self::Random(err)
    }
}

/// Thread-safe loopback HTTP + WebSocket bridge server for OBS Browser Sources.
///
/// The server does not bind a listening socket until [`ObsBridge::start`] is called,
/// and dropping `ObsBridge` stops the listener and closes all active sockets.
pub struct ObsBridge {
    inner: Arc<BridgeInner>,
}

impl ObsBridge {
    /// Creates an idle bridge server (does not listen until [`ObsBridge::start`]).
    pub fn new() -> Self {
        Self {
            inner: Arc::new(BridgeInner::new()),
        }
    }

    /// Starts the `127.0.0.1:0` loopback listener if not already listening.
    pub fn start(&self) -> Result<(), ObsError> {
        self.inner.start()
    }

    /// Starts the `127.0.0.1:0` loopback listener if not already listening.
    pub fn listen(&self) -> Result<(), ObsError> {
        self.inner.start()
    }

    /// Stops the listener, drops all publications, and closes all active viewer sockets.
    pub fn stop(&self) {
        self.inner.stop();
    }

    /// Returns `true` while the loopback listening socket is active.
    pub fn is_listening(&self) -> bool {
        self.inner.is_listening()
    }

    /// Returns the bound loopback port, or `0` when stopped.
    pub fn port(&self) -> u16 {
        self.inner.port()
    }

    /// Returns the total number of active WebSocket viewer connections across all publications.
    pub fn viewer_count(&self) -> usize {
        self.inner.viewer_count()
    }

    /// Returns the number of active WebSocket viewers for a specific publication (`token` or `id`).
    pub fn publication_viewer_count(&self, token_or_id: &str) -> usize {
        self.inner.publication_viewer_count(token_or_id)
    }

    /// Returns snapshots of all currently active publications.
    pub fn publications(&self) -> Vec<PublicationInfo> {
        self.inner.publications()
    }

    /// Creates a live publication with a 128-bit random hex token in `http://127.0.0.1:<port>/#<token>`.
    pub fn publish(&self, spec: PublicationSpec) -> Result<PublicationInfo, ObsError> {
        self.inner.publish(spec)
    }

    /// Revokes a publication by `token` or `id` and closes all of its viewer sockets immediately.
    pub fn unpublish(&self, token_or_id: &str) -> bool {
        self.inner.unpublish(token_or_id)
    }

    /// Pushes a JPEG video frame to every viewer whose publication specifies `track_id` for video.
    pub fn push_video(&self, track_id: &str, frame: &ObsVideoFrame) {
        self.inner.push_video(track_id, frame);
    }

    /// Pushes an interleaved float32 PCM chunk to every viewer whose publication specifies `track_id` for audio.
    pub fn push_audio(&self, track_id: &str, chunk: &ObsAudioChunk) {
        self.inner.push_audio(track_id, chunk);
    }

    /// Pushes a JPEG video frame directly to a specific publication (`token` or `id`).
    pub fn push_video_to(&self, token_or_id: &str, frame: &ObsVideoFrame) -> bool {
        self.inner.push_video_to(token_or_id, frame)
    }

    /// Pushes a PCM audio chunk directly to a specific publication (`token` or `id`).
    pub fn push_audio_to(&self, token_or_id: &str, chunk: &ObsAudioChunk) -> bool {
        self.inner.push_audio_to(token_or_id, chunk)
    }
}

impl Default for ObsBridge {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for ObsBridge {
    fn drop(&mut self) {
        self.inner.stop();
    }
}

impl fmt::Debug for ObsBridge {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (listening, port, publication_count, viewer_count) = self.inner.debug_snapshot();
        f.debug_struct("ObsBridge")
            .field("is_listening", &listening)
            .field("port", &port)
            .field("publication_count", &publication_count)
            .field("viewer_count", &viewer_count)
            .finish()
    }
}
