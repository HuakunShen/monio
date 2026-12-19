//! Optional start settings that are not part of [`crate::HostConfig`].

use crate::peer::PeerAnchor;

/// Settings for [`crate::start_with_options`]. The default value is what [`crate::start`] uses.
///
/// Later versions may add fields, so code outside this crate changes a default value instead of
/// writing a struct literal. The one documentation test below checks that a literal is refused:
///
/// ```compile_fail
/// let opts = monio_native_host::HostOptions {};
/// ```
#[derive(Clone, Debug, Default)]
#[non_exhaustive]
pub struct HostOptions {
    /// Closed-set macOS code-signing anchor enforced alongside `HostConfig::peer_requirement`.
    /// Defaults to [`PeerAnchor::AppleGeneric`]. Ignored when `peer_requirement` is `None`.
    pub peer_anchor: PeerAnchor,
}
