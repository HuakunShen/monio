//! Test-host hygiene: every `monio-host` a test spawns is owned by a `HostChild` that SIGTERMs, waits up to 2 s,
//! then SIGKILLs and reaps it on drop (also when the test panics). `spawn_host` additionally passes
//! `--exit-when-parent-dies` to a monio-host command, so a host orphaned by a killed harness exits by itself.
#![allow(dead_code)]
use std::io;
use std::ops::{Deref, DerefMut};
use std::process::{Child, Command};
#[cfg(unix)]
use std::time::{Duration, Instant};

pub struct HostChild(Option<Child>);

impl HostChild {
    /// Give up ownership (the caller now reaps it).
    pub fn into_inner(mut self) -> Child {
        self.0.take().expect("child present")
    }
}

impl HostChild {
    /// Like `Child::wait_with_output`; the host has exited by then, so there is nothing left to guard.
    pub fn wait_with_output(self) -> io::Result<std::process::Output> {
        self.into_inner().wait_with_output()
    }
}

impl Deref for HostChild {
    type Target = Child;
    fn deref(&self) -> &Child {
        self.0.as_ref().expect("child present")
    }
}

impl DerefMut for HostChild {
    fn deref_mut(&mut self) -> &mut Child {
        self.0.as_mut().expect("child present")
    }
}

impl Drop for HostChild {
    fn drop(&mut self) {
        let Some(mut c) = self.0.take() else { return };
        if matches!(c.try_wait(), Ok(Some(_))) {
            return;
        }
        #[cfg(unix)]
        {
            // SAFETY: the child is not yet reaped, so the pid is still ours.
            unsafe { libc::kill(c.id() as i32, libc::SIGTERM) };
            let end = Instant::now() + Duration::from_secs(2);
            while Instant::now() < end {
                if matches!(c.try_wait(), Ok(Some(_))) {
                    return;
                }
                std::thread::sleep(Duration::from_millis(20));
            }
        }
        let _ = c.kill();
        let _ = c.wait();
    }
}

pub trait SpawnHost {
    fn spawn_host(&mut self) -> io::Result<HostChild>;
}

impl SpawnHost for Command {
    fn spawn_host(&mut self) -> io::Result<HostChild> {
        let is_host = std::path::Path::new(self.get_program())
            .file_stem()
            .is_some_and(|n| n == "monio-host");
        if is_host {
            self.arg("--exit-when-parent-dies");
        }
        self.spawn().map(|c| HostChild(Some(c)))
    }
}
