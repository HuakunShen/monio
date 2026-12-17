//! Group `record` in the host (design 05 sections 1-2, slice R2): authority, ownership and lifecycle of screen
//! recordings. The recorder itself is a `RecorderProvider` (core); this module decides WHO may start, pause, stop,
//! release or discard WHICH recording, and makes sure no recording outlives its owner.
//!
//! Rules enforced here (each has a test in `host/tests/record_*.rs`):
//! - Only the `record.start` RPC starts a recording: `RecorderProvider::start` has exactly one call site,
//!   `RecordHost::start_recording`, and that has exactly one caller, the `record.start` dispatch arm
//!   (test `record_one_call_site.rs` greps for it).
//! - The group is available only with a provider, a recordings directory that passes `secure_dir_check` and is
//!   locked by this host (`owner.lock`, so two hosts never record into one directory), and an indicator hook.
//! - Every recording belongs to the session that started it; other sessions get `notFound`, never a hint.
//! - Session stop, lease expiry, client disconnect and host shutdown finalize every live recording of the owner.
//! - The indicator is told about start, pause, resume, stopping and ended. A failing (panicking) indicator stops the
//!   recording (fail closed); a failing `start` indicator means nothing is started.
//! - A recording left paused is finalized once its wall time exceeds 2 x its max duration (`limitReached`).
//! - Leftover `*.partial` directories (a crashed host) are listed as recoverable and never deleted or renamed;
//!   adopting one needs an owner hook that does not exist yet (`unsupported` + reason `notSupported`).
//!
//! SIMULATED in this slice: the only provider wired by the CLI is core's `SyntheticRecorder` (placeholder bytes).
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::record::{
    Clock, IndicatorEvent, IndicatorHook, RecordError, RecordLimits, RecordOutcome, RecordReason,
    RecordSpec, RecordState, RecorderHandle, RecorderProvider, SessionLimits, SystemClock,
    emit_indicator, final_dir, list_recoverable, secure_dir_check,
};
use serde_json::{Value, json};
use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// A recorder backend shared by the host (one at a time; `RecorderProvider` methods take `&mut self`).
pub type SharedRecorder = Arc<Mutex<dyn RecorderProvider>>;

/// Host-owner configuration of the `record` group (embedder or CLI flags). No field can start a recording.
#[derive(Clone)]
pub struct RecordConfig {
    /// Directory the embedder names for recordings; must be a plain 0700 directory owned by this uid.
    pub dir: Option<PathBuf>,
    /// Owner ceilings; a session may ask lower, never higher.
    pub limits: RecordLimits,
    /// Recording indicator. Without one the group is not available (`indicatorMissing`).
    pub indicator: Option<IndicatorHook>,
    pub provider: Option<SharedRecorder>,
    /// Provider name for `host.describe`, e.g. `synthetic`.
    pub provider_name: &'static str,
    pub simulated: bool,
    /// Time source for the paused wall-time limit. Tests inject a `FakeClock`; production keeps `SystemClock`.
    pub clock: Arc<dyn Clock>,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            dir: None,
            limits: RecordLimits::default(),
            indicator: None,
            provider: None,
            provider_name: "none",
            simulated: false,
            clock: Arc::new(SystemClock),
        }
    }
}

/// What the dispatcher knows about the calling session.
pub(crate) struct Caller<'a> {
    pub session: &'a str,
    pub caps: &'a HashSet<String>,
    pub writable: &'a AtomicBool,
}

struct Rec {
    id: String,
    /// Session id that started it. When that session is forgotten the entry moves to the leftovers.
    owner: String,
    handle: RecorderHandle,
    state: RecordState,
    reason: Option<&'static str>,
    seq: u64,
    started_ms: u64,
    paused_since: Option<u64>,
    limits: RecordLimits,
    outcome: Option<RecordOutcome>,
}

/// A directory this host did not create in this run (crash leftover) or whose owner session is gone.
struct Leftover {
    id: String,
    kind: &'static str,
    state: &'static str,
}

