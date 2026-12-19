//! Dedicated v2 binary display transport (`monio-display-helper --v2-binary-fd <fd>`).
//! Does not alter `LineHelper`'s JSON protocol for v1 helpers; spawns a dedicated
//! background binary reader loop before sending any `snapshot` request so pipe
//! backpressure can never deadlock a full-resolution 5K/6K/8K transfer.

use crate::line_helper::LineHelper;
use monio_native_core::display::{
    DisplayInfo, DisplayProvider, Format, MAX_SNAPSHOT_BYTES, Region, Shot, SnapshotBuffer,
    SnapshotEncoding,
};
use monio_native_core::error::{ErrorCode, RpcError};
use serde_json::{Value, json};
use std::collections::HashMap;
#[cfg(unix)]
use std::io::Read;
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

#[cfg(unix)]
const MAGIC: &[u8; 4] = b"MDS2";
#[cfg(unix)]
const MAX_WIRE_PAYLOAD: usize = (MAX_SNAPSHOT_BYTES as usize) + 4096;

struct BinaryState {
    frames: Mutex<HashMap<u64, Result<Vec<u8>, RpcError>>>,
    dead: AtomicBool,
    cv: Condvar,
}

/// REAL macOS display provider speaking v2 binary pipe (`MDS2` header + raw payload)
/// when supported, while retaining v1 `capture` compatibility for small inline shots.
pub struct HelperDisplayV2 {
    line: LineHelper,
    binary: Arc<BinaryState>,
    next_req: AtomicU64,
}

impl HelperDisplayV2 {
    #[cfg(unix)]
    pub fn spawn(path: &Path) -> std::io::Result<Self> {
        use std::os::fd::FromRawFd;
        use std::os::unix::process::CommandExt;
        use std::process::{Command, Stdio};

        let mut fds = [-1i32; 2];
        if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
            return Err(std::io::Error::last_os_error());
        }
        let (read_fd, write_fd) = (fds[0], fds[1]);
        unsafe {
            libc::fcntl(read_fd, libc::F_SETFD, libc::FD_CLOEXEC);
            // Keep write_fd closed by default until pre_exec dup/clear-cloexec so unrelated spawns never inherit it.
            libc::fcntl(write_fd, libc::F_SETFD, libc::FD_CLOEXEC);
        }

        let mut cmd = Command::new(path);
        cmd.arg("--v2-binary-fd")
            .arg(write_fd.to_string())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null());
        unsafe {
            cmd.pre_exec(move || {
                if libc::fcntl(write_fd, libc::F_SETFD, 0) != 0 {
                    return Err(std::io::Error::last_os_error());
                }
                Ok(())
            });
        }
        let child = match cmd.spawn() {
            Ok(c) => c,
            Err(e) => {
                unsafe {
                    libc::close(read_fd);
                    libc::close(write_fd);
                }
                return Err(e);
            }
        };
        // Parent must close write end immediately so EOF propagates on helper exit.
        unsafe {
            libc::close(write_fd);
        }
        let mut reader_file = unsafe { std::fs::File::from_raw_fd(read_fd) };
        let binary = Arc::new(BinaryState {
            frames: Mutex::new(HashMap::new()),
            dead: AtomicBool::new(false),
            cv: Condvar::new(),
        });
        let b2 = binary.clone();
        std::thread::Builder::new()
            .name("monio-display-bin".into())
            .spawn(move || {
                let mut hdr = [0u8; 20];
                loop {
                    if reader_file.read_exact(&mut hdr).is_err() {
                        break;
                    }
                    if &hdr[..4] != MAGIC {
                        break;
                    }
                    let req_id = u64::from_be_bytes(hdr[4..12].try_into().unwrap());
                    let status = hdr[12];
                    let len = u32::from_be_bytes(hdr[16..20].try_into().unwrap()) as usize;
                    if len > MAX_WIRE_PAYLOAD {
                        let mut frames = b2.frames.lock().unwrap();
                        frames.insert(
                            req_id,
                            Err(RpcError::new(
                                ErrorCode::ResourceLimit,
                                "display.snapshot",
                                "helper payload exceeds maximum snapshot limit",
                            )
                            .reason("maxBytesExceeded")),
                        );
                        b2.cv.notify_all();
                        break;
                    }
                    let mut payload = vec![0u8; len];
                    if reader_file.read_exact(&mut payload).is_err() {
                        break;
                    }
                    let entry = if status == 0 {
                        Ok(payload)
                    } else {
                        let msg = String::from_utf8_lossy(&payload).into_owned();
                        Err(RpcError::new(ErrorCode::Internal, "display.snapshot", msg)
                            .reason("backendUnavailable"))
                    };
                    let mut frames = b2.frames.lock().unwrap();
                    if frames.len() < 16 {
                        frames.insert(req_id, entry);
                    }
                    b2.cv.notify_all();
                }
                b2.dead.store(true, Ordering::SeqCst);
                b2.cv.notify_all();
            })?;

        let line = LineHelper::from_child(child, "display.snapshot")?;
        let hello = line
            .call("hello", json!({}), Duration::from_secs(3))
            .map_err(|e| std::io::Error::other(e.message))?;
        let supports_v1 = hello
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|arr| {
                arr.iter()
                    .any(|x| x.as_str() == Some("display.snapshot.v1"))
            });
        if !supports_v1 {
            return Err(std::io::Error::other(
                "display helper does not advertise display.snapshot.v1",
            ));
        }

        Ok(Self {
            line,
            binary,
            next_req: AtomicU64::new(1),
        })
    }

    #[cfg(not(unix))]
    pub fn spawn(_path: &Path) -> std::io::Result<Self> {
        Err(std::io::Error::new(
            std::io::ErrorKind::Unsupported,
            "v2 display pipe requires unix",
        ))
    }

    fn take_binary(&self, req_id: u64, timeout: Duration) -> Result<Vec<u8>, RpcError> {
        let deadline = Instant::now() + timeout;
        let mut g = self.binary.frames.lock().unwrap();
        loop {
            if let Some(res) = g.remove(&req_id) {
                return res;
            }
            if self.binary.dead.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "display.snapshot",
                    "display binary stream closed before delivering payload",
                )
                .reason("backendUnavailable"));
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return Err(RpcError::new(
                    ErrorCode::Internal,
                    "display.snapshot",
                    "timed out waiting for binary snapshot payload",
                )
                .reason("backendUnavailable"));
            }
            g = self.binary.cv.wait_timeout(g, left).unwrap().0;
        }
    }
}

