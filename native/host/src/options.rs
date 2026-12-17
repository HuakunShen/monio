//! Optional start settings that are not part of [`crate::HostConfig`].

/// Settings for [`crate::start_with`]. The default value is what [`crate::start`] uses.
///
/// Later versions may add fields, so code outside this crate changes a default value instead of
/// writing a struct literal. The one documentation test below checks that a literal is refused:
///
/// ```compile_fail
/// let opts = monio_native_host::HostOptions {};
/// ```
#[derive(Default)]
#[non_exhaustive]
pub struct HostOptions {}
