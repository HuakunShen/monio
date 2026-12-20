//! `HelperRecorder`: the `RecorderProvider` backed by the Swift `monio-record-helper` process (design 05, slice R4).
//!
//! One helper process per recording, spawned lazily at `start` (never at host start), speaking line JSON over stdio
//! (protocol in `swift/Sources/MonioRecordHelper/HelperCore.swift`). The helper records nothing until a `start` line
//! arrives, finalizes its files on `stop`, on stdin close (this host died: the kernel closes the pipe, so no helper
//! outlives a `kill -9` of the host) and on SIGTERM.
//!
//! Fail-closed rules (each has a test in `tests/record_helper_e2e.rs` or in this file):
//! - Every helper reply is bounded in time: `Timeouts::start`/`reply` (5 s) and `Timeouts::finalize` (15 s). The host
//!   calls the provider under its table lock, so a hung helper must not hold it: on timeout the helper is killed
//!   and the recording ends `failed`, leaving the `.partial` (fragmented files stay readable) and never a `.rec`.
//! - A helper that dies mid-recording makes `state()` return `Failed` (reason `crash`); the partial is kept.
//! - Recording ids are random (128 bit, from the OS), generated here. The SIMULATED provider's counter ids clash with
//!   leftovers of an earlier run; the helper additionally refuses an id whose `.partial` or `.rec` already exists.
//! - `state()` never blocks: it reads what the helper's unsolicited `state` events and the child's exit told us.
//!
//! SOURCES in this slice are SYNTHETIC (frames and tone made by the helper). `--source screen|window` is slice R5.
use monio_native_core::record::{
    ConcurrentRecordBackend, CursorMode, PointerSource, RecordError, RecordJobHandle,
    RecordOutcome, RecordReason, RecordSpec, RecordState, RecorderHandle, RecorderProvider,
    VirtualPointerAction, final_dir, partial_dir,
};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};
use std::time::{Duration, Instant};

/// Largest line accepted from the helper; over it the helper is treated as desynchronised and ends.
const MAX_LINE: usize = 1 << 20;

/// Time bounds on helper replies. `start` covers spawn to first frame, `finalize` the file close on `stop`.
#[derive(Debug, Clone, Copy)]
pub struct Timeouts {
    pub start: Duration,
    pub reply: Duration,
    pub finalize: Duration,
    /// After the last command: how long a helper may take to exit once its stdin is closed before it is killed.
    pub exit_grace: Duration,
}

impl Default for Timeouts {
    fn default() -> Self {
        Self {
            start: Duration::from_secs(5),
            reply: Duration::from_secs(5),
            finalize: Duration::from_secs(15),
            exit_grace: Duration::from_secs(5),
        }
    }
}

fn lock<T>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn parse_state(s: &str) -> Option<RecordState> {
    Some(match s {
        "idle" => RecordState::Idle,
        "starting" => RecordState::Starting,
        "recording" => RecordState::Recording,
        "paused" => RecordState::Paused,
        "finalizing" => RecordState::Finalizing,
        "done" => RecordState::Done,
        "failed" => RecordState::Failed,
        _ => return None,
    })
}

fn parse_reason(s: &str) -> Option<RecordReason> {
    Some(match s {
        "requested" => RecordReason::Requested,
        "maxDuration" => RecordReason::MaxDuration,
        "maxBytes" => RecordReason::MaxBytes,
        "diskLow" => RecordReason::DiskLow,
        "limitReached" => RecordReason::LimitReached,
        "sessionEnded" => RecordReason::SessionEnded,
        "hostExit" => RecordReason::HostExit,
        "sourceLost" => RecordReason::SourceLost,
        "sourceFailed" => RecordReason::SourceFailed,
        "writerFailed" => RecordReason::WriterFailed,
        "crash" => RecordReason::Crash,
        _ => return None,
    })
}

/// 128 random bits as 32 lowercase hex characters (a safe id: `[0-9a-f]{32}`).
fn random_id() -> Result<String, RecordError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| RecordError::Io("no randomness".into()))?;
    Ok(b.iter().map(|x| format!("{x:02x}")).collect())
}

/// The end of a recording as the helper (or our own fail-closed handling) reported it.
#[derive(Clone, Copy)]
struct Term {
    state: RecordState,
    reason: Option<RecordReason>,
    duration_ms: u64,
}

struct Inner {
    replies: HashMap<u64, Value>,
    /// Last non-terminal state the helper announced.
    state: RecordState,
    term: Option<Term>,
    /// The helper's stdout ended (exited or desynchronised).
    dead: bool,
}

struct Shared {
    m: Mutex<Inner>,
    cv: Condvar,
}

fn reader(stdout: impl Read, sh: Arc<Shared>) {
    let mut r = BufReader::new(stdout);
    let mut line = String::new();
    loop {
        line.clear();
        match r.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
            Ok(0) | Err(_) => break,
            Ok(_) => {}
        }
        if !line.ends_with('\n') {
            break; // over the cap: cannot resync
        }
        let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
            break;
        };
        let mut g = lock(&sh.m);
        if v.get("event").and_then(Value::as_str) == Some("state") {
            if let Some(st) = v.get("state").and_then(Value::as_str).and_then(parse_state) {
                if st.is_terminal() {
                    g.term = Some(Term {
                        state: st,
                        reason: v
                            .get("reason")
                            .and_then(Value::as_str)
                            .and_then(parse_reason),
                        duration_ms: v.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
                    });
                } else {
                    g.state = st;
                }
            }
        } else if let Some(id) = v.get("id").and_then(Value::as_u64)
            && g.replies.len() < 64
        {
            g.replies.insert(id, v);
        }
        sh.cv.notify_all();
    }
    lock(&sh.m).dead = true;
    sh.cv.notify_all();
}

enum CallFail {
    /// No answer in time, or the helper ended: it has been killed.
    Gone,
    /// The helper answered with an error code.
    Refused(String),
}

