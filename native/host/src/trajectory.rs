//! Group `trajectory` in the host (design 05 section 3, slice R7): who may start, stop, export or discard an agent
//! audit folder, which calls become turns, and that no unexported folder outlives its session.
//!
//! Rules enforced here (each has a test in `host/tests/trajectory_*.rs`):
//! - Default OFF. Only the `trajectory.start` RPC starts anything: `TrajectoryWriter::open` has exactly one call site,
//!   `TrajHost::start_trajectory`, whose one caller is the `trajectory.start` dispatch arm (test
//!   `trajectory_one_call_site.rs`). No config field or CLI flag can start a trajectory.
//! - Capture hooks are no-ops while no trajectory is active on the host (one atomic load, nothing cloned or written).
//! - The group is available only with a trajectory directory that passes `secure_dir_check` (an existing non-private
//!   directory is refused and never re-moded) and is locked by this host (`owner.lock`).
//! - One active trajectory per host (`busy` + `alreadyActive`). Every trajectory belongs to the session that started
//!   it; other sessions get `notFound`.
//! - Redaction (core `trajectory::redact_*`) runs on the dispatch thread BEFORE the turn is queued; the writer thread
//!   only copies bytes. Screenshots: only the latest frame of the APPROVED window the turn acted on, only from a
//!   capture subscription this session made while the trajectory was active, only with `screen.read`.
//! - Limits: screenshots are dropped from the turn where the folder reaches 80 % of `maxBytes`; a turn that would not
//!   fit is degraded (screenshot, then tree, then a minimal stub). Once `maxTurns` is reached or less than
//!   `STUB_RESERVE` bytes are left, further turn calls of the owning session are REFUSED before dispatch
//!   (`busy` + `limitReached`) so no action happens unrecorded (stricter of two safe options: refuse the act vs. act
//!   unrecorded). Stop or export the trajectory to continue.
//! - Retention: an unexported trajectory is DELETED at session end (stop, close, lease expiry, disconnect) and at a
//!   clean host exit. With `Retain::None` it is deleted already at `trajectory.stop`. A crashed host (kill -9) leaves
//!   `<id>.partial`; the next host lists it as recoverable and never deletes, renames or exports it (adopting answers
//!   `unsupported` + `notSupported`, as for recordings).
//! - Export needs `artifact.export` AND the host owner's `export_policy` returning allow (no policy = deny; a panicking
//!   policy = deny). It finalizes the manifest and renames `<id>.partial` to `<id>.traj` in one `rename(2)`; the
//!   path goes to the owning session only, and the host forgets the folder.
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::trajectory::{
    ElementInfo, Limits, Manifest, Options, QUEUE_DEPTH, STUB_RESERVE, Screenshots, TURN_METHODS,
    TrajError, TrajectoryWriter, Tree, TurnRecord, export_dir, export_rename, list_partials,
    partial_dir, redact_error, redact_params, redact_result, safe_id, screenshot_ext,
    secure_dir_check,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use std::sync::mpsc::{SyncSender, TrySendError};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

/// What the export policy is told. It returns `true` to allow the hand-over.
pub struct ExportRequest<'a> {
    pub traj_id: &'a str,
    pub session: &'a str,
    pub turns: u64,
    pub bytes: u64,
}

/// Host-owner consent hook for `trajectory.export` (the embedder's UI or rule). Absent = deny.
pub type ExportPolicy = Arc<dyn Fn(&ExportRequest) -> bool + Send + Sync>;

/// Whether an unexported trajectory survives `trajectory.stop`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum Retain {
    /// Deleted at `trajectory.stop` unless exported in the same step (export of an active trajectory).
    None,
    /// Kept (stopped) until the owning session ends, then deleted unless exported.
    #[default]
    Session,
}

/// Host-owner configuration of the `trajectory` group. No field can start a trajectory.
#[derive(Clone, Default)]
pub struct TrajectoryConfig {
    /// Directory the embedder names; must be a plain 0700 directory owned by this uid.
    pub dir: Option<PathBuf>,
    /// Owner ceilings; a session may ask lower, never higher.
    pub limits: Limits,
    pub retain: Retain,
    pub export_policy: Option<ExportPolicy>,
}

/// What the dispatcher knows about the calling session.
pub(crate) struct Caller<'a> {
    pub session: &'a str,
    pub caps: &'a HashSet<String>,
    pub writable: &'a AtomicBool,
}

