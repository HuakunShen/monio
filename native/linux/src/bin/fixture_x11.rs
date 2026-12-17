//! `monio-fixture-x11`: window A (`--role a`, default) or B (`--role b`) on `$DISPLAY`. `--big`
//! draws the 1400x1056 noise fixture with a solid centre (review 09 R-04). Only the harness runs
//! it, inside its outer bubblewrap and private display (LS-B). `--help` exits before any connection.
//!
//! Both `main` functions are always present (review 09 R-06): off Linux it prints the unsupported
//! message and exits 2.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::{
        BIG_HEIGHT, BIG_WIDTH, LOOK_A, LOOK_B, Look, SMALL_HEIGHT, SMALL_WIDTH, noise_frame,
        solid_frame, xwin,
    };
    use std::process::ExitCode;

    const USAGE: &str = "usage: monio-fixture-x11 [--role a|b] [--big]";
    let mut role: Look = LOOK_A;
    let mut big = false;
    let args: Vec<String> = std::env::args().skip(1).collect();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--big" => big = true,
            "--role" => match iter.next().map(String::as_str) {
                Some("a") => role = LOOK_A,
                Some("b") => role = LOOK_B,
                _ => {
                    eprintln!("--role needs a or b\n{USAGE}");
                    return ExitCode::from(2);
                }
            },
            other => {
                eprintln!("unknown argument {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    let (w, h) = if big {
        (BIG_WIDTH, BIG_HEIGHT)
    } else {
        (SMALL_WIDTH, SMALL_HEIGHT)
    };
    let pixels = if big {
        noise_frame(w, h, 0x9E37_79B9_7F4A_7C15, role)
    } else {
        solid_frame(w, h, role)
    };
    let session = match xwin::connect() {
        Ok(s) => s,
        Err(e) => {
            eprintln!("monio-fixture-x11: {e}");
            return ExitCode::from(1);
        }
    };
    let result = xwin::create_window(&session, w, h, "monio-fixture-x11")
        .and_then(|win| xwin::paint(&session, win, w, h, &pixels).map(|()| win));
    match result {
        Ok(win) => {
            println!("READY 0x{win:x}");
            // The window stays until the harness kills this process.
            loop {
                std::thread::park();
            }
        }
        Err(e) => {
            eprintln!("monio-fixture-x11: {e}");
            ExitCode::from(1)
        }
    }
}

#[cfg(not(target_os = "linux"))]
fn main() -> std::process::ExitCode {
    eprintln!("unsupported on this platform");
    std::process::ExitCode::from(2)
}