struct Active {
    id: String,
    partial: PathBuf,
    fin: PathBuf,
    child: Child,
    stdin: Option<ChildStdin>,
    sh: Arc<Shared>,
    next: u64,
    started: Instant,
    outcome: Option<RecordOutcome>,
    exit_grace: Duration,
}

impl Active {
    fn spawn(
        path: &Path,
        source: &str,
        dir: &Path,
        id: &str,
        exit_grace: Duration,
    ) -> Result<Self, RecordError> {
        // A freshly written executable can be "text file busy" (ETXTBSY) for a few ms while a
        // concurrent fork in this process still holds its write descriptor. Retry only that case.
        let mut attempt = 0;
        let mut child = loop {
            match Command::new(path)
                .args(["--source", source, "--recordings-dir"])
                .arg(dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
            {
                Ok(c) => break c,
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return Err(RecordError::SourceFailed),
            }
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RecordError::SourceFailed);
        };
        let sh = Arc::new(Shared {
            m: Mutex::new(Inner {
                replies: HashMap::new(),
                state: RecordState::Starting,
                term: None,
                dead: false,
            }),
            cv: Condvar::new(),
        });
        let s2 = sh.clone();
        std::thread::spawn(move || reader(stdout, s2));
        Ok(Self {
            id: id.to_string(),
            partial: partial_dir(dir, id),
            fin: final_dir(dir, id),
            child,
            stdin: Some(stdin),
            sh,
            next: 1,
            started: Instant::now(),
            outcome: None,
            exit_grace,
        })
    }

    /// Kill the helper now and record `reason` as the end of the recording (only when it had not ended yet).
    fn fail_closed(&mut self, reason: RecordReason) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        self.stdin = None;
        let ms = self.started.elapsed().as_millis() as u64;
        let mut g = lock(&self.sh.m);
        g.dead = true;
        g.term.get_or_insert(Term {
            state: RecordState::Failed,
            reason: Some(reason),
            duration_ms: ms,
        });
    }

    /// A helper that exited (or whose stdout ended) before reporting an end is a crash: the partial stays.
    fn refresh(&mut self) {
        let ended = lock(&self.sh.m).dead || matches!(self.child.try_wait(), Ok(Some(_)));
        if ended && lock(&self.sh.m).term.is_none() {
            self.fail_closed(RecordReason::Crash);
        }
    }

    fn state(&mut self) -> RecordState {
        self.refresh();
        let g = lock(&self.sh.m);
        g.term.map(|t| t.state).unwrap_or(g.state)
    }

    /// Send one command and wait at most `timeout` for its reply. Timeout or death kills the helper.
    fn call(&mut self, cmd: &str, extra: Value, timeout: Duration) -> Result<Value, CallFail> {
        let id = self.next;
        self.next += 1;
        let mut msg = extra;
        msg["id"] = json!(id);
        msg["cmd"] = json!(cmd);
        let mut line = serde_json::to_vec(&msg).unwrap_or_default();
        line.push(b'\n');
        let sent = self
            .stdin
            .as_mut()
            .is_some_and(|s| s.write_all(&line).is_ok() && s.flush().is_ok());
        if !sent {
            self.fail_closed(RecordReason::Crash);
            return Err(CallFail::Gone);
        }
        let deadline = Instant::now() + timeout;
        let mut g = lock(&self.sh.m);
        let v = loop {
            if let Some(v) = g.replies.remove(&id) {
                break v;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || g.dead {
                let hung = !g.dead;
                drop(g);
                self.fail_closed(if hung {
                    RecordReason::WriterFailed
                } else {
                    RecordReason::Crash
                });
                return Err(CallFail::Gone);
            }
            g = self
                .sh
                .cv
                .wait_timeout(g, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        };
        drop(g);
        match v.get("error").and_then(Value::as_str) {
            Some(e) => Err(CallFail::Refused(e.to_string())),
            None => Ok(v),
        }
    }

    /// Close stdin (the helper finalizes and exits by itself) and reap it; kill after the grace period.
    fn end(&mut self) {
        self.stdin = None;
        let end = Instant::now() + self.exit_grace;
        loop {
            match self.child.try_wait() {
                Ok(Some(_)) => return,
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(10)),
                _ => {
                    let _ = self.child.kill();
                    let _ = self.child.wait();
                    return;
                }
            }
        }
    }

    fn outcome_from(&self, t: Term) -> RecordOutcome {
        RecordOutcome {
            id: self.id.clone(),
            state: t.state,
            reason: t.reason,
            duration_ms: t.duration_ms,
            // The host owns the directory layout: the path is computed here, never taken from the helper.
            dir: if t.state == RecordState::Done {
                self.fin.clone()
            } else {
                self.partial.clone()
            },
        }
    }
}

impl Drop for Active {
    fn drop(&mut self) {
        // A provider dropped mid-recording closes stdin first so the helper can finalize; then it is reaped.
        self.end();
    }
}

/// REAL recorder process, SYNTHETIC sources in this slice (see the module docs).
pub struct HelperRecorder {
    path: PathBuf,
    source: &'static str,
    timeouts: Timeouts,
    active: Option<Active>,
}

impl HelperRecorder {
    pub fn new(path: impl Into<PathBuf>) -> Self {
        Self {
            path: path.into(),
            source: "synthetic",
            timeouts: Timeouts::default(),
            active: None,
        }
    }

    pub fn with_timeouts(mut self, t: Timeouts) -> Self {
        self.timeouts = t;
        self
    }

    /// Helper source name (`synthetic`; `screen`/`window` are refused by the helper until slice R5).
    pub fn with_source(mut self, source: &'static str) -> Self {
        self.source = source;
        self
    }

    fn mine(&mut self, h: &RecorderHandle) -> Option<&mut Active> {
        self.active.as_mut().filter(|a| a.id == h.id)
    }
}

fn wrong(state: RecordState, event: &'static str) -> RecordError {
    RecordError::WrongState { state, event }
}