#[derive(Default)]
struct Table {
    recs: Vec<Rec>,
    leftovers: Vec<Leftover>,
}

pub(crate) struct RecordHost {
    cfg: RecordConfig,
    /// `(deniedReason, detail)` when the group cannot be served.
    unavailable: Option<(&'static str, String)>,
    dir: PathBuf,
    /// The directory `flock`; dropped at host shutdown (threads may outlive `RunningHost` briefly, the lock may not).
    dir_lock: Mutex<Option<std::fs::File>>,
    /// Set at host shutdown: no new recording starts afterwards.
    closed: AtomicBool,
    table: Mutex<Table>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    // A panic elsewhere must not stop the lifecycle paths from finalizing recordings.
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn err(code: ErrorCode, stage: &str, reason: &str, msg: &str) -> RpcError {
    RpcError::new(code, stage, msg).reason(reason)
}

/// `RecordError` -> `RpcError` by its typed code/reason (never by message text).
fn rpc(e: &RecordError, stage: &str) -> RpcError {
    let code = match e.code() {
        "conflict" => ErrorCode::Conflict,
        "badRequest" => ErrorCode::BadRequest,
        "unsupported" => ErrorCode::Unsupported,
        "consentNeeded" => ErrorCode::ConsentNeeded,
        _ => ErrorCode::Internal,
    };
    RpcError::new(code, stage, format!("recorder refused: {e}")).reason(e.reason())
}

fn not_found(stage: &str) -> RpcError {
    // Same answer for "unknown" and "another session's": never reveal other sessions' recordings.
    err(
        ErrorCode::NotFound,
        stage,
        "unknownRecording",
        "no such recording in this session",
    )
}

fn safe_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 64
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

/// Free bytes for unprivileged writers on the filesystem holding `dir`.
fn free_bytes(dir: &Path) -> Option<u64> {
    use std::os::unix::ffi::OsStrExt;
    let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
    let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
    // SAFETY: valid NUL-terminated path and a zeroed out-struct.
    if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
        return None;
    }
    #[allow(clippy::unnecessary_cast)] // field widths differ between macOS and Linux
    Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
}

/// RFC 3339 UTC timestamp without a date library.
fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
    // Howard Hinnant's civil_from_days.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!(
        "{y:04}-{m:02}-{d:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Rewrite one field of `<dir>/manifest.json` (tmp + rename). Only for directories this host owns.
fn patch_manifest(dir: &Path, key: &str, val: Value) -> std::io::Result<()> {
    let p = dir.join("manifest.json");
    let mut v: Value = serde_json::from_slice(&std::fs::read(&p)?)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
    let Some(o) = v.as_object_mut() else {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidData,
            "manifest is not an object",
        ));
    };
    o.insert(key.into(), val);
    let tmp = dir.join("manifest.json.host-tmp");
    std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default())?;
    std::fs::rename(&tmp, &p)
}

/// A plain directory (not a symlink) directly inside `parent` named `<id>.<ext>`.
fn own_child(parent: &Path, p: &Path) -> bool {
    p.parent() == Some(parent)
        && std::fs::symlink_metadata(p).is_ok_and(|m| m.file_type().is_dir())
        && p.file_name()
            .and_then(|n| n.to_str())
            .and_then(|n| n.rsplit_once('.'))
            .is_some_and(|(id, ext)| safe_id(id) && (ext == "rec" || ext == "partial"))
}

impl RecordHost {
    pub(crate) fn new(cfg: Option<RecordConfig>) -> Self {
        let cfg_given = cfg.is_some();
        let cfg = cfg.unwrap_or_default();
        let dir = cfg.dir.clone().unwrap_or_default();
        let mut me = Self {
            cfg,
            unavailable: None,
            dir,
            dir_lock: Mutex::new(None),
            closed: AtomicBool::new(false),
            table: Mutex::new(Table::default()),
        };
        me.unavailable = me.check_setup(cfg_given);
        me
    }

