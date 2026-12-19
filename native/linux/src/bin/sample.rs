//! Sample binary for the binary rule in README.md (LS-0, review 09 R-06, review 26 MF-1).
//!
//! Both `main` functions are always present, so `--all-features` builds on every target.
//! On Linux it prints one line and exits 0. On every other OS it prints `unsupported on this
//! platform` to stderr and exits 2.

#[cfg(target_os = "linux")]
fn main() {
    println!("monio-linux-sample: linux");
}

#[cfg(not(target_os = "linux"))]
fn main() {
    eprintln!("unsupported on this platform");
    std::process::exit(2);
}