fn refusal(code: &str, state: RecordState, event: &'static str) -> RecordError {
    match code {
        "outsideTarget" => RecordError::OutsideTarget,
        "noVirtualPointer" => RecordError::NotVirtual,
        "wrongState" => wrong(state, event),
        "unsupportedSource" => RecordError::Unsupported,
        "pathRefused" => RecordError::InsecureDir("pathRefused"),
        // The helper never prompts: a missing OS grant is the user's to give.
        "screenRecordingNotGranted" => RecordError::ConsentNeeded("screenRecordingNotGranted"),
        "microphoneNotGranted" => RecordError::ConsentNeeded("microphoneNotGranted"),
        _ => RecordError::SourceFailed,
    }
}

impl RecorderProvider for HelperRecorder {
    fn start(&mut self, spec: RecordSpec) -> Result<RecorderHandle, RecordError> {
        if let Some(a) = self.active.as_mut() {
            let st = a.state();
            if !st.is_terminal() {
                return Err(wrong(st, "start"));
            }
        }
        self.active = None; // reaps a finished helper
        let dir = spec
            .output_dir
            .to_str()
            .ok_or(RecordError::InsecureDir("notUtf8"))?
            .to_string();
        let id = match spec.recording_id.clone() {
            Some(id) => id,
            None => random_id()?,
        };
        let mut a = Active::spawn(
            &self.path,
            self.source,
            &spec.output_dir,
            &id,
            self.timeouts.exit_grace,
        )?;
        let mut body = json!({"spec": {
            "recordingId": id, "dir": dir, "video": spec.video, "systemAudio": spec.system_audio,
            "mic": spec.mic, "maxDurationS": spec.limits.max_duration_s, "maxBytes": spec.limits.max_bytes}});
        if spec.video && !spec.target_id.is_empty() {
            // The host approved this target already; the helper only checks that the native id exists.
            let id_v = spec
                .target_id
                .parse::<u64>()
                .map_or_else(|_| json!(spec.target_id), |n| json!(n));
            body["spec"]["target"] = json!({"kind": spec.target_kind, "id": id_v});
        }
        if spec.cursor != CursorMode::Embedded {
            body["spec"]["cursor"] = json!(spec.cursor.as_str());
        }
        if spec.pointer == PointerSource::Virtual {
            body["spec"]["pointer"] = json!(spec.pointer.as_str());
        }
        match a.call("start", body, self.timeouts.start) {
            Ok(v) => {
                // The helper's own event normally got here first; the reply carries the same state as a fallback.
                if let Some(st) = v
                    .get("state")
                    .and_then(Value::as_str)
                    .and_then(parse_state)
                    .filter(|s| !s.is_terminal())
                {
                    let mut g = lock(&a.sh.m);
                    if g.state == RecordState::Starting {
                        g.state = st;
                    }
                }
                let h = RecorderHandle {
                    id,
                    partial_dir: a.partial.clone(),
                };
                self.active = Some(a);
                Ok(h)
            }
            Err(CallFail::Gone) => Err(RecordError::SourceFailed),
            Err(CallFail::Refused(code)) => {
                a.end();
                Err(refusal(&code, RecordState::Idle, "start"))
            }
        }
    }

    fn pause(&mut self, h: &RecorderHandle) -> Result<(), RecordError> {
        let t = self.timeouts.reply;
        let a = self.mine(h).ok_or(wrong(RecordState::Idle, "pause"))?;
        let st = a.state();
        if st != RecordState::Recording {
            return Err(wrong(st, "pause"));
        }
        a.call("pause", json!({}), t)
            .map(|_| ())
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "pause"),
            })
    }

    fn resume(&mut self, h: &RecorderHandle) -> Result<(), RecordError> {
        let t = self.timeouts.reply;
        let a = self.mine(h).ok_or(wrong(RecordState::Idle, "resume"))?;
        let st = a.state();
        if st != RecordState::Paused {
            return Err(wrong(st, "resume"));
        }
        a.call("resume", json!({}), t)
            .map(|_| ())
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "resume"),
            })
    }

    fn stop(&mut self, h: &RecorderHandle) -> Result<RecordOutcome, RecordError> {
        let t = self.timeouts.finalize;
        let a = self.mine(h).ok_or(wrong(RecordState::Idle, "stop"))?;
        if let Some(o) = &a.outcome {
            return Ok(o.clone());
        }
        a.refresh();
        // Already ended on its own (helper-side limit, crash): no command needed.
        let ended = lock(&a.sh.m).term;
        let term = match ended {
            Some(t) => t,
            None => match a.call("stop", json!({}), t) {
                Ok(v) => Term {
                    state: v
                        .get("state")
                        .and_then(Value::as_str)
                        .and_then(parse_state)
                        .filter(|s| s.is_terminal())
                        .unwrap_or(RecordState::Failed),
                    reason: v
                        .get("reason")
                        .and_then(Value::as_str)
                        .and_then(parse_reason),
                    duration_ms: v.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
                },
                Err(CallFail::Gone) => {
                    // Killed by `call`: the partial is what is left. Cache so a retry sees the same end.
                    let t = lock(&a.sh.m).term.unwrap_or(Term {
                        state: RecordState::Failed,
                        reason: Some(RecordReason::WriterFailed),
                        duration_ms: 0,
                    });
                    a.outcome = Some(a.outcome_from(t));
                    return Err(RecordError::FinalizeFailed);
                }
                Err(CallFail::Refused(c)) => return Err(refusal(&c, a.state(), "stop")),
            },
        };
        let o = a.outcome_from(term);
        a.outcome = Some(o.clone());
        a.end();
        Ok(o)
    }

    fn state(&mut self, h: &RecorderHandle) -> RecordState {
        match self.mine(h) {
            Some(a) => a.state(),
            None => RecordState::Idle,
        }
    }

    fn virtual_pointer(
        &mut self,
        h: &RecorderHandle,
        va: &VirtualPointerAction,
    ) -> Result<u32, RecordError> {
        let t = self.timeouts.reply;
        let a = self.mine(h).ok_or(wrong(RecordState::Idle, "pointer"))?;
        let st = a.state();
        if !matches!(st, RecordState::Recording | RecordState::Paused) {
            return Err(wrong(st, "pointer"));
        }
        a.call("pointer", va.to_json(), t)
            .map(|v| v.get("written").and_then(Value::as_u64).unwrap_or(0) as u32)
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "pointer"),
            })
    }
}