    /// Order: provider, storage, indicator; the directory lock is taken last, only when everything else is in place.
    fn check_setup(&mut self, cfg_given: bool) -> Option<(&'static str, String)> {
        if !cfg_given || self.cfg.provider.is_none() {
            return Some((
                "backendUnavailable",
                "no recorder provider configured".into(),
            ));
        }
        if self.cfg.dir.is_none() {
            return Some((
                "storageUnavailable",
                "no recordings directory (--recordings-dir)".into(),
            ));
        }
        if !self.dir.is_absolute() {
            return Some((
                "storageUnavailable",
                "recordings directory must be absolute".into(),
            ));
        }
        if !self.dir.exists() {
            use std::os::unix::fs::DirBuilderExt;
            // Created private; an EXISTING directory is never re-moded (an insecure one is refused instead).
            if std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.dir)
                .is_err()
            {
                return Some((
                    "storageUnavailable",
                    "cannot create the recordings directory".into(),
                ));
            }
        }
        if let Err(e) = secure_dir_check(&self.dir) {
            let why = match e {
                RecordError::InsecureDir(w) => w,
                _ => "unreadable",
            };
            return Some((
                "storageUnavailable",
                format!("recordings directory is not private: {why}"),
            ));
        }
        if self.cfg.indicator.is_none() {
            return Some((
                "indicatorMissing",
                "no recording indicator installed".into(),
            ));
        }
        match self.take_dir_lock() {
            Ok(f) => *lock(&self.dir_lock) = Some(f),
            Err(()) => {
                return Some((
                    "storageUnavailable",
                    "recordings directory is in use by another host (owner.lock)".into(),
                ));
            }
        }
        // We hold the directory lock, so every *.partial here is a leftover of a dead host: list, never touch.
        let mut t = lock(&self.table);
        for p in list_recoverable(&self.dir).unwrap_or_default() {
            if let Some(id) = p
                .file_stem()
                .and_then(|s| s.to_str())
                .filter(|s| safe_id(s))
            {
                t.leftovers.push(Leftover {
                    id: id.into(),
                    kind: "recoverable",
                    state: "partial",
                });
            }
        }
        None
    }

    /// One exclusive `flock` per recordings directory, held for the host's lifetime (released by the kernel on
    /// any exit, including SIGKILL, so the next host can list the leftovers).
    fn take_dir_lock(&self) -> Result<std::fs::File, ()> {
        use std::os::fd::AsRawFd;
        use std::os::unix::fs::OpenOptionsExt;
        let f = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(self.dir.join("owner.lock"))
            .map_err(|_| ())?;
        // SAFETY: valid fd owned by `f`.
        if unsafe { libc::flock(f.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(());
        }
        Ok(f)
    }

    pub(crate) fn available(&self) -> bool {
        self.unavailable.is_none()
    }

    /// `deniedReasons` value for `screen.record` when the group is compiled in but not available.
    pub(crate) fn denied_reason(&self) -> &'static str {
        self.unavailable.as_ref().map(|u| u.0).unwrap_or("policy")
    }

    pub(crate) fn describe(&self, v: &mut Value) {
        v["provider"] = json!(self.cfg.provider_name);
        v["simulated"] = json!(self.cfg.simulated);
        v["indicator"] = json!(self.cfg.indicator.is_some());
        v["adoptPartial"] = json!("notSupported");
        if let Some((r, d)) = &self.unavailable {
            v["reason"] = json!(r);
            v["detail"] = json!(d);
        }
    }

    fn provider(&self) -> Result<&SharedRecorder, RpcError> {
        self.cfg.provider.as_ref().ok_or_else(|| {
            err(
                ErrorCode::Unsupported,
                "record",
                "backendUnavailable",
                "no recorder provider",
            )
        })
    }

    fn indicate(&self, r: &mut Rec, ev: IndicatorEvent) -> Result<(), RecordError> {
        r.seq += 1;
        match &self.cfg.indicator {
            Some(h) => emit_indicator(h, ev),
            None => Err(RecordError::IndicatorFailed),
        }
    }

    fn is_live(s: RecordState) -> bool {
        !s.is_terminal() && s != RecordState::Idle
    }

    /// Move a live recording to done/failed. `why` is the host's reason; a provider reason other than `requested`
    /// (e.g. its own limit) wins. Never fails: errors end the recording `failed`.
    fn finalize(&self, r: &mut Rec, why: &'static str) {
        if !Self::is_live(r.state) {
            return;
        }
        let _ = self.indicate(r, IndicatorEvent::Stopping);
        r.state = RecordState::Finalizing;
        let out = match self.cfg.provider.as_ref() {
            Some(p) => lock(p).stop(&r.handle),
            None => Err(RecordError::Unsupported),
        };
        self.settle(r, out, why);
        let _ = self.indicate(r, IndicatorEvent::Ended);
    }

    fn settle(&self, r: &mut Rec, out: Result<RecordOutcome, RecordError>, why: &'static str) {
        r.paused_since = None;
        match out {
            Ok(o) => {
                r.state = o.state;
                let provider_reason = o.reason.filter(|x| *x != RecordReason::Requested);
                r.reason = Some(provider_reason.map(|x| x.as_str()).unwrap_or(why));
                if provider_reason.is_none() && why != "requested" && o.state == RecordState::Done {
                    // The provider only knows "stop"; record the host's reason in the finished manifest.
                    let _ = patch_manifest(&o.dir, "reason", json!(why));
                }
                r.outcome = Some(o);
            }
            Err(e) => {
                r.state = RecordState::Failed;
                r.reason = Some(match e {
                    RecordError::FinalizeFailed => "finalizeFailed",
                    _ => "writerFailed",
                });
            }
        }
    }

    /// Provider-side ends (limits) and the paused wall-time limit. Called before every record call and by the
    /// host's reaper thread.
    fn tick_locked(&self, t: &mut Table) {
        let now = self.cfg.clock.now_ms();
        for r in t.recs.iter_mut().filter(|r| Self::is_live(r.state)) {
            let st = match self.cfg.provider.as_ref() {
                Some(p) => lock(p).state(&r.handle),
                None => RecordState::Failed,
            };
            if st.is_terminal() || st == RecordState::Idle {
                // The provider ended it on its own (e.g. its media-time limit): collect the outcome.
                let out = match self.cfg.provider.as_ref() {
                    Some(p) => lock(p).stop(&r.handle),
                    None => Err(RecordError::Unsupported),
                };
                self.settle(r, out, "limitReached");
                let _ = self.indicate(r, IndicatorEvent::Ended);
                continue;
            }
            let wall_cap = r.limits.max_duration_s.saturating_mul(2000);
            if now.saturating_sub(r.started_ms) > wall_cap {
                // Fail-closed choice: total wall time (not one pause) over 2 x max ends it, so repeated
                // pause/resume cannot hold a source open forever either.
                self.finalize(r, "limitReached");
            }
        }
    }

    /// End of host shutdown: give the recordings directory back (a following host may use it at once).
    pub(crate) fn release_dir_lock(&self) {
        self.closed.store(true, Ordering::SeqCst);
        drop(lock(&self.dir_lock).take());
    }

    pub(crate) fn tick(&self) {
        if self.available() {
            self.tick_locked(&mut lock(&self.table));
        }
    }

    /// Owner session stopped, lost its lease or disconnected: finalize its live recordings.
    pub(crate) fn session_ended(&self, session: &str) {
        if !self.available() {
            return;
        }
        let mut t = lock(&self.table);
        for r in t
            .recs
            .iter_mut()
            .filter(|r| r.owner == session && Self::is_live(r.state))
        {
            self.finalize(r, "sessionEnded");
        }
    }

    /// Owner session forgotten: its finished, unreleased recordings stay on disk, listed as leftovers.
    pub(crate) fn forget_owner(&self, session: &str) {
        if !self.available() {
            return;
        }
        let mut t = lock(&self.table);
        let (mine, rest): (Vec<Rec>, Vec<Rec>) = std::mem::take(&mut t.recs)
            .into_iter()
            .partition(|r| r.owner == session);
        t.recs = rest;
        for mut r in mine {
            self.finalize(&mut r, "sessionEnded");
            t.leftovers.push(Leftover {
                id: r.id,
                kind: "unreleased",
                state: r.state.as_str(),
            });
        }
    }

    /// Host shutdown: nothing keeps recording without its host, and nothing new starts.
    pub(crate) fn host_exit(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if !self.available() {
            return;
        }
        let mut t = lock(&self.table);
        for r in t.recs.iter_mut().filter(|r| Self::is_live(r.state)) {
            self.finalize(r, "hostExit");
        }
    }

    fn need_available(&self, stage: &str) -> Result<(), RpcError> {
        match &self.unavailable {
            None => Ok(()),
            Some((r, d)) => Err(err(
                ErrorCode::Unsupported,
                stage,
                "backendUnavailable",
                &format!("record group unavailable ({r}): {d}"),
            )),
        }
    }

    fn state_json(&self, r: &Rec) -> Value {
        let mut v = json!({"recordingId": r.id, "state": r.state.as_str(), "reason": r.reason,
            "eventSeq": r.seq, "simulated": self.cfg.simulated,
            "limits": {"maxDurationS": r.limits.max_duration_s, "maxBytes": r.limits.max_bytes,
                       "minFreeBytes": r.limits.min_free_bytes}});
        if let Some(o) = &r.outcome {
            v["durationMs"] = json!(o.duration_ms);
        }
        v
    }

    /// `record.start`. The ONLY caller of `RecorderProvider::start` (see module docs). `resolve` checks that the
    /// target is approved for this session and alive, and returns its native id.
    pub(crate) fn start_recording(
        &self,
        c: &Caller,
        p: &Value,
        resolve: &dyn Fn(&str) -> Result<String, RpcError>,
    ) -> Result<Value, RpcError> {
        const S: &str = "record.start";
        if !c.caps.contains("screen.record") {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                S,
                "capability screen.record was not granted to this session",
            )
            .reason("notGranted")
            .next("session.open"));
        }
        if !c.writable.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "session stopped").reason("sessionStopped")
            );
        }
        self.need_available(S)?;
        let bad = |r: &str, m: &str| err(ErrorCode::BadRequest, S, r, m);
        let flag = |k: &str, d: bool| -> Result<bool, RpcError> {
            match p.get(k) {
                None | Some(Value::Null) => Ok(d),
                Some(Value::Bool(b)) => Ok(*b),
                Some(_) => Err(bad("badParams", "flags must be booleans")),
            }
        };
        let video = flag("video", true)?;
        let system_audio = flag("systemAudio", false)?;
        let mic = flag("mic", false)?;
        if !video && !system_audio && !mic {
            return Err(bad("badParams", "nothing to record"));
        }
        for (on, cap) in [(system_audio, "audio.system"), (mic, "audio.mic")] {
            if on && !c.caps.contains(cap) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    S,
                    format!("capability {cap} was not granted to this session"),
                )
                .reason("notGranted")
                .next("session.open"));
            }
        }
        let target_id = if video {
            let t = p
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(|| bad("badParams", "missing string `target`"))?;
            resolve(t)?
        } else {
            String::new()
        };
        let lim = |k: &str| -> Result<Option<u64>, RpcError> {
            match p.get(k) {
                None | Some(Value::Null) => Ok(None),
                // Zero is refused: the provider treats a zero duration as "no limit".
                Some(v) => match v.as_u64() {
                    Some(0) | None => Err(bad("badLimit", "limits must be positive integers")),
                    Some(n) => Ok(Some(n)),
                },
            }
        };
        let req = SessionLimits {
            max_duration_s: lim("maxDurationS")?,
            max_bytes: lim("maxBytes")?,
            min_free_bytes: lim("minFreeBytes")?,
        };
        let limits = self
            .cfg
            .limits
            .clamp_request(&req)
            .map_err(|e| rpc(&e, S))?;
        let mut t = lock(&self.table);
        // Checked under the table lock that host_exit also takes: a start cannot slip past shutdown.
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "host is shutting down").reason("hostExit"),
            );
        }
        self.tick_locked(&mut t);
        let live = t.recs.iter().filter(|r| Self::is_live(r.state)).count();
        if live >= self.cfg.limits.max_concurrent.max(1) as usize {
            return Err(err(
                ErrorCode::Busy,
                S,
                "alreadyRecording",
                "a recording is already running on this host",
            ));
        }
        // Storage is re-checked at every start: a directory made group/world accessible later is refused.
        secure_dir_check(&self.dir).map_err(|e| rpc(&e, S))?;
        if free_bytes(&self.dir).is_none_or(|f| f < limits.min_free_bytes) {
            return Err(err(
                ErrorCode::ResourceLimit,
                S,
                "diskLow",
                "free space is below the recording floor",
            ));
        }
        let prov = self.provider()?.clone();
        let now = self.cfg.clock.now_ms();
        // The indicator is shown BEFORE anything is captured; if it fails, nothing starts (fail closed).
        if let Some(h) = &self.cfg.indicator
            && let Err(e) = emit_indicator(h, IndicatorEvent::Start)
        {
            return Err(rpc(&e, S));
        }
        let spec = RecordSpec {
            target_id,
            target_kind: if video {
                "window".into()
            } else {
                String::new()
            },
            video,
            system_audio,
            mic,
            limits,
            output_dir: self.dir.clone(),
        };
        // SOLE CALL SITE of RecorderProvider::start (test record_one_call_site.rs).
        let started = lock(&prov).start(spec);
        let handle = match started {
            Ok(h) => h,
            Err(e) => {
                if let Some(h) = &self.cfg.indicator {
                    let _ = emit_indicator(h, IndicatorEvent::Ended);
                }
                return Err(rpc(&e, S));
            }
        };
        let state = lock(&prov).state(&handle);
        let mut r = Rec {
            id: handle.id.clone(),
            owner: c.session.to_string(),
            handle,
            state,
            reason: None,
            seq: 1,
            started_ms: now,
            paused_since: None,
            limits,
            outcome: None,
        };
        // A stop that raced this start (stop_now closes the gate, then finalizes under this lock) must not leave
        // a recording without an owner.
        if !c.writable.load(Ordering::SeqCst) {
            self.finalize(&mut r, "sessionEnded");
            t.recs.push(r);
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "session stopped").reason("sessionStopped")
            );
        }
        let out = self.state_json(&r);
        t.recs.push(r);
        Ok(out)
    }

    /// Every other `record.*` method. Capability first, then the caller's own recording.
    pub(crate) fn call(&self, method: &str, c: &Caller, p: &Value) -> Result<Value, RpcError> {
        if !c.caps.contains("screen.record") {
            return Err(RpcError::new(
                ErrorCode::NotAuthorized,
                method,
                "capability screen.record was not granted to this session",
            )
            .reason("notGranted")
            .next("session.open"));
        }
        self.need_available(method)?;
        let writes = matches!(
            method,
            "record.pause" | "record.resume" | "record.release" | "record.discard"
        );
        if writes && !c.writable.load(Ordering::SeqCst) {
            return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped")
                .reason("sessionStopped"));
        }
        let mut t = lock(&self.table);
        self.tick_locked(&mut t);
        if method == "record.list" {
            let mine: Vec<Value> = t
                .recs
                .iter()
                .filter(|r| r.owner == c.session)
                .map(|r| self.state_json(r))
                .collect();
            let left: Vec<Value> = t
                .leftovers
                .iter()
                .map(|l| json!({"recordingId": l.id, "kind": l.kind, "state": l.state, "complete": false}))
                .collect();
            return Ok(
                json!({"recordings": mine, "recoverable": left, "adoptPartial": "notSupported"}),
            );
        }
        if method == "record.release"
            && p.get("adoptPartial").and_then(Value::as_bool) == Some(true)
        {
            return Err(err(
                ErrorCode::Unsupported,
                method,
                "notSupported",
                "adopting a partial recording needs a host-owner adopt hook, which this host does not have",
            ));
        }
        let id = match p.get("recordingId").and_then(Value::as_str) {
            Some(id) => Some(id),
            None if method == "record.state" => None,
            None => {
                return Err(err(
                    ErrorCode::BadRequest,
                    method,
                    "badParams",
                    "missing string `recordingId`",
                ));
            }
        };
        let idx = match id {
            Some(id) => t
                .recs
                .iter()
                .position(|r| r.id == id && r.owner == c.session),
            // record.state without an id: the caller's newest recording.
            None => t.recs.iter().rposition(|r| r.owner == c.session),
        }
        .ok_or_else(|| not_found(method))?;
        let wrong = |r: &Rec| {
            err(
                ErrorCode::Conflict,
                method,
                "wrongState",
                &format!("recording is {}", r.state.as_str()),
            )
        };
        match method {
            "record.state" => Ok(self.state_json(&t.recs[idx])),
            "record.pause" | "record.resume" => {
                let pause = method == "record.pause";
                let r = &mut t.recs[idx];
                let prov = self.provider()?.clone();
                let res = if pause {
                    lock(&prov).pause(&r.handle)
                } else {
                    lock(&prov).resume(&r.handle)
                };
                res.map_err(|e| rpc(&e, method))?;
                r.state = lock(&prov).state(&r.handle);
                r.paused_since = pause.then(|| self.cfg.clock.now_ms());
                let ev = if pause {
                    IndicatorEvent::Pause
                } else {
                    IndicatorEvent::Resume
                };
                if let Err(e) = self.indicate(r, ev) {
                    // Fail closed: an indicator that cannot show the state stops the recording.
                    self.finalize(r, "indicatorFailed");
                    return Err(rpc(&e, method));
                }
                Ok(self.state_json(r))
            }
            "record.stop" => {
                let r = &mut t.recs[idx];
                match r.state {
                    s if s.is_terminal() => {}
                    RecordState::Recording | RecordState::Paused => self.finalize(r, "requested"),
                    _ => return Err(wrong(r)),
                }
                Ok(self.state_json(r))
            }
            "record.release" => {
                let r = &t.recs[idx];
                if r.state != RecordState::Done {
                    return Err(wrong(r));
                }
                let dir = final_dir(&self.dir, &r.id);
                if !own_child(&self.dir, &dir) || r.outcome.as_ref().map(|o| &o.dir) != Some(&dir) {
                    return Err(err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "the finished recording is not where the host left it",
                    ));
                }
                patch_manifest(&dir, "releasedAt", json!(utc_now())).map_err(|_| {
                    err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "cannot update the manifest",
                    )
                })?;
                let r = t.recs.remove(idx);
                Ok(
                    json!({"recordingId": r.id, "dir": dir, "manifest": dir.join("manifest.json"),
                    "released": true}),
                )
            }
            "record.discard" => {
                let r = &t.recs[idx];
                if !r.state.is_terminal() {
                    return Err(wrong(r));
                }
                let dir = r
                    .outcome
                    .as_ref()
                    .map(|o| o.dir.clone())
                    .unwrap_or_else(|| r.handle.partial_dir.clone());
                if !own_child(&self.dir, &dir) {
                    return Err(err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "the recording is not where the host left it",
                    ));
                }
                std::fs::remove_dir_all(&dir).map_err(|_| {
                    err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "cannot delete the recording",
                    )
                })?;
                let r = t.recs.remove(idx);
                Ok(json!({"recordingId": r.id, "discarded": true}))
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown method",
            )),
        }
    }
}
