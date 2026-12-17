#[cfg(unix)]
mod imp {
    use crate::ClientError;
    use std::os::unix::net::UnixStream;
    use std::path::Path;

    pub type Stream = UnixStream;

    pub fn connect(sock: &Path) -> Result<Stream, ClientError> {
        verify_private_path(sock)?;
        let stream = UnixStream::connect(sock)?;
        verify_peer(&stream)?;
        Ok(stream)
    }

    /// Refuse to send credentials to an impostor: the runtime dir must be a plain 0700
    /// directory owned by us, and the socket must be ours and not group/world accessible.
    fn verify_private_path(sock: &Path) -> Result<(), ClientError> {
        use std::os::unix::fs::MetadataExt;
        let bad = |m: &str| ClientError::Protocol(format!("untrusted host endpoint: {m}"));
        let me = unsafe { libc::geteuid() };
        if let Some(dir) = sock.parent() {
            let d = std::fs::symlink_metadata(dir)?;
            if d.file_type().is_symlink() || !d.is_dir() || d.uid() != me || d.mode() & 0o077 != 0 {
                return Err(bad(
                    "runtime dir must be a private directory owned by the current user",
                ));
            }
        }
        let s = std::fs::symlink_metadata(sock)?;
        if s.file_type().is_symlink() || s.uid() != me || s.mode() & 0o077 != 0 {
            return Err(bad("socket must be owned by the current user and private"));
        }
        Ok(())
    }

    fn verify_peer(s: &UnixStream) -> Result<(), ClientError> {
        use std::os::fd::AsRawFd;
        #[cfg(target_os = "macos")]
        let uid = unsafe {
            let (mut u, mut g) = (0, 0);
            (libc::getpeereid(s.as_raw_fd(), &mut u, &mut g) == 0).then_some(u)
        };
        #[cfg(target_os = "linux")]
        let uid = unsafe {
            let mut c: libc::ucred = std::mem::zeroed();
            let mut l = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
            (libc::getsockopt(
                s.as_raw_fd(),
                libc::SOL_SOCKET,
                libc::SO_PEERCRED,
                &mut c as *mut _ as *mut _,
                &mut l,
            ) == 0)
                .then_some(c.uid)
        };
        #[cfg(not(any(target_os = "macos", target_os = "linux")))]
        let uid: Option<u32> = {
            let _ = s;
            None
        };
        if uid != Some(unsafe { libc::geteuid() }) {
            return Err(ClientError::Protocol(
                "untrusted host endpoint: peer is a different user".into(),
            ));
        }
        Ok(())
    }
}

#[cfg(not(unix))]
mod imp {
    use crate::ClientError;
    use std::path::Path;

    fn unsupported() -> std::io::Error {
        std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "client transport is not implemented on this platform",
        )
    }

    pub struct Stream;

    impl std::io::Read for Stream {
        fn read(&mut self, _: &mut [u8]) -> std::io::Result<usize> {
            Err(unsupported())
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, _: &[u8]) -> std::io::Result<usize> {
            Err(unsupported())
        }

        fn flush(&mut self) -> std::io::Result<()> {
            Err(unsupported())
        }
    }

    pub fn connect(_sock: &Path) -> Result<Stream, ClientError> {
        Err(ClientError::Io(unsupported()))
    }
}

pub use imp::{Stream, connect};

#[cfg(all(test, not(unix)))]
mod tests {
    use crate::{Client, ClientError, DataChannel};
    use std::io::ErrorKind;
    use std::path::Path;

    #[test]
    fn windows_stub_client_and_data_channel_fail_closed_with_unsupported() {
        let err = Client::connect_with(Path::new("unused.sock"), &"t".repeat(32), "test", 0)
            .err()
            .expect("stub connect_with must fail");
        assert!(
            matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::Unsupported),
            "unexpected error: {err:?}"
        );

        let err = DataChannel::attach(Path::new("unused.sock"), "ticket", 1024)
            .err()
            .expect("stub DataChannel::attach must fail");
        assert!(
            matches!(err, ClientError::Io(ref io) if io.kind() == ErrorKind::Unsupported),
            "unexpected error: {err:?}"
        );
    }
}