struct WorkerJobStatus {
    state: RecordState,
    term: Option<Term>,
    last_seq: u64,
}

struct WorkerConn {
    child: Mutex<Option<Child>>,
    stdin: Mutex<Option<ChildStdin>>,
    replies: Arc<(Mutex<HashMap<u64, Value>>, Condvar)>,
    jobs: Arc<Mutex<HashMap<String, WorkerJobStatus>>>,
    dead: Arc<std::sync::atomic::AtomicBool>,
    next_cmd: AtomicU64,
    dir: PathBuf,
    timeouts: Timeouts,
}

impl WorkerConn {
    fn launch(
        path: &Path,
        dir: &Path,
        source: &str,
        timeouts: Timeouts,
    ) -> Result<Arc<Self>, RecordError> {
        let mut attempt = 0;
        let mut child = loop {
            match Command::new(path)
                .args(["--worker-v2", "--source", source, "--recordings-dir"])
                .arg(dir)
                .stdin(Stdio::piped())
                .stdout(Stdio::piped())
                .stderr(Stdio::inherit())
                .spawn()
            {
                Ok(c) => break c,
                Err(e) if e.kind() == std::io::ErrorKind::ExecutableFileBusy && attempt < 20 => {
                    attempt += 1;
                    std::thread::sleep(Duration::from_millis(25));
                }
                Err(_) => return Err(RecordError::SourceFailed),
            }
        };
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            let _ = child.kill();
            let _ = child.wait();
            return Err(RecordError::SourceFailed);
        };
        let replies = Arc::new((Mutex::new(HashMap::new()), Condvar::new()));
        let jobs: Arc<Mutex<HashMap<String, WorkerJobStatus>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let dead = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let (r2, j2, d2) = (replies.clone(), jobs.clone(), dead.clone());
        std::thread::spawn(move || Self::reader_loop(stdout, r2, j2, d2));

        let conn = Arc::new(Self {
            child: Mutex::new(Some(child)),
            stdin: Mutex::new(Some(stdin)),
            replies,
            jobs,
            dead,
            next_cmd: AtomicU64::new(1),
            dir: dir.to_path_buf(),
            timeouts,
        });
        let hello = conn
            .send_rpc("hello", json!({}), timeouts.reply)
            .map_err(|_| RecordError::Unsupported)?;
        let ok_v2 = hello
            .get("capabilities")
            .and_then(Value::as_array)
            .is_some_and(|a| a.iter().any(|x| x.as_str() == Some("record.worker.v2")));
        if !ok_v2 {
            conn.kill_now();
            return Err(RecordError::Unsupported);
        }
        Ok(conn)
    }

    fn reader_loop(
        stdout: std::process::ChildStdout,
        replies: Arc<(Mutex<HashMap<u64, Value>>, Condvar)>,
        jobs: Arc<Mutex<HashMap<String, WorkerJobStatus>>>,
        dead: Arc<std::sync::atomic::AtomicBool>,
    ) {
        let mut br = BufReader::new(stdout);
        let mut line = String::new();
        loop {
            line.clear();
            match br.by_ref().take(MAX_LINE as u64).read_line(&mut line) {
                Ok(0) | Err(_) => break,
                Ok(_) => {}
            }
            if !line.ends_with('\n') {
                break;
            }
            let Ok(v) = serde_json::from_str::<Value>(line.trim()) else {
                break;
            };
            if v.get("event").and_then(Value::as_str) == Some("state") {
                if let Some(rid) = v.get("recordingId").and_then(Value::as_str)
                    && let Some(st) = v.get("state").and_then(Value::as_str).and_then(parse_state)
                {
                    let seq = v.get("seq").and_then(Value::as_u64).unwrap_or(0);
                    let mut jm = lock(&jobs);
                    if let Some(entry) = jm.get_mut(rid)
                        && !entry.state.is_terminal()
                        && seq >= entry.last_seq
                    {
                        entry.last_seq = seq;
                        entry.state = st;
                        if st.is_terminal() {
                            entry.term = Some(Term {
                                state: st,
                                reason: v
                                    .get("reason")
                                    .and_then(Value::as_str)
                                    .and_then(parse_reason),
                                duration_ms: v
                                    .get("durationMs")
                                    .and_then(Value::as_u64)
                                    .unwrap_or(0),
                            });
                        }
                    }
                }
                continue;
            }
            if let Some(id) = v.get("id").and_then(Value::as_u64) {
                let (m, cv) = &*replies;
                let mut g = lock(m);
                if g.len() < 128 {
                    g.insert(id, v);
                }
                cv.notify_all();
            }
        }
        dead.store(true, Ordering::SeqCst);
        {
            let mut jm = lock(&jobs);
            for entry in jm.values_mut() {
                if !entry.state.is_terminal() {
                    entry.state = RecordState::Failed;
                    entry.term.get_or_insert(Term {
                        state: RecordState::Failed,
                        reason: Some(RecordReason::Crash),
                        duration_ms: 0,
                    });
                }
            }
        }
        replies.1.notify_all();
    }

    fn kill_now(&self) {
        *lock(&self.stdin) = None;
        if let Some(mut c) = lock(&self.child).take() {
            let _ = c.kill();
            let _ = c.wait();
        }
        self.dead.store(true, Ordering::SeqCst);
        self.replies.1.notify_all();
    }

    fn send_rpc(&self, cmd: &str, mut body: Value, timeout: Duration) -> Result<Value, CallFail> {
        if self.dead.load(Ordering::SeqCst) {
            return Err(CallFail::Gone);
        }
        let id = self.next_cmd.fetch_add(1, Ordering::Relaxed);
        body["id"] = json!(id);
        body["cmd"] = json!(cmd);
        let mut line = serde_json::to_vec(&body).unwrap_or_default();
        line.push(b'\n');
        // Hold write lock ONLY to write one complete command line; never across reply waits!
        let sent = {
            let mut s = lock(&self.stdin);
            s.as_mut()
                .is_some_and(|w| w.write_all(&line).is_ok() && w.flush().is_ok())
        };
        if !sent {
            self.kill_now();
            return Err(CallFail::Gone);
        }
        let deadline = Instant::now() + timeout;
        let (m, cv) = &*self.replies;
        let mut g = lock(m);
        let v = loop {
            if let Some(v) = g.remove(&id) {
                break v;
            }
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() || self.dead.load(Ordering::SeqCst) {
                return Err(CallFail::Gone);
            }
            g = cv
                .wait_timeout(g, left)
                .unwrap_or_else(|p| p.into_inner())
                .0;
        };
        drop(g);
        match v.get("error").and_then(Value::as_str) {
            Some(e) => Err(CallFail::Refused(e.to_string())),
            None => Ok(v),
        }
    }
}

