//! `monio-fixture-x11-other`: executable C, one solid green window "Monio Fixture C" in its own
//! process (review 31 D2). Same rules as `monio-fixture-x11`: a private-session check before any
//! connection (exit 77), `READY 0x...` only after the window has been painted, and a bad argument
//! exits 2. Off Linux it prints the unsupported message and exits 2 (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::session::{EXIT_REFUSED, require_private_session};
    use monio_native_linux::fixtures::xwin::{
        Target, connect, create_window, paint_when_exposed, serve,
    };
    use monio_native_linux::fixtures::{LOOK_C, SMALL_HEIGHT, SMALL_WIDTH, solid_frame};
    use std::io::Write;
    use std::process::ExitCode;

    const USAGE: &str = "usage: monio-fixture-x11-other";
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {}
        [a] if a == "--help" || a == "-h" => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("unknown arguments {args:?}\n{USAGE}");
            return ExitCode::from(2);
        }
    }

    let session = match require_private_session() {
        Ok(s) => s,
        Err(reason) => {
            eprintln!("monio-fixture-x11-other: refused: {reason}");
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    let x = match connect(&session.display) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("monio-fixture-x11-other: {e}");
            return ExitCode::from(1);
        }
    };
    let pixels = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_C);
    let run = || -> Result<u32, Box<dyn std::error::Error>> {
        let c = // On screen for the 1280x1024 harness display (review 33 E1).
        create_window(&x, "Monio Fixture C", 900, 300, SMALL_WIDTH, SMALL_HEIGHT)?;
        let targets = [Target {
            win: c,
            width: SMALL_WIDTH,
            height: SMALL_HEIGHT,
            pixels: pixels.clone(),
        }];
        paint_when_exposed(&x, &targets)?;
        println!("READY 0x{c:x}");
        std::io::stdout().flush()?;
        serve(&x, &targets)?;
        Ok(c)
    };
    match run() {
        Ok(_) => ExitCode::SUCCESS,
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
