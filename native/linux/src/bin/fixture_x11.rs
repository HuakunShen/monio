//! `monio-fixture-x11`: windows "Monio Fixture A" (red centre) and "Monio Fixture B" (blue centre),
//! both in this one process (review 31 D2, MF-06 item 12). `--big` makes A the 1400x1056 noise
//! fixture with a solid 200x200 centre (review 09 R-04). Only the private harness runs it.
//!
//! Output: `READY <A> <B>` on stdout, printed only after both windows have been painted and the
//! server has processed the drawing. Exit codes: 0 when it stops, 1 on an X error, 2 for bad
//! arguments, 77 when the private-session check refuses (review 31 D1).
//!
//! Both `main` functions are always present (review 09 R-06): off Linux it prints the unsupported
//! message and exits 2.

#[cfg(target_os = "linux")]
fn main() -> std::process::ExitCode {
    use monio_native_linux::fixtures::session::{EXIT_REFUSED, require_private_session};
    use monio_native_linux::fixtures::xwin::{
        Target, connect, create_window, paint_when_exposed, serve,
    };
    use monio_native_linux::fixtures::{
        BIG_HEIGHT, BIG_WIDTH, LOOK_A, LOOK_B, SMALL_HEIGHT, SMALL_WIDTH, noise_frame, solid_frame,
    };
    use std::io::Write;
    use std::process::ExitCode;

    const USAGE: &str = "usage: monio-fixture-x11 [--big]";
    const NOISE_SEED: u64 = 0x9E37_79B9_7F4A_7C15;
    // Harness screen is 1280x1024 (review 33 E1): B must sit on it, or it never gets an Expose.
    const B_X: i16 = 900;

    let mut big = false;
    for arg in std::env::args().skip(1) {
        match arg.as_str() {
            "--help" | "-h" => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            "--big" => big = true,
            other => {
                eprintln!("unknown argument {other}\n{USAGE}");
                return ExitCode::from(2);
            }
        }
    }

    let session = match require_private_session() {
        Ok(s) => s,
        Err(reason) => {
            eprintln!("monio-fixture-x11: refused: {reason}");
            return ExitCode::from(EXIT_REFUSED);
        }
    };
    let x = match connect(&session.display) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("monio-fixture-x11: {e}");
            return ExitCode::from(1);
        }
    };

    let (a_w, a_h) = if big {
        (BIG_WIDTH, BIG_HEIGHT)
    } else {
        (SMALL_WIDTH, SMALL_HEIGHT)
    };
    let a_pixels = if big {
        noise_frame(a_w, a_h, NOISE_SEED, LOOK_A)
    } else {
        solid_frame(a_w, a_h, LOOK_A)
    };
    let b_pixels = solid_frame(SMALL_WIDTH, SMALL_HEIGHT, LOOK_B);

    let run = || -> Result<(u32, u32), Box<dyn std::error::Error>> {
        let a = create_window(&x, "Monio Fixture A", 0, 0, a_w, a_h)?;
        let b = create_window(&x, "Monio Fixture B", B_X, 0, SMALL_WIDTH, SMALL_HEIGHT)?;
        let targets = [
            Target {
                win: a,
                width: a_w,
                height: a_h,
                pixels: a_pixels.clone(),
            },
            Target {
                win: b,
                width: SMALL_WIDTH,
                height: SMALL_HEIGHT,
                pixels: b_pixels.clone(),
            },
        ];
        paint_when_exposed(&x, &targets)?;
        println!("READY 0x{a:x} 0x{b:x}");
        std::io::stdout().flush()?;
        serve(&x, &targets)?;
        Ok((a, b))
    };
    match run() {
        Ok(_) => ExitCode::SUCCESS,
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