impl Drop for WorkerConn {
    fn drop(&mut self) {
        self.kill_now();
    }
}

struct WorkerJobHandle {
    conn: Arc<WorkerConn>,
    id: String,
    partial: PathBuf,
    fin: PathBuf,
    outcome: Mutex<Option<RecordOutcome>>,
}

impl WorkerJobHandle {
    fn outcome_from(&self, t: Term) -> RecordOutcome {
        RecordOutcome {
            id: self.id.clone(),
            state: t.state,
            reason: t.reason,
            duration_ms: t.duration_ms,
            dir: if t.state == RecordState::Done {
                self.fin.clone()
            } else {
                self.partial.clone()
            },
        }
    }
}

impl RecordJobHandle for WorkerJobHandle {
    fn pause(&self) -> Result<(), RecordError> {
        let st = self.state();
        if st != RecordState::Recording {
            return Err(wrong(st, "pause"));
        }
        self.conn
            .send_rpc(
                "pause",
                json!({"recordingId": self.id}),
                self.conn.timeouts.reply,
            )
            .map(|_| ())
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "pause"),
            })
    }

    fn resume(&self) -> Result<(), RecordError> {
        let st = self.state();
        if st != RecordState::Paused {
            return Err(wrong(st, "resume"));
        }
        self.conn
            .send_rpc(
                "resume",
                json!({"recordingId": self.id}),
                self.conn.timeouts.reply,
            )
            .map(|_| ())
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "resume"),
            })
    }

    fn stop(&self) -> Result<RecordOutcome, RecordError> {
        if let Some(o) = &*lock(&self.outcome) {
            return Ok(o.clone());
        }
        let ended = {
            let jm = lock(&self.conn.jobs);
            jm.get(&self.id).and_then(|e| e.term)
        };
        let term = match ended {
            Some(t) => t,
            None => match self.conn.send_rpc(
                "stop",
                json!({"recordingId": self.id}),
                self.conn.timeouts.finalize,
            ) {
                Ok(v) => Term {
                    state: v
                        .get("state")
                        .and_then(Value::as_str)
                        .and_then(parse_state)
                        .filter(|s| s.is_terminal())
                        .unwrap_or(RecordState::Failed),
                    reason: v
                        .get("reason")
                        .and_then(Value::as_str)
                        .and_then(parse_reason),
                    duration_ms: v.get("durationMs").and_then(Value::as_u64).unwrap_or(0),
                },
                Err(CallFail::Gone) => {
                    let t = lock(&self.conn.jobs)
                        .get(&self.id)
                        .and_then(|e| e.term)
                        .unwrap_or(Term {
                            state: RecordState::Failed,
                            reason: Some(RecordReason::Crash),
                            duration_ms: 0,
                        });
                    let o = self.outcome_from(t);
                    *lock(&self.outcome) = Some(o.clone());
                    return Err(RecordError::FinalizeFailed);
                }
                Err(CallFail::Refused(c)) => return Err(refusal(&c, self.state(), "stop")),
            },
        };
        let o = self.outcome_from(term);
        {
            let mut jm = lock(&self.conn.jobs);
            if let Some(entry) = jm.get_mut(&self.id) {
                entry.state = o.state;
                entry.term = Some(term);
            }
        }
        *lock(&self.outcome) = Some(o.clone());
        Ok(o)
    }

    fn state(&self) -> RecordState {
        let jm = lock(&self.conn.jobs);
        jm.get(&self.id)
            .map(|e| e.term.map(|t| t.state).unwrap_or(e.state))
            .unwrap_or(RecordState::Idle)
    }

    fn virtual_pointer(&self, va: &VirtualPointerAction) -> Result<u32, RecordError> {
        let st = self.state();
        if !matches!(st, RecordState::Recording | RecordState::Paused) {
            return Err(wrong(st, "pointer"));
        }
        let mut body = va.to_json();
        body["recordingId"] = json!(self.id);
        self.conn
            .send_rpc("pointer", body, self.conn.timeouts.reply)
            .map(|v| v.get("written").and_then(Value::as_u64).unwrap_or(0) as u32)
            .map_err(|e| match e {
                CallFail::Gone => RecordError::SourceFailed,
                CallFail::Refused(c) => refusal(&c, st, "pointer"),
            })
    }
}

/// Reusable multi-job `monio-record-helper --worker-v2` backend (R3-R5).
/// One worker process handles concurrent recordings sharing `SourcePool`; never spawns until `begin`.
pub struct WorkerRecordBackend {
    path: PathBuf,
    source: String,
    max_concurrent: u32,
    timeouts: Timeouts,
    conn: Mutex<Option<Arc<WorkerConn>>>,
}

