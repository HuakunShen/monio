//! Parent-death watch (unix). A host started with `--token-fd` was spawned by an embedder; when that embedder
//! dies (SIGKILL included) the host is reparented and must not outlive it. The watcher polls `getppid()` every
//! 500 ms and reports once when it differs from the parent recorded at startup. `--no-parent-watch` disables it.
use std::sync::mpsc::Sender;
use std::time::Duration;

/// Poll interval: a dead embedder is noticed within this, so the host exits well inside 2 s.
pub const POLL: Duration = Duration::from_millis(500);

/// The current parent pid (record it once, at process start).
#[cfg(unix)]
pub fn current_ppid() -> i32 {
    unsafe { libc::getppid() }
}

/// Non-unix: there is no parent watch (the host binary is disabled on Windows, merge I-1).
#[cfg(not(unix))]
pub fn current_ppid() -> i32 {
    0
}

/// Spawns the watcher. It sends `()` once when the parent pid no longer equals `start_ppid`, then returns.
pub fn spawn(start_ppid: i32, tx: Sender<()>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        loop {
            std::thread::sleep(POLL);
            if current_ppid() != start_ppid {
                let _ = tx.send(());
                return;
            }
        }
    })
}