/// Session context the turn hook needs from the server (kept behind a trait so this module never sees `Session`).
pub(crate) trait TurnEnv {
    fn element(&self, token: &str) -> Option<(String, ElementInfo)>;
    fn approved(&self, target: &str) -> bool;
    fn can_screenshot(&self) -> bool;
    /// Latest frame `(format, bytes)` of this session's subscription `sub`, only if it shows `target`.
    fn frame(&self, sub: &str, target: &str) -> Option<(String, Arc<[u8]>)>;
}

enum Msg {
    Turn(TurnRecord),
    Flush(SyncSender<()>),
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum St {
    Active,
    Stopped,
}

struct Traj {
    id: String,
    owner: String,
    state: St,
    opts: Options,
    limits: Limits,
    /// Turn numbers handed out (written + dropped).
    turns: u64,
    /// Bytes accounted for queued turns.
    bytes: u64,
    dropped: u64,
    refused: u64,
    shots_from: Option<u64>,
    reason: Option<&'static str>,
    /// target ref -> capture subscription of the owner, made while this trajectory was active.
    subs: HashMap<String, String>,
    tx: Option<SyncSender<Msg>>,
    join: Option<std::thread::JoinHandle<TrajectoryWriter>>,
    write_errors: Arc<AtomicU64>,
    /// Kept after a stop: the finished writer (manifest) for state and export.
    done: Option<TrajectoryWriter>,
    root: PathBuf,
}

impl Traj {
    fn full(&self) -> bool {
        self.turns >= self.limits.max_turns
            || self.bytes.saturating_add(STUB_RESERVE) > self.limits.max_bytes
    }
}

#[derive(Default)]
struct Table {
    trajs: Vec<Traj>,
    leftovers: Vec<String>,
}

pub(crate) struct TrajHost {
    cfg: TrajectoryConfig,
    unavailable: Option<(&'static str, String)>,
    dir: PathBuf,
    dir_lock: Mutex<Option<std::fs::File>>,
    closed: AtomicBool,
    /// Active trajectories on this host: the hook's fast path is one load of this counter.
    active: AtomicUsize,
    table: Mutex<Table>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

fn err(code: ErrorCode, stage: &str, reason: &str, msg: &str) -> RpcError {
    RpcError::new(code, stage, msg).reason(reason)
}

fn rpc(e: &TrajError, stage: &str) -> RpcError {
    let code = match e.code() {
        "unsupported" => ErrorCode::Unsupported,
        "notAuthorized" => ErrorCode::NotAuthorized,
        "badRequest" => ErrorCode::BadRequest,
        "conflict" => ErrorCode::Conflict,
        _ => ErrorCode::Internal,
    };
    RpcError::new(code, stage, format!("trajectory refused: {}", e.reason())).reason(e.reason())
}

fn not_found(stage: &str) -> RpcError {
    // Same answer for "unknown" and "another session's".
    err(
        ErrorCode::NotFound,
        stage,
        "unknownTrajectory",
        "no such trajectory in this session",
    )
}

fn not_granted(cap: &str, stage: &str) -> RpcError {
    RpcError::new(
        ErrorCode::NotAuthorized,
        stage,
        format!("capability {cap} was not granted to this session"),
    )
    .reason("notGranted")
    .next("session.open")
}

/// Calls that the hook looks at (turns, plus `capture.subscribe` to find the screenshot source).
pub(crate) fn observed(method: &str) -> bool {
    method == "capture.subscribe" || TURN_METHODS.contains(&method)
}

/// Close the writer queue and wait for the writer to finish; returns the writer (manifest) if the thread ended.
fn close_writer(t: &mut Traj) -> Option<TrajectoryWriter> {
    drop(t.tx.take());
    match t.join.take() {
        Some(j) => j.join().ok(),
        None => t.done.take(),
    }
}

impl TrajHost {
    pub(crate) fn new(cfg: Option<TrajectoryConfig>) -> Self {
        let given = cfg.is_some();
        let cfg = cfg.unwrap_or_default();
        let dir = cfg.dir.clone().unwrap_or_default();
        let mut me = Self {
            cfg,
            unavailable: None,
            dir,
            dir_lock: Mutex::new(None),
            closed: AtomicBool::new(false),
            active: AtomicUsize::new(0),
            table: Mutex::new(Table::default()),
        };
        me.unavailable = me.check_setup(given);
        me
    }

    fn check_setup(&mut self, given: bool) -> Option<(&'static str, String)> {
        if !given {
            return Some(("backendUnavailable", "no trajectory configuration".into()));
        }
        if self.cfg.dir.is_none() {
            return Some((
                "storageUnavailable",
                "no trajectory directory (--trajectory-dir)".into(),
            ));
        }
        if !self.dir.is_absolute() {
            return Some((
                "storageUnavailable",
                "trajectory directory must be absolute".into(),
            ));
        }
        if std::fs::symlink_metadata(&self.dir).is_err() {
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
                // Created private; an EXISTING directory is never re-moded (an insecure one is refused instead).
                std::fs::DirBuilder::new()
                    .recursive(true)
                    .mode(0o700)
                    .create(&self.dir)
            };
            #[cfg(not(unix))]
            let created = std::fs::create_dir_all(&self.dir);
            if created.is_err() {
                return Some((
                    "storageUnavailable",
                    "cannot create the trajectory directory".into(),
                ));
            }
        }
        if let Err(e) = secure_dir_check(&self.dir) {
            let why = match e {
                TrajError::InsecureDir(w) => w,
                _ => "unreadable",
            };
            return Some((
                "storageUnavailable",
                format!("trajectory directory is not private: {why}"),
            ));
        }
        match self.take_dir_lock() {
            Ok(f) => *lock(&self.dir_lock) = Some(f),
            Err(()) => {
                return Some((
                    "storageUnavailable",
                    "trajectory directory is in use by another host (owner.lock)".into(),
                ));
            }
        }
        // We hold the lock, so every *.partial here is a leftover of a dead host: list, never touch.
        lock(&self.table).leftovers = list_partials(&self.dir);
        None
    }

    fn take_dir_lock(&self) -> Result<std::fs::File, ()> {
        #[cfg(unix)]
        {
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
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            let lock_path = self.dir.join("owner.lock");
            if let Ok(md) = std::fs::symlink_metadata(&lock_path)
                && !md.file_type().is_file()
            {
                return Err(());
            }
            std::fs::OpenOptions::new()
                .create(true)
                .truncate(false)
                .write(true)
                .share_mode(0)
                .open(lock_path)
                .map_err(|_| ())
        }
        #[cfg(all(not(unix), not(windows)))]
        {
            Err(())
        }
    }

    pub(crate) fn available(&self) -> bool {
        self.unavailable.is_none()
    }

    pub(crate) fn denied_reason(&self) -> &'static str {
        self.unavailable.as_ref().map(|u| u.0).unwrap_or("policy")
    }