impl WorkerRecordBackend {
    pub fn new(path: impl Into<PathBuf>, max_concurrent: u32) -> Self {
        Self {
            path: path.into(),
            source: "auto".into(),
            max_concurrent: max_concurrent.max(1),
            timeouts: Timeouts::default(),
            conn: Mutex::new(None),
        }
    }

    pub fn with_source(mut self, source: impl Into<String>) -> Self {
        self.source = source.into();
        self
    }

    pub fn with_timeouts(mut self, t: Timeouts) -> Self {
        self.timeouts = t;
        self
    }

    fn ensure_worker(&self, dir: &Path) -> Result<Arc<WorkerConn>, RecordError> {
        let mut g = lock(&self.conn);
        if let Some(existing) = g.as_ref()
            && !existing.dead.load(Ordering::SeqCst)
            && existing.dir == dir
        {
            return Ok(existing.clone());
        }
        // Only spawn a fresh reusable worker when none is alive or after crash.
        let src_flag = match self.source.as_str() {
            "synthetic" => "synthetic",
            "screen" => "screen",
            _ => "window",
        };
        let fresh = WorkerConn::launch(&self.path, dir, src_flag, self.timeouts)?;
        *g = Some(fresh.clone());
        Ok(fresh)
    }
}

impl ConcurrentRecordBackend for WorkerRecordBackend {
    fn max_concurrency(&self) -> u32 {
        self.max_concurrent
    }

