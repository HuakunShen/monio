use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};

const MAX_SOCKET_PATH: usize = 100; // sun_path is ~104 bytes

pub type Stream = UnixStream;
pub type Listener = UnixListener;
pub type Lock = std::fs::File;

fn secure_dir(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)?;
    }
    let md = std::fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir is not a plain directory",
        ));
    }
    if unsafe { libc::geteuid() } != std::os::unix::fs::MetadataExt::uid(&md) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir owned by another user",
        ));
    }
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}

pub fn prepare_endpoint(runtime_dir: &Path) -> std::io::Result<(PathBuf, Lock)> {
    secure_dir(runtime_dir)?;
    let socket = runtime_dir.join("host.sock");
    if socket.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path too long",
        ));
    }
    // Exclusive lifetime lock: only the holder may reclaim, bind, or unlink.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(runtime_dir.join("host.lock"))?;
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "a host is already running here",
            ));
        }
    }
    if let Ok(md) = std::fs::symlink_metadata(&socket) {
        if md.file_type().is_symlink() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "socket path is occupied by a symlink",
            ));
        }
        // We hold the lock, so any leftover socket is dead by construction.
        std::fs::remove_file(&socket)?;
    }
    let tmp = runtime_dir.join("host.tmp");
    if std::fs::symlink_metadata(&tmp).is_ok() {
        std::fs::remove_file(&tmp)?;
    }
    Ok((socket, lock))
}

pub fn bind_listener(_lock: &mut Lock, socket: &Path) -> std::io::Result<Listener> {
    let tmp = socket.with_file_name("host.tmp");
    if std::fs::symlink_metadata(&tmp).is_ok() {
        let _ = std::fs::remove_file(&tmp);
    }
    let listener = UnixListener::bind(&tmp)?;
    if let Err(e) = std::fs::set_permissions(&tmp, std::fs::Permissions::from_mode(0o600)) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    if std::fs::symlink_metadata(socket).is_ok_and(|md| md.file_type().is_symlink()) {
        let _ = std::fs::remove_file(&tmp);
        return Err(std::io::Error::new(
            std::io::ErrorKind::AddrInUse,
            "socket path is occupied by a symlink",
        ));
    }
    if let Err(e) = std::fs::rename(&tmp, socket) {
        let _ = std::fs::remove_file(&tmp);
        return Err(e);
    }
    Ok(listener)
}

pub fn write_token_file(runtime_dir: &Path, token_path: &Path, token: &str) -> std::io::Result<()> {
    use std::io::Write;
    let tmp = runtime_dir.join("host.token.tmp");
    let _ = std::fs::remove_file(&tmp);
    let mut f = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)?;
    f.write_all(token.as_bytes())?;
    std::fs::rename(&tmp, token_path)
}

pub fn wake_listener(_lock: &Lock, socket: &Path) {
    let _ = UnixStream::connect(socket); // unblock accept
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut u, mut g) = (0, 0);
        (libc::getpeereid(s.as_raw_fd(), &mut u, &mut g) == 0).then_some(u)
    }
    #[cfg(target_os = "linux")]
    unsafe {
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
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = s;
        None
    }
}

/// `due` is the connection's one pre-auth deadline. Unix never waits here: the kernel already knows the peer.
pub fn admit(s: &mut Stream, _due: std::time::Instant) -> bool {
    peer_uid(s) == Some(unsafe { libc::geteuid() })
}

pub fn connect_raw(runtime_dir: &Path) -> std::io::Result<Stream> {
    UnixStream::connect(runtime_dir.join("host.sock"))
}

#[cfg(test)]
pub fn test_pair() -> std::io::Result<(Stream, Stream)> {
    UnixStream::pair()
}
