//! Capture provider backed by an external helper process (the Swift `monio-capture-helper`
//! on macOS) speaking a line-JSON + raw-payload protocol over stdio. The helper never prompts;
//! Screen Recording must already be granted to the responsible process. Frames are PNG and
//! travel over the control channel in v0 (a data channel is future work).
use monio_native_core::capture::{Provider, RawFrame, Sink, SourceDesc};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::Status;
use serde_json::{Value, json};
use std::any::Any;
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

/// Per window: (start generation, host-side output sequence, pixel size, last valid picture).
type LastPicture = (u64, u64, [u32; 2], Option<Vec<u8>>);

/// Largest payload accepted from the helper. Frames over the control limit (256 KiB, minus base64)
/// are only readable through the data channel.
const MAX_PAYLOAD: usize = 32 * 1024 * 1024;

struct Inner {
    stdin: Mutex<ChildStdin>,
    sinks: Mutex<HashMap<String, (u64, Sink)>>, // id -> (start generation, sink)
    start_gen: AtomicU64,
    last_list: Mutex<Vec<SourceDesc>>,
    perms: Mutex<HashMap<String, Value>>,
    dead: std::sync::atomic::AtomicBool, // read loop ended: helper gone or desynchronised
    perm_cv: Condvar,
    list: Mutex<Option<Vec<Value>>>,
    cv: Condvar,
    list_lock: Mutex<()>,
    incs: Mutex<HashMap<String, u64>>,
    next_inc: AtomicU64,
}

pub struct HelperProvider {
    jpeg: bool,
    inner: Arc<Inner>,
    child: Mutex<Child>,
}

impl HelperProvider {
    pub fn spawn(helper: &Path) -> std::io::Result<Self> {
        Self::spawn_with(helper, &[])
    }
    /// `args` go to the helper, e.g. `--full` for full-resolution frames (data channel only).
    pub fn spawn_with(helper: &Path, args: &[&str]) -> std::io::Result<Self> {
        let jpeg = args.contains(&"--jpeg");
        let mut child = Command::new(helper)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()?;
        let stdin = child
            .stdin
            .take()
            .ok_or_else(|| std::io::Error::other("no stdin"))?;
        let stdout = child
            .stdout
            .take()
            .ok_or_else(|| std::io::Error::other("no stdout"))?;
        let inner = Arc::new(Inner {
            stdin: Mutex::new(stdin),
            sinks: Mutex::new(HashMap::new()),
            start_gen: AtomicU64::new(1),
            last_list: Mutex::new(vec![]),
            perms: Mutex::new(HashMap::new()),
            dead: std::sync::atomic::AtomicBool::new(false),
            perm_cv: Condvar::new(),
            list: Mutex::new(None),
            cv: Condvar::new(),
            list_lock: Mutex::new(()),
            incs: Mutex::new(HashMap::new()),
            next_inc: AtomicU64::new(1),
        });
        let i2 = inner.clone();
        std::thread::spawn(move || read_loop(i2, stdout));
        Ok(Self {
            jpeg,
            inner,
            child: Mutex::new(child),
        })
    }
}