    pub(crate) fn describe(&self, v: &mut Value) {
        v["exportPolicy"] = json!(self.cfg.export_policy.is_some());
        v["retain"] = json!(match self.cfg.retain {
            Retain::None => "none",
            Retain::Session => "session",
        });
        v["limits"] =
            json!({"maxTurns": self.cfg.limits.max_turns, "maxBytes": self.cfg.limits.max_bytes});
        v["typedText"] = json!("lengthOnly");
        v["adoptPartial"] = json!("notSupported");
        v["active"] = json!(self.active.load(Ordering::SeqCst));
        if let Some((r, d)) = &self.unavailable {
            v["reason"] = json!(r);
            v["detail"] = json!(d);
        }
    }

    /// Fast path of every hook: false (one atomic load) while no trajectory is active on this host.
    pub(crate) fn watching(&self) -> bool {
        self.active.load(Ordering::SeqCst) > 0
    }

    /// Before dispatch: the owner's turn calls are refused once its trajectory is full.
    pub(crate) fn gate(&self, session: &str, method: &str) -> Result<(), RpcError> {
        if !self.watching() || !TURN_METHODS.contains(&method) {
            return Ok(());
        }
        let mut t = lock(&self.table);
        if let Some(tr) = t
            .trajs
            .iter_mut()
            .find(|x| x.owner == session && x.state == St::Active)
            && tr.full()
        {
            tr.refused += 1;
            return Err(err(
                ErrorCode::Busy,
                method,
                "limitReached",
                "the trajectory of this session is full; stop or export it first",
            ));
        }
        Ok(())
    }

