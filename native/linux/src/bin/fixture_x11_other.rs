//! `monio-fixture-x11-other`: executable C, a solid green window (LS-D). A separate executable so
//! tests can tell two processes apart by name. Same rules as `monio-fixture-x11`: `--help` exits
//! before any connection, and off Linux it prints the unsupported message and exits 2 (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::{LOOK_C, SMALL_HEIGHT, SMALL_WIDTH, solid_frame, xwin};
    use std::process::ExitCode;

    if std::env::args().skip(1).any(|a| a == "--help" || a == "-h") {
        println!("usage: monio-fixture-x11-other");
        return ExitCode::SUCCESS;
    }
    let (w, h) = (SMALL_WIDTH, SMALL_HEIGHT);
    let pixels = solid_frame(w, h, LOOK_C);
    let session = match xwin::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("monio-fixture-x11-other: {e}");
            return ExitCode::from(1);
        }
    };
    match xwin::create_window(&session, w, h, "monio-fixture-x11-other")
        .and_then(|win| xwin::paint(&session, win, w, h, &pixels).map(|()| win))
    {
        Ok(win) => {
            println!("READY 0x{win:x}");
            loop {
                std::thread::park();
            }
        }
        Err(e) => {
            eprintln!("monio-fixture-x11-other: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("unsupported on this platform");
    std::process::ExitCode::from(2)
}
