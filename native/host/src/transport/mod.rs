#[cfg(not(unix))]
mod stub;
#[cfg(unix)]
mod unix;
#[cfg(windows)]
mod windows;

#[cfg(all(unix, test))]
pub use unix::test_pair;
#[cfg(unix)]
pub use unix::{
    Listener, Lock, Stream, admit, bind_listener, connect_raw, prepare_endpoint, wake_listener,
    write_token_file,
};

#[cfg(all(not(unix), test))]
pub use stub::test_pair;
#[cfg(not(unix))]
pub use stub::{
    Listener, Lock, Stream, admit, bind_listener, connect_raw, prepare_endpoint, wake_listener,
    write_token_file,
};
