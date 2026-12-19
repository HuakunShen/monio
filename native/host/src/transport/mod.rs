#[cfg(any(all(not(unix), not(windows)), test))]
mod stub;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(windows)]
pub(crate) mod windows_wire;

#[cfg(all(unix, test))]
pub use unix::test_pair;
#[cfg(unix)]
pub use unix::{
    Listener, Lock, Stream, admit, bind_listener, connect_raw, prepare_endpoint, wake_listener,
    write_token_file,
};

#[cfg(not(unix))]
mod non_unix {
    #[cfg(not(windows))]
    use super::stub;
    #[cfg(windows)]
    use super::windows_wire;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    enum StreamKind {
        #[cfg(not(windows))]
        Stub(stub::Stream),
        #[cfg(windows)]
        Win(windows_wire::Stream),
    }

    pub struct Stream(StreamKind);

    impl Stream {
        pub fn try_clone(&self) -> std::io::Result<Self> {
            match &self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.try_clone().map(|x| Self(StreamKind::Stub(x))),
                #[cfg(windows)]
                StreamKind::Win(s) => s.try_clone().map(|x| Self(StreamKind::Win(x))),
            }
        }

        pub fn shutdown(&self, how: std::net::Shutdown) -> std::io::Result<()> {
            match &self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.shutdown(how),
                #[cfg(windows)]
                StreamKind::Win(s) => s.shutdown(how),
            }
        }

        pub fn set_write_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
            match &self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.set_write_timeout(dur),
                #[cfg(windows)]
                StreamKind::Win(s) => s.set_write_timeout(dur),
            }
        }

        pub fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
            match &self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.set_read_timeout(dur),
                #[cfg(windows)]
                StreamKind::Win(s) => s.set_read_timeout(dur),
            }
        }

        #[cfg(windows)]
        pub(crate) fn raw_handle(&self) -> ::windows::Win32::Foundation::HANDLE {
            match &self.0 {
                StreamKind::Win(s) => s.handle(),
            }
        }
    }

    impl std::io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match &mut self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.read(buf),
                #[cfg(windows)]
                StreamKind::Win(s) => s.read(buf),
            }
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match &mut self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.write(buf),
                #[cfg(windows)]
                StreamKind::Win(s) => s.write(buf),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match &mut self.0 {
                #[cfg(not(windows))]
                StreamKind::Stub(s) => s.flush(),
                #[cfg(windows)]
                StreamKind::Win(s) => s.flush(),
            }
        }
    }

    enum ListenerKind {
        #[cfg(not(windows))]
        Stub(stub::Listener),
        #[cfg(windows)]
        Win(windows_wire::Listener),
    }

    pub struct Listener(ListenerKind);

    enum IncomingKind<'a> {
        #[cfg(not(windows))]
        Stub(
            std::iter::Empty<std::io::Result<Stream>>,
            std::marker::PhantomData<&'a ()>,
        ),
        #[cfg(windows)]
        Win(windows_wire::Incoming<'a>),
    }

    pub struct Incoming<'a>(IncomingKind<'a>);

    impl Iterator for Incoming<'_> {
        type Item = std::io::Result<Stream>;

        fn next(&mut self) -> Option<Self::Item> {
            match &mut self.0 {
                #[cfg(not(windows))]
                IncomingKind::Stub(it, _) => it.next(),
                #[cfg(windows)]
                IncomingKind::Win(it) => it.next().map(|r| r.map(|x| Stream(StreamKind::Win(x)))),
            }
        }
    }

    impl Listener {
        pub fn incoming(&self) -> Incoming<'_> {
            match &self.0 {
                #[cfg(not(windows))]
                ListenerKind::Stub(_) => Incoming(IncomingKind::Stub(
                    std::iter::empty(),
                    std::marker::PhantomData,
                )),
                #[cfg(windows)]
                ListenerKind::Win(l) => Incoming(IncomingKind::Win(l.incoming())),
            }
        }
    }

    pub(crate) enum LockKind {
        #[cfg(not(windows))]
        Stub(stub::Lock),
        #[cfg(windows)]
        Win(windows_wire::Lock),
    }

    pub struct Lock(pub(crate) LockKind);

    pub fn prepare_endpoint(runtime_dir: &Path) -> std::io::Result<(PathBuf, Lock)> {
        #[cfg(windows)]
        {
            windows_wire::prepare_endpoint(runtime_dir).map(|(p, l)| (p, Lock(LockKind::Win(l))))
        }
        #[cfg(not(windows))]
        stub::prepare_endpoint(runtime_dir).map(|(p, l)| (p, Lock(LockKind::Stub(l))))
    }

    pub fn bind_listener(lock: &mut Lock, socket: &Path) -> std::io::Result<Listener> {
        match &mut lock.0 {
            #[cfg(not(windows))]
            LockKind::Stub(l) => {
                stub::bind_listener(l, socket).map(|x| Listener(ListenerKind::Stub(x)))
            }
            #[cfg(windows)]
            LockKind::Win(l) => {
                windows_wire::bind_listener(l, socket).map(|x| Listener(ListenerKind::Win(x)))
            }
        }
    }

    pub fn write_token_file(
        runtime_dir: &Path,
        token_path: &Path,
        token: &str,
    ) -> std::io::Result<()> {
        #[cfg(windows)]
        {
            windows_wire::write_token_file(runtime_dir, token_path, token)
        }
        #[cfg(not(windows))]
        stub::write_token_file(runtime_dir, token_path, token)
    }

    pub fn wake_listener(lock: &Lock, socket: &Path) {
        match &lock.0 {
            #[cfg(not(windows))]
            LockKind::Stub(l) => stub::wake_listener(l, socket),
            #[cfg(windows)]
            LockKind::Win(l) => windows_wire::wake_listener(l, socket),
        }
    }

    pub fn admit(s: &mut Stream, due: std::time::Instant) -> bool {
        match &mut s.0 {
            #[cfg(not(windows))]
            StreamKind::Stub(inner) => stub::admit(inner, due),
            #[cfg(windows)]
            StreamKind::Win(inner) => windows_wire::admit(inner, due),
        }
    }

    pub fn connect_raw(runtime_dir: &Path) -> std::io::Result<Stream> {
        #[cfg(windows)]
        {
            windows_wire::connect_raw(runtime_dir).map(|x| Stream(StreamKind::Win(x)))
        }
        #[cfg(not(windows))]
        stub::connect_raw(runtime_dir).map(|x| Stream(StreamKind::Stub(x)))
    }

    #[cfg(test)]
    pub fn test_pair() -> std::io::Result<(Stream, Stream)> {
        #[cfg(windows)]
        {
            windows_wire::test_pair()
                .map(|(a, b)| (Stream(StreamKind::Win(a)), Stream(StreamKind::Win(b))))
        }
        #[cfg(not(windows))]
        stub::test_pair().map(|(a, b)| (Stream(StreamKind::Stub(a)), Stream(StreamKind::Stub(b))))
    }
}

#[cfg(all(windows, test))]
pub(crate) use non_unix::LockKind;
#[cfg(all(not(unix), test))]
pub use non_unix::test_pair;
#[cfg(not(unix))]
pub use non_unix::{
    Listener, Lock, Stream, admit, bind_listener, connect_raw, prepare_endpoint, wake_listener,
    write_token_file,
};