    /// After dispatch: record one turn (or note a capture subscription). Redaction happens HERE, before queueing.
    pub(crate) fn after(
        &self,
        session: &str,
        method: &str,
        params: &Value,
        res: &Result<Value, RpcError>,
        env: &dyn TurnEnv,
    ) {
        if !self.watching() {
            return;
        }
        let mut t = lock(&self.table);
        let Some(tr) = t
            .trajs
            .iter_mut()
            .find(|x| x.owner == session && x.state == St::Active)
        else {
            return;
        };
        if method == "capture.subscribe" {
            if let (Ok(r), Some(target)) = (res, params.get("target").and_then(Value::as_str))
                && let Some(sub) = r.get("subscription").and_then(Value::as_str)
            {
                tr.subs.insert(target.to_string(), sub.to_string());
            }
            return;
        }
        if !TURN_METHODS.contains(&method) {
            return;
        }
        let tok = params.get("elementToken").and_then(Value::as_str);
        let elem = tok.and_then(|k| env.element(k));
        let secure = elem.as_ref().is_some_and(|e| e.1.secure);
        let target = params
            .get("target")
            .and_then(Value::as_str)
            .map(String::from)
            .or_else(|| elem.as_ref().map(|e| e.0.clone()));
        tr.turns += 1;
        let n = tr.turns;
        let mut action = json!({
            "turn": n,
            "tHostNs": monio_native_core::capture::now_ns().to_string(),
            "method": method,
            "params": redact_params(method, params, secure),
        });
        if let Some(op) = params.get("op").and_then(Value::as_str) {
            action["op"] = json!(op);
        }
        if let Some(tg) = &target {
            action["target"] = json!(tg);
        }
        if let Some((_, e)) = &elem {
            action["element"] = json!({"role": e.role, "label": e.label, "secure": e.secure});
        }
        let mut tree = None;
        let mut shot = None;
        match res {
            Ok(r) => {
                let (sum, tr_inline) = redact_result(method, r, tr.opts.tree == Tree::Inline);
                action["result"] = sum;
                if method == "ui.snapshot" {
                    match tr_inline {
                        Some(tv) => {
                            action["tree"] = json!("tree.json");
                            tree = Some(serde_json::to_vec(&tv).unwrap_or_default());
                        }
                        None => action["tree"] = json!({"snapshotId": r.get("snapshot")}),
                    }
                }
                if matches!(method, "input.act" | "ui.snapshot")
                    && tr.opts.screenshots == Screenshots::After
                {
                    shot = Self::screenshot(tr, target.as_deref(), env, n, &mut action);
                }
            }
            Err(e) => {
                action["error"] = redact_error(
                    &serde_json::to_value(e.code).unwrap_or(Value::Null),
                    e.reason.as_deref(),
                );
            }
        }
        let mut rec = TurnRecord {
            n,
            action: Vec::new(),
            tree,
            shot,
        };
        // Degrade until the turn fits: screenshot first, then the inline tree, then a minimal stub (always fits,
        // because the gate keeps STUB_RESERVE bytes free).
        let room = tr.limits.max_bytes.saturating_sub(tr.bytes);
        loop {
            rec.action = serde_json::to_vec_pretty(&action).unwrap_or_default();
            if rec.bytes() <= room {
                break;
            }
            if rec.shot.take().is_some() {
                tr.shots_from.get_or_insert(n);
                action["screenshot"] = json!({"skipped": "limitReached"});
                continue;
            }
            if rec.tree.take().is_some() {
                action["tree"] = json!({"skipped": "limitReached"});
                continue;
            }
            let mut stub = json!({"turn": n, "method": method, "truncated": "limitReached"});
            if let Some(e) = action.get("error") {
                stub["error"] = e.clone();
            }
            rec.action = serde_json::to_vec(&stub).unwrap_or_default();
            break;
        }
        let size = rec.bytes();
        let Some(tx) = tr.tx.as_ref() else {
            return;
        };
        match tx.try_send(Msg::Turn(rec)) {
            Ok(()) => tr.bytes += size,
            Err(TrySendError::Full(_)) | Err(TrySendError::Disconnected(_)) => tr.dropped += 1,
        }
    }

