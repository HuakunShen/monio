//! `monio-fixture-xid-reuse`: creates a window, destroys it, creates another, and prints both XIDs
//! with `reused=true|false` (LS-D, XID-reuse client). The harness uses this to see whether a
//! later window can take an earlier XID. `--help` exits before any connection. Off Linux it prints
//! the unsupported message and exits 2 (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::xwin;
    use std::process::ExitCode;

    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("usage: monio-fixture-xid-reuse");
        return ExitCode::SUCCESS;
    }
    let session = match xwin::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("monio-fixture-xid-reuse: {e}");
            return ExitCode::from(1);
        }
    };
    let run = || -> xwin::XResult<(u32, u32)> {
        let first = xwin::create_window(&session, 64, 64, "xid-first")?;
        xwin::destroy(&session, first)?;
        let second = xwin::create_window(&session, 64, 64, "xid-second")?;
        Ok((first, second))
    };
    match run() {
        Ok((first, second)) => {
            println!(
                "XID first=0x{first:x} second=0x{second:x} reused={}",
                first == second
            );
            ExitCode::SUCCESS
        }
        Err(e) => {
            eprintln!("monio-fixture-xid-reuse: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("unsupported on this platform");
    std::process::ExitCode::from(2)
}