impl DisplayProvider for HelperDisplayV2 {
    fn name(&self) -> &'static str {
        "screencapturekit"
    }

    fn is_simulated(&self) -> bool {
        false
    }

    fn screen_recording(&self) -> Option<bool> {
        self.line
            .call("trusted", json!({}), Duration::from_secs(3))
            .ok()
            .and_then(|v| v["screenRecording"].as_bool())
    }

    fn displays(&self) -> Result<Vec<DisplayInfo>, RpcError> {
        let v = self
            .line
            .call("displays", json!({}), Duration::from_secs(3))?;
        let f = |d: &Value, k: &str| d["frame"][k].as_f64().unwrap_or(0.0);
        Ok(v["displays"]
            .as_array()
            .map(|a| a.as_slice())
            .unwrap_or_default()
            .iter()
            .take(32)
            .filter_map(|d| {
                Some(DisplayInfo {
                    id: d["id"].as_str()?.chars().take(32).collect(),
                    frame: [f(d, "x"), f(d, "y"), f(d, "w"), f(d, "h")],
                    pixel_size: [
                        d["pixelWidth"].as_u64()?.min(u32::MAX as u64) as u32,
                        d["pixelHeight"].as_u64()?.min(u32::MAX as u64) as u32,
                    ],
                    scale: d["scale"].as_f64().unwrap_or(1.0),
                    primary: d["primary"].as_bool().unwrap_or(false),
                })
            })
            .collect())
    }

    fn capture(
        &self,
        d: &DisplayInfo,
        r: Region,
        format: Format,
        max_bytes: u64,
    ) -> Result<Shot, RpcError> {
        let v = self.line.call(
            "capture",
            json!({
                "displayId": d.id,
                "region": {"x": r.x, "y": r.y, "w": r.w, "h": r.h},
                "format": format.name(),
                "maxBytes": max_bytes
            }),
            Duration::from_secs(10),
        )?;
        let bad = || {
            RpcError::new(
                ErrorCode::Internal,
                "display.capture",
                "helper returned a bad image",
            )
            .reason("backendUnavailable")
        };
        let bytes = v["dataB64"]
            .as_str()
            .and_then(monio_native_core::protocol::unb64)
            .ok_or_else(bad)?;
        Ok(Shot {
            bytes,
            width: v["width"].as_u64().ok_or_else(bad)? as u32,
            height: v["height"].as_u64().ok_or_else(bad)? as u32,
            format,
        })
    }

    fn snapshot(
        &self,
        d: &DisplayInfo,
        r: Region,
        encoding: SnapshotEncoding,
    ) -> Result<SnapshotBuffer, RpcError> {
        let req_id = self.next_req.fetch_add(1, Ordering::Relaxed);
        let meta = self.line.call(
            "snapshot",
            json!({
                "requestId": req_id,
                "displayId": d.id,
                "region": {"x": r.x, "y": r.y, "w": r.w, "h": r.h},
                "encoding": encoding.name(),
                "maxBytes": MAX_SNAPSHOT_BYTES,
            }),
            Duration::from_secs(15),
        )?;
        let payload = self.take_binary(req_id, Duration::from_secs(15))?;
        let bad = || {
            RpcError::new(
                ErrorCode::Internal,
                "display.snapshot",
                "helper returned invalid snapshot metadata",
            )
            .reason("backendUnavailable")
        };
        let width = meta["width"].as_u64().ok_or_else(bad)? as u32;
        let height = meta["height"].as_u64().ok_or_else(bad)? as u32;
        let stride = meta["stride"].as_u64().ok_or_else(bad)? as u32;
        let expected_len = meta["length"].as_u64().ok_or_else(bad)? as usize;
        if payload.len() != expected_len {
            return Err(RpcError::new(
                ErrorCode::Internal,
                "display.snapshot",
                format!(
                    "binary payload length {} != metadata length {}",
                    payload.len(),
                    expected_len
                ),
            )
            .reason("backendUnavailable"));
        }
        let color_space = meta["colorSpace"].as_str().unwrap_or("sRGB").to_string();
        let captured_at_monotonic_ns = meta["capturedAtMonotonicNs"]
            .as_str()
            .and_then(|s| s.parse::<u64>().ok())
            .or_else(|| meta["capturedAtMonotonicNs"].as_u64())
            .unwrap_or(0);
        Ok(SnapshotBuffer {
            width,
            height,
            stride,
            encoding,
            color_space,
            captured_at_monotonic_ns,
            bytes: Arc::from(payload.into_boxed_slice()),
        })
    }
}
