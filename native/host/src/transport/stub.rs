#![allow(dead_code)]
use std::path::{Path, PathBuf};
use std::time::Duration;

fn unsupported() -> std::io::Error {
    std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "host transport is not implemented on this platform",
    )
}

pub enum Stream {
    Stub,
    #[cfg(test)]
    TestPipe {
        reader: std::io::PipeReader,
        writer: std::io::PipeWriter,
    },
}

impl Drop for Stream {
    fn drop(&mut self) {}
}

impl Stream {
    pub fn try_clone(&self) -> std::io::Result<Self> {
        match self {
            Self::Stub => Err(unsupported()),
            #[cfg(test)]
            Self::TestPipe { reader, writer } => Ok(Self::TestPipe {
                reader: reader.try_clone()?,
                writer: writer.try_clone()?,
            }),
        }
    }

    pub fn shutdown(&self, _how: std::net::Shutdown) -> std::io::Result<()> {
        match self {
            Self::Stub => Err(unsupported()),
            #[cfg(test)]
            Self::TestPipe { .. } => Ok(()),
        }
    }

    pub fn set_write_timeout(&self, _dur: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Stub => Err(unsupported()),
            #[cfg(test)]
            Self::TestPipe { .. } => Ok(()),
        }
    }

    pub fn set_read_timeout(&self, _dur: Option<Duration>) -> std::io::Result<()> {
        match self {
            Self::Stub => Err(unsupported()),
            #[cfg(test)]
            Self::TestPipe { .. } => Ok(()),
        }
    }
}

impl std::io::Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Self::Stub => {
                let _ = buf;
                Err(unsupported())
            }
            #[cfg(test)]
            Self::TestPipe { reader, .. } => reader.read(buf),
        }
    }
}

impl std::io::Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Stub => {
                let _ = buf;
                Err(unsupported())
            }
            #[cfg(test)]
            Self::TestPipe { writer, .. } => writer.write(buf),
        }
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Stub => Err(unsupported()),
            #[cfg(test)]
            Self::TestPipe { writer, .. } => writer.flush(),
        }
    }
}

pub struct Listener;

impl Listener {
    pub fn incoming(&self) -> std::iter::Empty<std::io::Result<Stream>> {
        std::iter::empty()
    }
}

pub struct Lock;

pub fn prepare_endpoint(_runtime_dir: &Path) -> std::io::Result<(PathBuf, Lock)> {
    Err(unsupported())
}

pub fn bind_listener(_lock: &mut Lock, _socket: &Path) -> std::io::Result<Listener> {
    Err(unsupported())
}

pub fn write_token_file(
    _runtime_dir: &Path,
    _token_path: &Path,
    _token: &str,
) -> std::io::Result<()> {
    Err(unsupported())
}

pub fn wake_listener(_lock: &Lock, _socket: &Path) {}

pub fn admit(_s: &mut Stream, _due: std::time::Instant) -> bool {
    false
}

pub fn connect_raw(_runtime_dir: &Path) -> std::io::Result<Stream> {
    Err(unsupported())
}

#[cfg(test)]
pub fn test_pair() -> std::io::Result<(Stream, Stream)> {
    let (r1, w1) = std::io::pipe()?;
    let (r2, w2) = std::io::pipe()?;
    Ok((
        Stream::TestPipe {
            reader: r1,
            writer: w2,
        },
        Stream::TestPipe {
            reader: r2,
            writer: w1,
        },
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{ErrorKind, Read, Write};

    #[test]
    fn windows_stub_admit_and_endpoints_fail_closed() {
        let mut s = Stream::Stub;
        assert!(!admit(&mut s, std::time::Instant::now()));
        assert_eq!(
            s.read(&mut [0u8; 4]).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(s.write(&[1u8]).unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(s.flush().unwrap_err().kind(), ErrorKind::Unsupported);
        assert_eq!(s.try_clone().err().unwrap().kind(), ErrorKind::Unsupported);
        assert_eq!(
            s.shutdown(std::net::Shutdown::Both).unwrap_err().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            s.set_write_timeout(Some(Duration::from_secs(1)))
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            prepare_endpoint(Path::new("unused")).err().unwrap().kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            bind_listener(&mut Lock, Path::new("unused"))
                .err()
                .unwrap()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            write_token_file(Path::new("u"), Path::new("t"), "tok")
                .unwrap_err()
                .kind(),
            ErrorKind::Unsupported
        );
        assert_eq!(
            connect_raw(Path::new("unused")).err().unwrap().kind(),
            ErrorKind::Unsupported
        );
        wake_listener(&Lock, Path::new("unused"));
        assert!(Listener.incoming().next().is_none());
    }
}