    fn begin(
        &self,
        spec: RecordSpec,
    ) -> Result<(String, PathBuf, Arc<dyn RecordJobHandle>), RecordError> {
        let dir = spec
            .output_dir
            .to_str()
            .ok_or(RecordError::InsecureDir("notUtf8"))?
            .to_string();
        let id = match spec.recording_id.clone() {
            Some(id) => id,
            None => random_id()?,
        };
        let conn = self.ensure_worker(&spec.output_dir)?;
        {
            let mut jm = lock(&conn.jobs);
            jm.insert(
                id.clone(),
                WorkerJobStatus {
                    state: RecordState::Starting,
                    term: None,
                    last_seq: 0,
                },
            );
        }
        let job_source = if self.source == "synthetic" {
            "synthetic"
        } else if !spec.video {
            "window" // SCK/mic audio source in v2 worker ignores video target when video==false
        } else if spec.target_kind == "display" {
            "screen"
        } else {
            "window"
        };
        let mut body = json!({
            "recordingId": id,
            "spec": {
                "recordingId": id,
                "dir": dir,
                "source": job_source,
                "video": spec.video,
                "systemAudio": spec.system_audio,
                "mic": spec.mic,
                "maxDurationS": spec.limits.max_duration_s,
                "maxBytes": spec.limits.max_bytes
            }
        });
        if spec.video && !spec.target_id.is_empty() {
            let id_v = spec
                .target_id
                .parse::<u64>()
                .map_or_else(|_| json!(spec.target_id), |n| json!(n));
            body["spec"]["target"] = json!({"kind": spec.target_kind, "id": id_v});
        }
        if spec.cursor != CursorMode::Embedded {
            body["spec"]["cursor"] = json!(spec.cursor.as_str());
        }
        if spec.pointer == PointerSource::Virtual {
            body["spec"]["pointer"] = json!(spec.pointer.as_str());
        }
        match conn.send_rpc("start", body, conn.timeouts.start) {
            Ok(v) => {
                if let Some(st) = v
                    .get("state")
                    .and_then(Value::as_str)
                    .and_then(parse_state)
                    .filter(|s| !s.is_terminal())
                {
                    let mut jm = lock(&conn.jobs);
                    if let Some(e) = jm.get_mut(&id)
                        && e.state == RecordState::Starting
                    {
                        e.state = st;
                    }
                }
                let partial = partial_dir(&spec.output_dir, &id);
                let fin = final_dir(&spec.output_dir, &id);
                let handle: Arc<dyn RecordJobHandle> = Arc::new(WorkerJobHandle {
                    conn,
                    id: id.clone(),
                    partial: partial.clone(),
                    fin,
                    outcome: Mutex::new(None),
                });
                Ok((id, partial, handle))
            }
            Err(CallFail::Gone) => {
                lock(&conn.jobs).remove(&id);
                Err(RecordError::SourceFailed)
            }
            Err(CallFail::Refused(code)) => {
                lock(&conn.jobs).remove(&id);
                Err(refusal(&code, RecordState::Idle, "start"))
            }
        }
    }
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    mod unix_tests {
        use super::super::*;
        use monio_native_core::record::RecordLimits;
        use std::os::unix::fs::PermissionsExt;

        fn tmp(tag: &str) -> PathBuf {
            static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
            let n = N.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let d = PathBuf::from(std::env::var("TMPDIR").unwrap_or_else(|_| "/tmp".into()))
                .join(format!("rh-{}-{n}-{tag}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            std::fs::create_dir_all(&d).unwrap();
            d
        }

        /// A fake helper: `$$` goes to `pid`, then `body`. Returns (script path, pid file).
        fn script(dir: &Path, body: &str) -> (PathBuf, PathBuf) {
            let (p, pid) = (dir.join("helper.sh"), dir.join("pid"));
            std::fs::write(
                &p,
                format!("#!/bin/sh\necho $$ > '{}'\n{body}\n", pid.display()),
            )
            .unwrap();
            std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
            (p, pid)
        }

        fn alive(pid_file: &Path) -> bool {
            let pid: i32 = std::fs::read_to_string(pid_file)
                .unwrap()
                .trim()
                .parse()
                .unwrap();
            // SAFETY: signal 0 only checks existence.
            unsafe { libc::kill(pid, 0) == 0 }
        }

        fn quick() -> Timeouts {
            Timeouts {
                // Generous enough for a loaded CI/dev machine; the hang tests only need them to be finite.
                start: Duration::from_millis(2000),
                reply: Duration::from_millis(2000),
                finalize: Duration::from_millis(2000),
                exit_grace: Duration::from_millis(1000),
            }
        }

        fn spec(dir: &Path) -> RecordSpec {
            RecordSpec {
                recording_id: None,
                target_id: String::new(),
                target_kind: String::new(),
                video: true,
                system_audio: false,
                mic: false,
                cursor: CursorMode::Embedded,
                pointer: PointerSource::Sampled,
                limits: RecordLimits::default(),
                output_dir: dir.to_path_buf(),
            }
        }

        #[test]
        fn start_carries_the_approved_target_kind_and_id() {
            let d = tmp("tgt");
            let got = d.join("start.json");
            let (p, _) = script(
                &d,
                &format!(
                    r#"read l; printf '%s' "$l" > '{}'; echo '{{"id":1,"ok":true,"state":"recording"}}'
read l"#,
                    got.display()
                ),
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let mut sp = spec(&d);
            sp.target_id = "4242".into();
            sp.target_kind = "display".into();
            r.start(sp).unwrap();
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&got).unwrap()).unwrap();
            assert_eq!(v["cmd"], "start");
            assert_eq!(v["spec"]["target"]["kind"], "display", "{v}");
            assert_eq!(v["spec"]["target"]["id"], 4242, "{v}");
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn start_sends_cursor_only_when_not_embedded() {
            let modes = [
                (CursorMode::Embedded, None),
                (CursorMode::Separate, Some("separate")),
                (CursorMode::Both, Some("both")),
            ];
            // Legacy one-shot helper path.
            for (mode, want) in modes {
                let d = tmp(&format!("cur-legacy-{mode:?}"));
                let got = d.join("start.json");
                let (p, _) = script(
                    &d,
                    &format!(
                        r#"read l; printf '%s' "$l" > '{}'; echo '{{"id":1,"ok":true,"state":"recording"}}'
read l"#,
                        got.display()
                    ),
                );
                let mut r = HelperRecorder::new(p).with_timeouts(quick());
                let mut sp = spec(&d);
                sp.cursor = mode;
                let _h = r.start(sp).unwrap();
                let v: Value =
                    serde_json::from_str(&std::fs::read_to_string(&got).unwrap()).unwrap();
                assert_eq!(v["cmd"], "start");
                match want {
                    None => assert!(
                        v["spec"].get("cursor").is_none(),
                        "embedded must not send cursor: {v}"
                    ),
                    Some(w) => assert_eq!(v["spec"]["cursor"], w, "{v}"),
                }
                let _ = std::fs::remove_dir_all(d);
            }
            // Concurrent worker path (`--worker-v2`).
            for (mode, want) in modes {
                let d = tmp(&format!("cur-worker-{mode:?}"));
                let got = d.join("start.json");
                let (p, _) = script(
                    &d,
                    &format!(
                        r#"read l; echo '{{"id":1,"ok":true,"capabilities":["record.worker.v2"]}}'
read l; printf '%s' "$l" > '{}'; echo '{{"id":2,"ok":true,"state":"recording"}}'
read l; echo '{{"id":3,"ok":true,"state":"done","reason":"requested","durationMs":10}}'
read l"#,
                        got.display()
                    ),
                );
                let backend = WorkerRecordBackend::new(p, 1);
                let mut sp = spec(&d);
                sp.cursor = mode;
                let (_id, _partial, h) = backend.begin(sp).unwrap();
                let v: Value =
                    serde_json::from_str(&std::fs::read_to_string(&got).unwrap()).unwrap();
                assert_eq!(v["cmd"], "start");
                match want {
                    None => assert!(
                        v["spec"].get("cursor").is_none(),
                        "embedded must not send cursor: {v}"
                    ),
                    Some(w) => assert_eq!(v["spec"]["cursor"], w, "{v}"),
                }
                let o = h.stop().unwrap();
                assert_eq!(o.state, RecordState::Done);
                let _ = std::fs::remove_dir_all(d);
            }
        }

        #[test]
        fn mic_only_start_sends_no_target() {
            let d = tmp("notgt");
            let got = d.join("start.json");
            let (p, _) = script(
                &d,
                &format!(
                    r#"read l; printf '%s' "$l" > '{}'; echo '{{"id":1,"ok":true,"state":"recording"}}'
read l"#,
                    got.display()
                ),
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let mut sp = spec(&d);
            sp.video = false;
            sp.mic = true;
            r.start(sp).unwrap();
            let v: Value = serde_json::from_str(&std::fs::read_to_string(&got).unwrap()).unwrap();
            assert!(v["spec"].get("target").is_none(), "{v}");
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn missing_os_grants_are_consent_needed_and_leave_nothing() {
            for (code, want) in [
                ("screenRecordingNotGranted", "screenRecordingNotGranted"),
                ("microphoneNotGranted", "microphoneNotGranted"),
            ] {
                let d = tmp("consent");
                let out = d.join("rec");
                std::fs::create_dir_all(&out).unwrap();
                let (p, _) = script(
                    &d,
                    &format!(r#"read l; echo '{{"id":1,"error":"{code}","msg":"no"}}'"#),
                );
                let mut r = HelperRecorder::new(p).with_timeouts(quick());
                let e = r.start(spec(&out)).unwrap_err();
                assert_eq!(e, RecordError::ConsentNeeded(want));
                assert_eq!(e.reason(), "consentNeeded");
                assert_eq!(
                    std::fs::read_dir(&out).unwrap().count(),
                    0,
                    "no .partial/.rec"
                );
                // An unknown code stays SourceFailed.
                let (p2, _) = script(&d, r#"read l; echo '{"id":1,"error":"weird","msg":"x"}'"#);
                let mut r2 = HelperRecorder::new(p2).with_timeouts(quick());
                assert_eq!(r2.start(spec(&out)).unwrap_err(), RecordError::SourceFailed);
                let _ = std::fs::remove_dir_all(d);
            }
        }

        #[test]
        fn ids_are_random_safe_and_distinct() {
            let mut seen = std::collections::HashSet::new();
            for _ in 0..2000 {
                let id = random_id().unwrap();
                assert_eq!(id.len(), 32);
                assert!(id.bytes().all(|b| b.is_ascii_hexdigit()));
                assert!(seen.insert(id), "an id repeated");
            }
        }

        #[test]
        fn state_and_reason_names_round_trip_with_the_core_enums() {
            for s in RecordState::ALL {
                assert_eq!(parse_state(s.as_str()), Some(s), "{s:?}");
            }
            for r in [
                RecordReason::Requested,
                RecordReason::MaxDuration,
                RecordReason::MaxBytes,
                RecordReason::DiskLow,
                RecordReason::LimitReached,
                RecordReason::SessionEnded,
                RecordReason::HostExit,
                RecordReason::SourceLost,
                RecordReason::SourceFailed,
                RecordReason::WriterFailed,
                RecordReason::Crash,
            ] {
                assert_eq!(parse_reason(r.as_str()), Some(r), "{r:?}");
            }
            assert_eq!(parse_state("bogus"), None);
            assert_eq!(parse_reason("bogus"), None);
        }

        #[test]
        fn well_behaved_fake_helper_start_stop() {
            let d = tmp("ok");
            let (p, _) = script(
                &d,
                r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
read l; echo '{"id":2,"ok":true,"state":"done","reason":"requested","durationMs":1234,"dir":"/elsewhere"}'
read l"#,
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let h = r.start(spec(&d)).unwrap();
            assert_eq!(h.partial_dir, partial_dir(&d, &h.id));
            assert_eq!(r.state(&h), RecordState::Recording);
            let o = r.stop(&h).unwrap();
            assert_eq!((o.state, o.duration_ms), (RecordState::Done, 1234));
            assert_eq!(o.reason, Some(RecordReason::Requested));
            assert_eq!(
                o.dir,
                final_dir(&d, &h.id),
                "the host computes the path, not the helper"
            );
            assert_eq!(r.stop(&h).unwrap(), o, "stop is idempotent");
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn silent_helper_times_out_on_start_and_is_killed() {
            let d = tmp("silent");
            let (p, pid) = script(&d, "exec sleep 3600");
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let t = Instant::now();
            assert_eq!(r.start(spec(&d)).unwrap_err(), RecordError::SourceFailed);
            assert!(t.elapsed() < Duration::from_secs(8));
            assert!(!alive(&pid), "the hung helper must be killed");
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn helper_that_hangs_on_stop_fails_finalize_and_is_killed() {
            let d = tmp("hangstop");
            let (p, pid) = script(
                &d,
                r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
exec sleep 3600"#,
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let h = r.start(spec(&d)).unwrap();
            let t = Instant::now();
            assert_eq!(r.stop(&h).unwrap_err(), RecordError::FinalizeFailed);
            assert!(t.elapsed() < Duration::from_secs(8));
            assert!(!alive(&pid));
            assert_eq!(r.state(&h), RecordState::Failed);
            let o = r.stop(&h).unwrap();
            assert_eq!(
                (o.state, o.dir),
                (RecordState::Failed, h.partial_dir.clone())
            );
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn helper_death_mid_recording_is_failed_crash_with_the_partial() {
            let d = tmp("die");
            let (p, _) = script(
                &d,
                r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
sleep 0.2; exit 9"#,
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let h = r.start(spec(&d)).unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            while r.state(&h) != RecordState::Failed && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            assert_eq!(r.state(&h), RecordState::Failed);
            let o = r.stop(&h).unwrap();
            assert_eq!(
                (o.state, o.reason),
                (RecordState::Failed, Some(RecordReason::Crash))
            );
            assert_eq!(
                o.dir, h.partial_dir,
                "a crashed recording leaves the partial, never a .rec"
            );
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn helper_side_limit_event_ends_it_without_a_stop_command() {
            let d = tmp("limit");
            let (p, _) = script(
                &d,
                r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
echo '{"event":"state","state":"done","reason":"maxDuration","durationMs":1000,"seq":4}'
read l"#,
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let h = r.start(spec(&d)).unwrap();
            let end = Instant::now() + Duration::from_secs(3);
            while r.state(&h) != RecordState::Done && Instant::now() < end {
                std::thread::sleep(Duration::from_millis(20));
            }
            let o = r.stop(&h).unwrap();
            assert_eq!(
                (o.state, o.reason),
                (RecordState::Done, Some(RecordReason::MaxDuration))
            );
            assert_eq!(o.dir, final_dir(&d, &h.id));
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn helper_refusals_map_to_typed_errors() {
            let d = tmp("refuse");
            for (code, want) in [
                ("unsupportedSource", RecordError::Unsupported),
                ("pathRefused", RecordError::InsecureDir("pathRefused")),
                ("badRequest", RecordError::SourceFailed),
            ] {
                let (p, _) = script(
                    &d,
                    &format!(
                        "read l; echo '{{\"id\":1,\"error\":\"{code}\",\"msg\":\"x\"}}'\nread l"
                    ),
                );
                let mut r = HelperRecorder::new(p).with_timeouts(quick());
                assert_eq!(r.start(spec(&d)).unwrap_err(), want, "{code}");
            }
            let _ = std::fs::remove_dir_all(d);
        }

        #[test]
        fn second_start_while_running_is_wrong_state_and_missing_binary_fails_closed() {
            let d = tmp("twice");
            let (p, _) = script(
                &d,
                r#"read l; echo '{"id":1,"ok":true,"state":"recording"}'
read l"#,
            );
            let mut r = HelperRecorder::new(p).with_timeouts(quick());
            let _h = r.start(spec(&d)).unwrap();
            assert!(matches!(
                r.start(spec(&d)).unwrap_err(),
                RecordError::WrongState { .. }
            ));
            let mut r2 = HelperRecorder::new(d.join("does-not-exist")).with_timeouts(quick());
            assert_eq!(r2.start(spec(&d)).unwrap_err(), RecordError::SourceFailed);
            let _ = std::fs::remove_dir_all(d);
        }
    }
}
