//! Shared helpers for the dynamic X11 provider tests. They run only inside the outer bubblewrap
//! with a private Xvfb (`scripts/x11-dynamic.sh`); anywhere else they fail with BLOCKED.
#![allow(dead_code)]
use std::io::{BufRead, BufReader};
use std::process::{Child, Command, Stdio};
use std::sync::mpsc::{self, Receiver};
use std::time::{Duration, Instant};

pub const TIMEOUT: Duration = Duration::from_secs(30);
pub const SEED: u64 = 0x9E37_79B9_7F4A_7C15; // same as monio-fixture-x11's NOISE_SEED

pub fn need(name: &str) -> String {
    std::env::var(name)
        .unwrap_or_else(|_| panic!("BLOCKED: {name} not set; run via scripts/x11-dynamic.sh"))
}

pub fn private_env() -> Vec<(&'static str, String)> {
    let display = need("DISPLAY");
    assert_eq!(display, ":600", "BLOCKED: display must be the private :600");
    vec![
        ("DISPLAY", display),
        ("XAUTHORITY", need("XAUTHORITY")),
        ("HOME", need("HOME")),
        ("XDG_RUNTIME_DIR", need("XDG_RUNTIME_DIR")),
    ]
}

/// A child process whose stdout lines arrive on a channel. Killed and reaped on drop.
pub struct Proc {
    pub child: Child,
    lines: Receiver<String>,
    pub seen: Vec<String>,
}

impl Proc {
    pub fn spawn(bin: &str, args: &[&str], extra_env: &[(&str, &str)]) -> Self {
        let mut child = Command::new(bin)
            .args(args)
            .env_clear()
            .envs(private_env())
            .envs(extra_env.iter().copied())
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .unwrap_or_else(|e| panic!("spawn {bin}: {e}"));
        let (tx, rx) = mpsc::channel();
        for pipe in [
            child
                .stdout
                .take()
                .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
            child
                .stderr
                .take()
                .map(|s| Box::new(s) as Box<dyn std::io::Read + Send>),
        ]
        .into_iter()
        .flatten()
        {
            let tx = tx.clone();
            std::thread::spawn(move || {
                for line in BufReader::new(pipe).lines().map_while(Result::ok) {
                    if tx.send(line).is_err() {
                        break;
                    }
                }
            });
        }
        Self {
            child,
            lines: rx,
            seen: Vec::new(),
        }
    }

    pub fn wait_for(&mut self, prefix: &str) -> String {
        if let Some(l) = self.seen.iter().find(|l| l.contains(prefix)) {
            return l.clone();
        }
        let deadline = Instant::now() + TIMEOUT;
        loop {
            match self
                .lines
                .recv_timeout(deadline.saturating_duration_since(Instant::now()))
            {
                Ok(line) => {
                    let hit = line.contains(prefix);
                    self.seen.push(line.clone());
                    if hit {
                        return line;
                    }
                }
                Err(_) => panic!(
                    "no line with {prefix:?} within {TIMEOUT:?}; saw {:?}",
                    self.seen
                ),
            }
        }
    }

    /// Wait for the process to exit; `None` on timeout.
    pub fn wait_exit(&mut self, within: Duration) -> Option<std::process::ExitStatus> {
        let deadline = Instant::now() + within;
        while Instant::now() < deadline {
            if let Ok(Some(s)) = self.child.try_wait() {
                while let Ok(l) = self.lines.try_recv() {
                    self.seen.push(l);
                }
                return Some(s);
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        None
    }

    pub fn kill(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

impl Drop for Proc {
    fn drop(&mut self) {
        self.kill();
    }
}

pub fn hex(s: &str) -> u32 {
    u32::from_str_radix(s.trim_start_matches("0x"), 16).expect("hex id")
}

/// `(width, height, RGB bytes)` of a PNG.
pub fn decode_png(bytes: &[u8]) -> (u32, u32, Vec<u8>) {
    let mut r = png::Decoder::new(std::io::Cursor::new(bytes))
        .read_info()
        .expect("valid PNG");
    let mut buf = vec![0; r.output_buffer_size().expect("size")];
    let info = r.next_frame(&mut buf).expect("PNG frame");
    assert_eq!(info.color_type, png::ColorType::Rgb);
    buf.truncate(info.buffer_size());
    (info.width, info.height, buf)
}

pub fn rgb_at(rgb: &[u8], w: u32, x: u32, y: u32) -> [u8; 3] {
    let i = ((y * w + x) * 3) as usize;
    [rgb[i], rgb[i + 1], rgb[i + 2]]
}

/// Poll `check` until it returns true or TIMEOUT passes.
pub fn eventually(what: &str, mut check: impl FnMut() -> bool) {
    let deadline = Instant::now() + TIMEOUT;
    while Instant::now() < deadline {
        if check() {
            return;
        }
        std::thread::sleep(Duration::from_millis(40));
    }
    panic!("condition not met in time: {what}");
}

/// Number of pixels in `rgb` (w x h) that differ from the BGRX buffer `expected`.
pub fn mismatches(rgb: &[u8], w: u32, h: u32, expected: &[u8]) -> usize {
    let mut bad = 0;
    for y in 0..h {
        for x in 0..w {
            let e = monio_native_linux::fixtures::pixel_at(expected, w as u16, x as u16, y as u16);
            if rgb_at(rgb, w, x, y) != [e.0, e.1, e.2] {
                bad += 1;
            }
        }
    }
    bad
}