impl HelperProvider {
    fn kill_child(&self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

impl Drop for HelperProvider {
    fn drop(&mut self) {
        if let Ok(mut c) = self.child.lock() {
            let _ = c.kill();
            let _ = c.wait();
        }
    }
}

fn send(i: &Inner, v: Value) -> bool {
    let mut line = serde_json::to_vec(&v).unwrap();
    line.push(b'\n');
    i.stdin
        .lock()
        .map(|mut s| s.write_all(&line).is_ok() && s.flush().is_ok())
        .unwrap_or(false)
}

fn read_loop(i: Arc<Inner>, out: std::process::ChildStdout) {
    let mut r = BufReader::new(out);
    let mut line = String::new();
    // Per window: the last picture and a host-side monotonic sequence (frames and idle confirmations).
    let mut last: HashMap<String, LastPicture> = HashMap::new();
    loop {
        line.clear();
        if r.read_line(&mut line).unwrap_or(0) == 0 {
            break; // helper exited: no more frames
        }
        let Ok(h) = serde_json::from_str::<Value>(line.trim()) else {
            break; // payload length unknown: the stream is desynchronised, give up on this helper
        };
        let len = h.get("len").and_then(Value::as_u64).unwrap_or(0) as usize;
        if len > MAX_PAYLOAD {
            break; // protocol violation: cannot resync, give up on the helper
        }
        let mut payload = vec![0u8; len];
        if len > 0 && r.read_exact(&mut payload).is_err() {
            break;
        }
        match h.get("t").and_then(Value::as_str) {
            Some("list") => {
                *i.list.lock().unwrap() = Some(
                    h.get("windows")
                        .and_then(Value::as_array)
                        .cloned()
                        .unwrap_or_default(),
                );
                i.cv.notify_all();
            }
            Some("permission") => {
                if let Some(c) = h.get("capability").and_then(Value::as_str) {
                    i.perms
                        .lock()
                        .unwrap()
                        .insert(c.into(), h["status"].clone());
                    i.perm_cv.notify_all();
                }
            }
            Some("frame") | Some("idle") => {
                let is_idle = h.get("t").and_then(Value::as_str) == Some("idle");
                let id = h
                    .get("id")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let fgen = h.get("gen").and_then(Value::as_u64).unwrap_or(0);
                // Frames of an earlier start of the same window id must never reach a newer sink.
                let sink = i
                    .sinks
                    .lock()
                    .unwrap()
                    .get(&id)
                    .filter(|(g, _)| *g == fgen)
                    .map(|(_, s)| s.clone());
                let Some(sink) = sink else {
                    // No live registration for this generation: drop its cache, but never a NEWER
                    // generation's entry (a straggler from an old stream must not reset the sequence).
                    if last.get(&id).is_some_and(|l| l.0 == fgen) {
                        last.remove(&id);
                    }
                    continue;
                };
                let (size, body) = if is_idle {
                    // ScreenCaptureKit says nothing changed: re-confirm the last picture as current.
                    match last.get(&id).filter(|l| l.0 == fgen) {
                        Some((_, _, size, Some(pic))) => (*size, pic.clone()),
                        _ => continue, // no (valid) picture to confirm: never re-sink an invalidated one
                    }
                } else {
                    (
                        [
                            h.get("w").and_then(Value::as_u64).unwrap_or(0) as u32,
                            h.get("h").and_then(Value::as_u64).unwrap_or(0) as u32,
                        ],
                        payload,
                    )
                };
                let out_seq = last.get(&id).filter(|l| l.0 == fgen).map_or(1, |l| l.1 + 1);
                last.insert(id.clone(), (fgen, out_seq, size, Some(body.clone())));
                sink(RawFrame {
                    seq: out_seq,
                    captured_at: Instant::now(),
                    pixel_size: size,
                    geometry_revision: 0,
                    payload: body,
                });
            }
            Some("stopped") | Some("error") => {
                // Any error for a window means its latest picture may be missing (e.g. one frame
                // failed to encode): never let a later `idle` re-confirm the older cached picture.
                // A `stopped` also ends the window's cache (it is pruned, not kept for the helper's lifetime).
                if let Some(id) = h.get("id").and_then(Value::as_str) {
                    if h.get("t").and_then(Value::as_str) == Some("stopped") {
                        last.remove(id);
                    } else if let Some(l) = last.get_mut(id) {
                        l.3 = None; // keep the sequence counter: seq must never go backwards
                    }
                }
                // Only a `stopped` for the CURRENT generation ends delivery; an `error` (e.g. one
                // oversize frame) leaves the stream and its sink alone. The guard still stops it.
                if h.get("t").and_then(Value::as_str) == Some("stopped")
                    && let Some(id) = h.get("id").and_then(Value::as_str)
                {
                    let g = h.get("gen").and_then(Value::as_u64).unwrap_or(0);
                    let mut sinks = i.sinks.lock().unwrap();
                    if sinks.get(id).is_some_and(|(cur, _)| *cur == g) {
                        sinks.remove(id);
                    }
                }
                eprintln!("monio-host: helper: {h}");
            }
            _ => {}
        }
    }
    i.dead.store(true, Ordering::SeqCst);
    i.sinks.lock().unwrap().clear();
    i.cv.notify_all();
    i.perm_cv.notify_all();
}

struct Guard {
    i: Arc<Inner>,
    id: String,
    start_gen: u64,
}
impl Drop for Guard {
    fn drop(&mut self) {
        let mut sinks = self.i.sinks.lock().unwrap();
        // Remove only our own registration; a newer start of the same id keeps its sink.
        if sinks
            .get(&self.id)
            .is_some_and(|(g, _)| *g == self.start_gen)
        {
            sinks.remove(&self.id);
        }
        drop(sinks);
        // Always stop OUR generation (the helper ignores a mismatch), so a stream cannot
        // outlive its guard even if the sink registration is already gone.
        send(
            &self.i,
            json!({"cmd": "stop", "id": self.id, "gen": self.start_gen}),
        );
    }
}

impl Provider for HelperProvider {
    fn name(&self) -> &'static str {
        "screencapturekit"
    }
    fn is_simulated(&self) -> bool {
        false
    }
    fn payload_format(&self) -> &'static str {
        if self.jpeg { "image/jpeg" } else { "image/png" }
    }
    fn check_permission(&self, capability: &str) -> Option<Status> {
        let cap: String = capability.chars().take(64).collect();
        self.inner.perms.lock().unwrap().remove(&cap);
        if !send(&self.inner, json!({"cmd": "permission", "capability": cap})) {
            return None;
        }
        let mut perms = self.inner.perms.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        while !perms.contains_key(&cap) {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return None;
            }
            perms = self.inner.perm_cv.wait_timeout(perms, left).unwrap().0;
        }
        let v = perms.remove(&cap)?;
        drop(perms);
        let mut st: Status = serde_json::from_value(v).ok()?;
        // The helper measures ITSELF; which app the OS attributes the grant to is unproven (M02).
        st.owner = None;
        Some(st)
    }
    fn list(&self) -> Vec<SourceDesc> {
        if self.inner.dead.load(Ordering::SeqCst) {
            // Fail closed: a dead or desynchronised helper has no windows (captures get reaped); make sure it is gone.
            self.kill_child();
            self.inner.last_list.lock().unwrap().clear();
            return vec![];
        }
        let _g = self.inner.list_lock.lock().unwrap();
        *self.inner.list.lock().unwrap() = None;
        if !send(&self.inner, json!({"cmd": "list"})) {
            return vec![];
        }
        let mut slot = self.inner.list.lock().unwrap();
        let deadline = Instant::now() + Duration::from_secs(3);
        while slot.is_none() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                // Failure is not "no windows": keep the last answer instead of reaping every capture.
                return self.inner.last_list.lock().unwrap().clone();
            }
            slot = self.inner.cv.wait_timeout(slot, left).unwrap().0;
        }
        let wins = slot.take().unwrap_or_default();
        drop(slot);
        // A window id that disappears and later returns is a new incarnation.
        let mut incs = self.inner.incs.lock().unwrap();
        let live: Vec<String> = wins
            .iter()
            .filter_map(|w| w["id"].as_str().map(String::from))
            .collect();
        incs.retain(|k, _| live.contains(k));
        let out: Vec<SourceDesc> = wins
            .iter()
            .filter_map(|w| {
                let id = w["id"].as_str()?.to_string();
                let inc = *incs
                    .entry(id.clone())
                    .or_insert_with(|| self.inner.next_inc.fetch_add(1, Ordering::SeqCst));
                Some(SourceDesc {
                    id,
                    incarnation: inc,
                    app: w["app"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(128)
                        .collect(),
                    title: w["title"]
                        .as_str()
                        .unwrap_or_default()
                        .chars()
                        .take(256)
                        .collect(),
                    size: [
                        w["w"].as_u64().unwrap_or(0) as u32,
                        w["h"].as_u64().unwrap_or(0) as u32,
                    ],
                    geometry_revision: 0,
                })
            })
            .collect();
        *self.inner.last_list.lock().unwrap() = out.clone();
        out
    }
    fn start(&self, id: &str, _inc: u64, sink: Sink) -> Result<Box<dyn Any + Send>, RpcError> {
        if self.inner.dead.load(Ordering::SeqCst) {
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "capture.start",
                "capture helper is not running",
            ));
        }
        let start_gen = self.inner.start_gen.fetch_add(1, Ordering::SeqCst);
        self.inner
            .sinks
            .lock()
            .unwrap()
            .insert(id.into(), (start_gen, sink));
        if !send(
            &self.inner,
            json!({"cmd": "start", "id": id, "fps": 30, "gen": start_gen}),
        ) {
            self.inner.sinks.lock().unwrap().remove(id);
            return Err(RpcError::new(
                ErrorCode::Unsupported,
                "capture.start",
                "capture helper is not running",
            ));
        }
        Ok(Box::new(Guard {
            i: self.inner.clone(),
            id: id.into(),
            start_gen,
        }))
    }
}