    fn screenshot(
        tr: &mut Traj,
        target: Option<&str>,
        env: &dyn TurnEnv,
        n: u64,
        action: &mut Value,
    ) -> Option<(&'static str, Arc<[u8]>)> {
        let skip = |action: &mut Value, why: &str| {
            action["screenshot"] = json!({"skipped": why});
            None
        };
        let Some(target) = target.filter(|t| env.approved(t)) else {
            return skip(action, "targetNotApproved");
        };
        if !env.can_screenshot() {
            return skip(action, "notGranted");
        }
        // Screenshots are dropped from the turn where the folder reached 80 % of its byte limit.
        if tr.shots_from.is_none() && tr.bytes >= tr.limits.max_bytes / 10 * 8 {
            tr.shots_from = Some(n);
        }
        if tr.shots_from.is_some() {
            return skip(action, "limitReached");
        }
        let Some(sub) = tr.subs.get(target) else {
            return skip(action, "noCapture");
        };
        let Some((fmt, bytes)) = env.frame(sub, target) else {
            return skip(action, "noFrame");
        };
        let Some(ext) = screenshot_ext(&fmt) else {
            return skip(action, "unsupportedFormat");
        };
        action["screenshot"] = json!(format!("after.{ext}"));
        Some((ext, bytes))
    }

    fn need_available(&self, stage: &str) -> Result<(), RpcError> {
        match &self.unavailable {
            None => Ok(()),
            Some((r, d)) => Err(err(
                ErrorCode::Unsupported,
                stage,
                "backendUnavailable",
                &format!("trajectory group unavailable ({r}): {d}"),
            )),
        }
    }

    /// Stop the writer of an active trajectory and finalize its manifest (`complete: true`).
    fn finish(&self, tr: &mut Traj, why: &'static str) {
        if tr.state != St::Active {
            return;
        }
        tr.state = St::Stopped;
        tr.reason = Some(why);
        self.active.fetch_sub(1, Ordering::SeqCst);
        if let Some(mut w) = close_writer(tr) {
            w.manifest.complete = true;
            w.manifest.reason = Some(why.into());
            w.manifest.dropped_turns = tr.dropped;
            w.manifest.refused_at_limit = tr.refused;
            w.manifest.write_errors = tr.write_errors.load(Ordering::SeqCst);
            w.manifest.screenshots_dropped_from = tr.shots_from;
            if w.write_manifest().is_err() {
                tr.write_errors.fetch_add(1, Ordering::SeqCst);
            }
            tr.done = Some(w);
        }
    }

    /// Remove a trajectory's folder (never anything outside `<dir>/<id>.partial`).
    fn delete(&self, mut tr: Traj) {
        if tr.state == St::Active {
            self.active.fetch_sub(1, Ordering::SeqCst);
        }
        let _ = close_writer(&mut tr);
        if tr.root == partial_dir(&self.dir, &tr.id)
            && std::fs::symlink_metadata(&tr.root).is_ok_and(|m| m.file_type().is_dir())
        {
            let _ = std::fs::remove_dir_all(&tr.root);
        }
    }

    fn flush(tr: &Traj) {
        if let Some(tx) = &tr.tx {
            let (ack, done) = std::sync::mpsc::sync_channel(1);
            if tx.send(Msg::Flush(ack)).is_ok() {
                let _ = done.recv_timeout(Duration::from_secs(5));
            }
        }
    }

    fn state_json(&self, tr: &Traj) -> Value {
        let (written, wbytes) = match &tr.done {
            Some(w) => (w.manifest.turns, w.manifest.bytes),
            None => (tr.turns.saturating_sub(tr.dropped), tr.bytes),
        };
        json!({"trajId": tr.id, "state": match tr.state { St::Active => "active", St::Stopped => "stopped" },
            "reason": tr.reason, "turns": written, "bytes": wbytes, "droppedTurns": tr.dropped,
            "refusedAtLimit": tr.refused, "screenshotsDroppedFrom": tr.shots_from, "full": tr.full(),
            "limits": {"maxTurns": tr.limits.max_turns, "maxBytes": tr.limits.max_bytes},
            "options": tr.opts.to_manifest()})
    }

