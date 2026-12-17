//! `monio-fixture-xid-reuse`: MF-03 X3 forced XID reuse. Client 1 creates window W and disconnects.
//! Client 2 connects and creates windows until one has W's XID, within a fixed number of tries
//! (review 31 D3). It prints `XID first=... second=... reused=true|false`. Reuse is reported only
//! when the second window really has W's XID. If no reuse happens in the limit, the binary prints
//! `BLOCKED` and exits 3, and the test reports BLOCKED, never PASS.
//!
//! On reuse, the second window is painted, `READY 0x...` is printed, and the process stays up until
//! the server goes away. Off Linux it prints the unsupported message and exits 2 (review 09 R-06).

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::session::{EXIT_REFUSED, require_private_session};
    use monio_native_linux::fixtures::xwin::{
        Target, connect, create_window, paint_when_exposed, serve,
    };
    use monio_native_linux::fixtures::{LOOK_A, solid_frame};
    use std::io::Write;
    use std::process::ExitCode;
    use x11rb::COPY_FROM_PARENT;
    use x11rb::connection::Connection;
    use x11rb::protocol::xproto::{ConnectionExt, CreateWindowAux, EventMask, WindowClass};

    const USAGE: &str = "usage: monio-fixture-xid-reuse";
    /// Creations allowed on client 2 before the result is BLOCKED.
    const TRIES: u32 = 512;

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
            eprintln!("monio-fixture-xid-reuse: refused: {reason}");
            return ExitCode::from(EXIT_REFUSED);
        }
    };

    // Keeper: a second connection held until exit. Without -noreset, Xvfb resets when its last client
    // leaves, and client 1 may be that client (review 33 E1b). The keeper keeps the server up.
    let _keeper = match connect(&session.display) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("monio-fixture-xid-reuse: {e}");
            return ExitCode::from(1);
        }
    };

    // Client 1: create W, then disconnect when this block ends.
    let first = {
        let c1 = match connect(&session.display) {
            Ok(c) => c,
            Err(e) => {
                eprintln!("monio-fixture-xid-reuse: {e}");
                return ExitCode::from(1);
            }
        };
        match create_window(&c1, "xid-first", 0, 0, 64, 64) {
            Ok(w) => w,
            Err(e) => {
                eprintln!("monio-fixture-xid-reuse: {e}");
                return ExitCode::from(1);
            }
        }
    };

    // Client 2: create windows until one has W's XID.
    let c2 = match connect(&session.display) {
        Ok(c) => c,
        Err(e) => {
            eprintln!("monio-fixture-xid-reuse: {e}");
            return ExitCode::from(1);
        }
    };
    let aux = CreateWindowAux::new().event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY);
    let mut found: Option<(u32, u32)> = None;
    for tries in 1..=TRIES {
        let id = match c2.conn.generate_id() {
            Ok(id) => id,
            Err(e) => {
                eprintln!("monio-fixture-xid-reuse: {e}");
                return ExitCode::from(1);
            }
        };
        let created = c2.conn.create_window(
            COPY_FROM_PARENT as u8,
            id,
            c2.root,
            0,
            0,
            64,
            64,
            0,
            WindowClass::INPUT_OUTPUT,
            c2.visual,
            &aux,
        );
        if created.is_err() {
            eprintln!("monio-fixture-xid-reuse: create_window failed");
            return ExitCode::from(1);
        }
        if id == first {
            found = Some((tries, id));
            break;
        }
        let _ = c2.conn.destroy_window(id);
    }
    let Some((tries, second)) = found else {
        println!("BLOCKED no reuse of 0x{first:x} in {TRIES} creations");
        return ExitCode::from(3);
    };
    let _ = c2.conn.flush();
    let reused = second == first;
    println!("XID first=0x{first:x} second=0x{second:x} reused={reused} tries={tries}");

    let pixels = solid_frame(64, 64, LOOK_A);
    let run = || -> Result<(), Box<dyn std::error::Error>> {
        c2.conn.map_window(second)?;
        c2.conn.flush()?;
        let targets = [Target {
            win: second,
            width: 64,
            height: 64,
            pixels: pixels.clone(),
        }];
        paint_when_exposed(&c2, &targets)?;
        println!("READY 0x{second:x}");
        std::io::stdout().flush()?;
        serve(&c2, &targets)?;
        Ok(())
    };
    match run() {
        Ok(()) => ExitCode::SUCCESS,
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
