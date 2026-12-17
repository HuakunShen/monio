#[cfg(not(unix))]
mod stub;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;
#[cfg(all(windows, feature = "win-test-transport"))]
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
    use super::stub;
    #[cfg(all(windows, feature = "win-test-transport"))]
    use super::windows_wire;
    use std::path::{Path, PathBuf};
    use std::time::Duration;

    enum StreamKind {
        Stub(stub::Stream),
        #[cfg(all(windows, feature = "win-test-transport"))]
        Win(windows_wire::Stream),
    }

    pub struct Stream(StreamKind);

    impl Stream {
        pub fn try_clone(&self) -> std::io::Result<Self> {
            match &self.0 {
                StreamKind::Stub(s) => s.try_clone().map(|x| Self(StreamKind::Stub(x))),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.try_clone().map(|x| Self(StreamKind::Win(x))),
            }
        }

        pub fn shutdown(&self, how: std::net::Shutdown) -> std::io::Result<()> {
            match &self.0 {
                StreamKind::Stub(s) => s.shutdown(how),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.shutdown(how),
            }
        }

        pub fn set_write_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
            match &self.0 {
                StreamKind::Stub(s) => s.set_write_timeout(dur),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.set_write_timeout(dur),
            }
        }

        pub fn set_read_timeout(&self, dur: Option<Duration>) -> std::io::Result<()> {
            match &self.0 {
                StreamKind::Stub(s) => s.set_read_timeout(dur),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.set_read_timeout(dur),
            }
        }
    }

    impl std::io::Read for Stream {
        fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
            match &mut self.0 {
                StreamKind::Stub(s) => s.read(buf),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.read(buf),
            }
        }
    }

    impl std::io::Write for Stream {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            match &mut self.0 {
                StreamKind::Stub(s) => s.write(buf),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.write(buf),
            }
        }

        fn flush(&mut self) -> std::io::Result<()> {
            match &mut self.0 {
                StreamKind::Stub(s) => s.flush(),
                #[cfg(all(windows, feature = "win-test-transport"))]
                StreamKind::Win(s) => s.flush(),
            }
        }
    }

    enum ListenerKind {
        Stub(stub::Listener),
        #[cfg(all(windows, feature = "win-test-transport"))]
        Win(windows_wire::Listener),
    }

    pub struct Listener(ListenerKind);

    enum IncomingKind<'a> {
        Stub(
            std::iter::Empty<std::io::Result<Stream>>,
            std::marker::PhantomData<&'a ()>,
        ),
        #[cfg(all(windows, feature = "win-test-transport"))]
        Win(windows_wire::Incoming<'a>),
    }

    pub struct Incoming<'a>(IncomingKind<'a>);

    impl Iterator for Incoming<'_> {
        type Item = std::io::Result<Stream>;

        fn next(&mut self) -> Option<Self::Item> {
            match &mut self.0 {
                IncomingKind::Stub(it, _) => it.next(),
                #[cfg(all(windows, feature = "win-test-transport"))]
                IncomingKind::Win(it) => it.next().map(|r| r.map(|x| Stream(StreamKind::Win(x)))),
            }
        }
    }

    impl Listener {
        pub fn incoming(&self) -> Incoming<'_> {
            match &self.0 {
                ListenerKind::Stub(_) => Incoming(IncomingKind::Stub(
                    std::iter::empty(),
                    std::marker::PhantomData,
                )),
                #[cfg(all(windows, feature = "win-test-transport"))]
                ListenerKind::Win(l) => Incoming(IncomingKind::Win(l.incoming())),
            }
        }
    }

    pub(crate) enum LockKind {
        Stub(stub::Lock),
        #[cfg(all(windows, feature = "win-test-transport"))]
        Win(windows_wire::Lock),
    }

    pub struct Lock(pub(crate) LockKind);

    pub fn prepare_endpoint(runtime_dir: &Path) -> std::io::Result<(PathBuf, Lock)> {
        #[cfg(all(windows, feature = "win-test-transport"))]
        {
            return windows_wire::prepare_endpoint(runtime_dir)
                .map(|(p, l)| (p, Lock(LockKind::Win(l))));
        }
        #[allow(unreachable_code)]
        stub::prepare_endpoint(runtime_dir).map(|(p, l)| (p, Lock(LockKind::Stub(l))))
    }

    pub fn bind_listener(lock: &mut Lock, socket: &Path) -> std::io::Result<Listener> {
        match &mut lock.0 {
            LockKind::Stub(l) => {
                stub::bind_listener(l, socket).map(|x| Listener(ListenerKind::Stub(x)))
            }
            #[cfg(all(windows, feature = "win-test-transport"))]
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
        #[cfg(all(windows, feature = "win-test-transport"))]
        {
            return windows_wire::write_token_file(runtime_dir, token_path, token);
        }
        #[allow(unreachable_code)]
        stub::write_token_file(runtime_dir, token_path, token)
    }

    pub fn wake_listener(lock: &Lock, socket: &Path) {
        match &lock.0 {
            LockKind::Stub(l) => stub::wake_listener(l, socket),
            #[cfg(all(windows, feature = "win-test-transport"))]
            LockKind::Win(l) => windows_wire::wake_listener(l, socket),
        }
    }

    pub fn admit(s: &mut Stream, due: std::time::Instant) -> bool {
        match &mut s.0 {
            StreamKind::Stub(inner) => stub::admit(inner, due),
            #[cfg(all(windows, feature = "win-test-transport"))]
            StreamKind::Win(inner) => windows_wire::admit(inner, due),
        }
    }

    pub fn connect_raw(runtime_dir: &Path) -> std::io::Result<Stream> {
        #[cfg(all(windows, feature = "win-test-transport"))]
        {
            return windows_wire::connect_raw(runtime_dir).map(|x| Stream(StreamKind::Win(x)));
        }
        #[allow(unreachable_code)]
        stub::connect_raw(runtime_dir).map(|x| Stream(StreamKind::Stub(x)))
    }

    #[cfg(test)]
    pub fn test_pair() -> std::io::Result<(Stream, Stream)> {
        #[cfg(all(windows, feature = "win-test-transport"))]
        {
            return windows_wire::test_pair()
                .map(|(a, b)| (Stream(StreamKind::Win(a)), Stream(StreamKind::Win(b))));
        }
        #[allow(unreachable_code)]
        stub::test_pair().map(|(a, b)| (Stream(StreamKind::Stub(a)), Stream(StreamKind::Stub(b))))
    }
}

#[cfg(all(windows, feature = "win-test-transport", test))]
pub(crate) use non_unix::LockKind;
#[cfg(all(not(unix), test))]
pub use non_unix::test_pair;
#[cfg(not(unix))]
pub use non_unix::{
    Listener, Lock, Stream, admit, bind_listener, connect_raw, prepare_endpoint, wake_listener,
    write_token_file,
};