    /// `trajectory.start`. The ONLY caller of `TrajectoryWriter::open` (see module docs).
    pub(crate) fn start_trajectory(
        &self,
        c: &Caller,
        p: &Value,
        host_epoch: &str,
        simulated: bool,
    ) -> Result<Value, RpcError> {
        const S: &str = "trajectory.start";
        if !c.caps.contains("trajectory.record") {
            return Err(not_granted("trajectory.record", S));
        }
        if !c.writable.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "session stopped").reason("sessionStopped")
            );
        }
        self.need_available(S)?;
        let opts = Options::parse(p.get("options")).map_err(|e| rpc(&e, S))?;
        let lim = |k: &str| -> Result<Option<u64>, RpcError> {
            match p.get(k) {
                None | Some(Value::Null) => Ok(None),
                Some(v) => v.as_u64().map(Some).ok_or_else(|| {
                    err(
                        ErrorCode::BadRequest,
                        S,
                        "badParams",
                        "limits must be positive integers",
                    )
                }),
            }
        };
        let limits = self
            .cfg
            .limits
            .clamp(lim("maxTurns")?, lim("maxBytes")?)
            .map_err(|e| rpc(&e, S))?;
        let mut t = lock(&self.table);
        // Checked under the table lock that host_exit also takes: a start cannot slip past shutdown.
        if self.closed.load(Ordering::SeqCst) {
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "host is shutting down").reason("hostExit"),
            );
        }
        if t.trajs.iter().any(|x| x.state == St::Active) {
            return Err(err(
                ErrorCode::Busy,
                S,
                "alreadyActive",
                "a trajectory is already active on this host",
            ));
        }
        secure_dir_check(&self.dir).map_err(|e| rpc(&e, S))?;
        let id = monio_native_core::protocol::random_hex(8);
        if !safe_id(&id) {
            return Err(err(ErrorCode::Internal, S, "internal", "bad id"));
        }
        let mut m = Manifest::new(&id, host_epoch, opts, limits);
        m.simulated = simulated;
        // SOLE CALL SITE of TrajectoryWriter::open (test trajectory_one_call_site.rs).
        let mut w = TrajectoryWriter::open(&self.dir, m).map_err(|e| rpc(&e, S))?;
        let root = w.root().to_path_buf();
        let (tx, rx) = std::sync::mpsc::sync_channel::<Msg>(QUEUE_DEPTH);
        let werr = Arc::new(AtomicU64::new(0));
        let werr2 = werr.clone();
        let join = std::thread::Builder::new()
            .name(format!("monio-traj-{id}"))
            .spawn(move || {
                for m in rx {
                    match m {
                        Msg::Turn(r) => {
                            if w.write_turn(&r).is_err() {
                                werr2.fetch_add(1, Ordering::SeqCst);
                            }
                        }
                        Msg::Flush(ack) => {
                            let _ = ack.send(());
                        }
                    }
                }
                w
            })
            .map_err(|_| {
                err(
                    ErrorCode::Internal,
                    S,
                    "internal",
                    "cannot start the writer",
                )
            })?;
        let tr = Traj {
            id: id.clone(),
            owner: c.session.to_string(),
            state: St::Active,
            opts,
            limits,
            turns: 0,
            bytes: 0,
            dropped: 0,
            refused: 0,
            shots_from: None,
            reason: None,
            subs: HashMap::new(),
            tx: Some(tx),
            join: Some(join),
            write_errors: werr,
            done: None,
            root,
        };
        self.active.fetch_add(1, Ordering::SeqCst);
        // A session stop that raced this start must not leave a folder behind.
        if !c.writable.load(Ordering::SeqCst) {
            self.delete(tr);
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "session stopped").reason("sessionStopped")
            );
        }
        let out = self.state_json(&tr);
        t.trajs.push(tr);
        Ok(out)
    }

    /// `trajectory.stop|state|export|discard`. Capability first, then the caller's own trajectory.
    pub(crate) fn call(&self, method: &str, c: &Caller, p: &Value) -> Result<Value, RpcError> {
        if !c.caps.contains("trajectory.record") {
            return Err(not_granted("trajectory.record", method));
        }
        if method == "trajectory.export" && !c.caps.contains("artifact.export") {
            return Err(not_granted("artifact.export", method));
        }
        self.need_available(method)?;
        let writes = method != "trajectory.state";
        if writes && !c.writable.load(Ordering::SeqCst) {
            return Err(RpcError::new(ErrorCode::Stopped, method, "session stopped")
                .reason("sessionStopped"));
        }
        let mut t = lock(&self.table);
        if method == "trajectory.export"
            && p.get("adoptPartial").and_then(Value::as_bool) == Some(true)
        {
            return Err(err(
                ErrorCode::Unsupported,
                method,
                "notSupported",
                "adopting a partial trajectory needs a host-owner adopt hook, which this host does not have",
            ));
        }
        let id = p.get("trajId").and_then(Value::as_str);
        let idx = match id {
            Some(id) => t
                .trajs
                .iter()
                .position(|x| x.id == id && x.owner == c.session),
            None if method == "trajectory.state" => {
                t.trajs.iter().rposition(|x| x.owner == c.session)
            }
            None => {
                return Err(err(
                    ErrorCode::BadRequest,
                    method,
                    "badParams",
                    "missing string `trajId`",
                ));
            }
        };
        if method == "trajectory.state" {
            let cur = idx.map(|i| {
                Self::flush(&t.trajs[i]);
                self.state_json(&t.trajs[i])
            });
            if id.is_some() && cur.is_none() {
                return Err(not_found(method));
            }
            let left: Vec<Value> = t
                .leftovers
                .iter()
                .map(|l| json!({"trajId": l, "kind": "recoverable", "complete": false}))
                .collect();
            return Ok(
                json!({"trajectory": cur, "recoverable": left, "adoptPartial": "notSupported"}),
            );
        }
        let idx = idx.ok_or_else(|| not_found(method))?;
        match method {
            "trajectory.stop" => {
                self.finish(&mut t.trajs[idx], "requested");
                let out = self.state_json(&t.trajs[idx]);
                if self.cfg.retain == Retain::None {
                    let tr = t.trajs.remove(idx);
                    drop(t);
                    self.delete(tr);
                    let mut out = out;
                    out["deleted"] = json!(true);
                    return Ok(out);
                }
                Ok(out)
            }
            "trajectory.discard" => {
                let tr = t.trajs.remove(idx);
                let id = tr.id.clone();
                drop(t);
                self.delete(tr);
                Ok(json!({"trajId": id, "discarded": true}))
            }
            "trajectory.export" => {
                let tr = &mut t.trajs[idx];
                Self::flush(tr);
                let (turns, bytes) = match &tr.done {
                    Some(w) => (w.manifest.turns, w.manifest.bytes),
                    None => (tr.turns.saturating_sub(tr.dropped), tr.bytes),
                };
                // Host-owner consent: no policy, a deny or a panic all refuse (fail closed); nothing changes.
                let allowed = self.cfg.export_policy.as_ref().is_some_and(|pol| {
                    let req = ExportRequest {
                        traj_id: &tr.id,
                        session: c.session,
                        turns,
                        bytes,
                    };
                    std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| pol(&req)))
                        .unwrap_or(false)
                });
                if !allowed {
                    return Err(err(
                        ErrorCode::NotAuthorized,
                        method,
                        "exportDenied",
                        "the host owner's export policy did not allow this export",
                    ));
                }
                self.finish(tr, "exported");
                let from = partial_dir(&self.dir, &tr.id);
                let to = export_dir(&self.dir, &tr.id);
                if tr.root != from {
                    return Err(err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "the trajectory is not where the host left it",
                    ));
                }
                export_rename(&from, &to).map_err(|e| rpc(&e, method))?;
                let tr = t.trajs.remove(idx);
                let out = json!({"trajId": tr.id, "dir": to, "manifest": to.join("trajectory.json"),
                    "exported": true, "turns": turns, "bytes": bytes});
                Ok(out)
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown method",
            )),
        }
    }

    /// Owner session stopped, closed, lost its lease or disconnected: its unexported trajectories are deleted.
    pub(crate) fn session_ended(&self, session: &str) {
        if !self.available() {
            return;
        }
        let mine: Vec<Traj> = {
            let mut t = lock(&self.table);
            let (mine, rest) = std::mem::take(&mut t.trajs)
                .into_iter()
                .partition(|x| x.owner == session);
            t.trajs = rest;
            mine
        };
        for tr in mine {
            self.delete(tr);
        }
    }

    /// Clean host shutdown: nothing new starts and every unexported trajectory is deleted.
    pub(crate) fn host_exit(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if !self.available() {
            return;
        }
        let all = std::mem::take(&mut lock(&self.table).trajs);
        for tr in all {
            self.delete(tr);
        }
    }

    pub(crate) fn release_dir_lock(&self) {
        self.closed.store(true, Ordering::SeqCst);
        drop(lock(&self.dir_lock).take());
    }
}
