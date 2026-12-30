//! Group `record` in the host (R1–R5): task-level `JobSlot` ownership, multi-job scheduling,
//! owner isolation, host-owned recording IDs, `clientRequestId` dedupe, and indicator propagation.
//!
//! Invariants:
//! - Only the `record.start` RPC starts a recording: `RecorderProvider::start` has exactly ONE call site
//!   (`RecordHost::start_recording`), enforced by `tests/record_one_call_site.rs`.
//! - `self.table` is a microsecond metadata lock: IPC, disk checks, indicator hooks, and slow start/stop
//!   work run OUTSIDE `self.table` against per-job `JobSlot` state so job A never blocks job B or snapshots.
//! - Leftover `*.partial` directories remain un-adopted unless recovered by an owner hook.

use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::record::{
    Clock, ConcurrentRecordBackend, CursorMode, IndicatorDetailHook, IndicatorEvent, IndicatorHook,
    IndicatorUpdate, PointerSource, RecordError, RecordJobHandle, RecordLimits, RecordOutcome,
    RecordReason, RecordSpec, RecordState, RecorderHandle, RecorderProvider, SessionLimits,
    SystemClock, VirtualPointerAction, emit_indicator, emit_indicator_detail, final_dir,
    list_recoverable, secure_dir_check,
};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard};

/// A legacy recorder backend shared by the host (capacity 1; `RecorderProvider` takes `&mut self`).
pub type SharedRecorder = Arc<Mutex<dyn RecorderProvider>>;

/// Host-owner configuration of the `record` group (embedder or CLI flags). No field starts a recording.
#[derive(Clone)]
pub struct RecordConfig {
    /// Directory the embedder names for recordings; must be a plain 0700 directory owned by this uid.
    pub dir: Option<PathBuf>,
    /// Owner ceilings; a session may ask lower, never higher.
    pub limits: RecordLimits,
    /// Legacy recording indicator. Without one (or `detailed_indicator`), the group is `indicatorMissing`.
    pub indicator: Option<IndicatorHook>,
    /// Detailed per-job indicator carrying `recordingId`, owner, track flags, and per-job monotonic `seq`.
    pub detailed_indicator: Option<IndicatorDetailHook>,
    pub provider: Option<SharedRecorder>,
    /// Concurrent multi-job backend (takes precedence over `provider` when configured).
    pub backend: Option<Arc<dyn ConcurrentRecordBackend>>,
    /// Provider name for `host.describe`.
    pub provider_name: &'static str,
    pub simulated: bool,
    /// Time source for the paused wall-time limit.
    pub clock: Arc<dyn Clock>,
}

impl Default for RecordConfig {
    fn default() -> Self {
        Self {
            dir: None,
            limits: RecordLimits::default(),
            indicator: None,
            detailed_indicator: None,
            provider: None,
            backend: None,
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

pub(crate) type TargetResolverFn<'a> =
    dyn Fn(&str) -> Result<(String, &'static str), RpcError> + 'a;

#[derive(Clone)]
enum JobHandle {
    Legacy(SharedRecorder, RecorderHandle),
    Concurrent(Arc<dyn RecordJobHandle>),
}

impl JobHandle {
    fn pause(&self) -> Result<(), RecordError> {
        match self {
            Self::Legacy(p, h) => lock(p).pause(h),
            Self::Concurrent(j) => j.pause(),
        }
    }

    fn resume(&self) -> Result<(), RecordError> {
        match self {
            Self::Legacy(p, h) => lock(p).resume(h),
            Self::Concurrent(j) => j.resume(),
        }
    }

    fn stop(&self) -> Result<RecordOutcome, RecordError> {
        match self {
            Self::Legacy(p, h) => lock(p).stop(h),
            Self::Concurrent(j) => j.stop(),
        }
    }

    fn stop_with_reason(&self, reason: RecordReason) -> Result<RecordOutcome, RecordError> {
        match self {
            Self::Legacy(p, h) => lock(p).stop_with_reason(h, reason),
            Self::Concurrent(j) => j.stop_with_reason(reason),
        }
    }

    fn state(&self) -> RecordState {
        match self {
            Self::Legacy(p, h) => lock(p).state(h),
            Self::Concurrent(j) => j.state(),
        }
    }

    #[cfg_attr(not(feature = "input-control"), allow(dead_code))]
    fn virtual_pointer(&self, a: &VirtualPointerAction) -> Result<u32, RecordError> {
        match self {
            Self::Legacy(p, h) => lock(p).virtual_pointer(h, a),
            Self::Concurrent(j) => j.virtual_pointer(a),
        }
    }
}

struct JobInner {
    id: String,
    owner: String,
    handle: Option<JobHandle>,
    partial_dir: Option<PathBuf>,
    video: bool,
    system_audio: bool,
    mic: bool,
    cursor: CursorMode,
    pointer: PointerSource,
    /// Native id of the recorded window or display (empty without video) and its kind.
    #[cfg_attr(not(feature = "input-control"), allow(dead_code))]
    target_id: String,
    #[cfg_attr(not(feature = "input-control"), allow(dead_code))]
    target_kind: &'static str,
    state: RecordState,
    reason: Option<&'static str>,
    seq: u64,
    started_ms: u64,
    paused_since: Option<u64>,
    limits: RecordLimits,
    outcome: Option<RecordOutcome>,
    cancelled: bool,
    finalizing: bool,
}

struct JobSlot {
    id: String,
    owner: String,
    inner: Mutex<JobInner>,
    fin_cond: Condvar,
}

/// A directory this host did not create in this run (crash leftover) or whose owner session is gone.
struct Leftover {
    id: String,
    kind: &'static str,
    state: &'static str,
}

const MAX_DEDUPE_PER_SESSION: usize = 64;

struct DedupeEntry {
    params_hash: u64,
    recording_id: String,
}

#[derive(Default)]
struct SessionDedupe {
    order: VecDeque<String>,
    entries: HashMap<String, DedupeEntry>,
}

impl SessionDedupe {
    fn remove(&mut self, cid: &str) {
        if self.entries.remove(cid).is_some() {
            self.order.retain(|k| k != cid);
        }
    }

    fn insert(&mut self, cid: String, entry: DedupeEntry) {
        self.order.retain(|k| k != &cid);
        self.order.push_back(cid.clone());
        self.entries.insert(cid, entry);
    }

    /// Evicts the oldest entry whose recording is no longer live. Returns `false` if every entry is live.
    fn evict_oldest_non_live(&mut self, is_live_id: impl Fn(&str) -> bool) -> bool {
        let pos = self.order.iter().position(|cid| {
            self.entries
                .get(cid)
                .is_none_or(|e| !is_live_id(&e.recording_id))
        });
        let Some(idx) = pos else {
            return false;
        };
        if let Some(cid) = self.order.remove(idx) {
            self.entries.remove(&cid);
        }
        true
    }
}

#[derive(Default)]
struct Table {
    slots: Vec<Arc<JobSlot>>,
    leftovers: Vec<Leftover>,
    /// Per-session FIFO dedupe buckets (bounded by MAX_CONNECTIONS * MAX_DEDUPE_PER_SESSION;
    /// dropped with the session in `forget_owner`).
    dedupe: HashMap<String, SessionDedupe>,
}

pub(crate) struct RecordHost {
    cfg: RecordConfig,
    /// `(deniedReason, detail)` when the group cannot be served.
    unavailable: Option<(&'static str, String)>,
    dir: PathBuf,
    /// The directory `flock`; dropped at host shutdown.
    dir_lock: Mutex<Option<std::fs::File>>,
    /// Set at host shutdown: no new recording starts afterwards.
    closed: AtomicBool,
    table: Mutex<Table>,
}

fn lock<T: ?Sized>(m: &Mutex<T>) -> MutexGuard<'_, T> {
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

fn new_host_recording_id() -> Result<String, RpcError> {
    let mut b = [0u8; 16];
    getrandom::fill(&mut b).map_err(|_| {
        err(
            ErrorCode::Internal,
            "record.start",
            "internal",
            "no randomness",
        )
    })?;
    let hex: String = b.iter().map(|x| format!("{x:02x}")).collect();
    Ok(hex)
}

#[allow(clippy::too_many_arguments)] // one field per idempotency input
fn hash_params(
    target_kind: &str,
    target_id: &str,
    video: bool,
    system_audio: bool,
    mic: bool,
    cursor: CursorMode,
    pointer: PointerSource,
    limits: &RecordLimits,
) -> u64 {
    let mut h: u64 = 0xcbf2_9ce4_8422_2325;
    let mut feed = |bytes: &[u8]| {
        for &b in bytes {
            h ^= b as u64;
            h = h.wrapping_mul(0x0100_0000_01b3);
        }
        h ^= 0xff;
        h = h.wrapping_mul(0x0100_0000_01b3);
    };
    feed(target_kind.as_bytes());
    feed(target_id.as_bytes());
    let cursor_byte = match cursor {
        CursorMode::Embedded => 0u8,
        CursorMode::Separate => 1u8,
        CursorMode::Both => 2u8,
    };
    feed(&[
        u8::from(video),
        u8::from(system_audio),
        u8::from(mic),
        cursor_byte,
        u8::from(pointer == PointerSource::Virtual),
    ]);
    feed(&limits.max_duration_s.to_le_bytes());
    feed(&limits.max_bytes.to_le_bytes());
    feed(&limits.min_free_bytes.to_le_bytes());
    h
}

/// Free bytes for unprivileged writers on the filesystem holding `dir`.
fn free_bytes(dir: &Path) -> Option<u64> {
    #[cfg(unix)]
    {
        use std::os::unix::ffi::OsStrExt;
        let c = std::ffi::CString::new(dir.as_os_str().as_bytes()).ok()?;
        let mut st: libc::statvfs = unsafe { std::mem::zeroed() };
        if unsafe { libc::statvfs(c.as_ptr(), &mut st) } != 0 {
            return None;
        }
        #[allow(clippy::unnecessary_cast)]
        Some((st.f_bavail as u64).saturating_mul(st.f_frsize as u64))
    }
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Storage::FileSystem::GetDiskFreeSpaceExW;
        use windows::core::PCWSTR;
        let w: Vec<u16> = dir.as_os_str().encode_wide().chain(Some(0)).collect();
        let mut avail = 0u64;
        unsafe {
            GetDiskFreeSpaceExW(PCWSTR(w.as_ptr()), Some(&mut avail), None, None).ok()?;
        }
        Some(avail)
    }
    #[cfg(all(not(unix), not(windows)))]
    {
        let _ = dir;
        None
    }
}

fn utc_now() -> String {
    let secs = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0) as i64;
    let (days, rem) = (secs.div_euclid(86_400), secs.rem_euclid(86_400));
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

fn patch_manifest(dir: &Path, key: &str, val: Value) -> std::io::Result<()> {
    #[cfg(unix)]
    {
        use std::ffi::CString;
        use std::io::{Read, Write};
        use std::os::fd::{AsRawFd, FromRawFd, OwnedFd};
        use std::os::unix::ffi::OsStrExt;

        let dir_c = CString::new(dir.as_os_str().as_bytes())
            .map_err(|_| std::io::Error::new(std::io::ErrorKind::InvalidInput, "invalid dir"))?;
        let dir_raw = unsafe {
            libc::open(
                dir_c.as_ptr(),
                libc::O_RDONLY | libc::O_DIRECTORY | libc::O_NOFOLLOW | libc::O_CLOEXEC,
            )
        };
        if dir_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let dir_fd = unsafe { OwnedFd::from_raw_fd(dir_raw) };
        let manifest_c = CString::new("manifest.json").unwrap();
        let rd_raw = unsafe {
            libc::openat(
                dir_fd.as_raw_fd(),
                manifest_c.as_ptr(),
                libc::O_RDONLY | libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC,
            )
        };
        if rd_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut rd_file = unsafe { std::fs::File::from_raw_fd(rd_raw) };
        if !rd_file.metadata()?.file_type().is_file() {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "manifest is not a regular file",
            ));
        }
        let mut buf = Vec::new();
        rd_file.read_to_end(&mut buf)?;
        drop(rd_file);

        let mut v: Value = serde_json::from_slice(&buf)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let Some(o) = v.as_object_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "manifest is not an object",
            ));
        };
        o.insert(key.into(), val);
        let out = serde_json::to_vec_pretty(&v).unwrap_or_default();

        let tmp_name = format!(
            ".manifest.json.{}.tmp",
            monio_native_core::protocol::random_hex(8)
        );
        let tmp_c = CString::new(tmp_name.as_str()).unwrap();
        let wr_raw = unsafe {
            libc::openat(
                dir_fd.as_raw_fd(),
                tmp_c.as_ptr(),
                libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW | libc::O_CLOEXEC,
                0o600 as libc::c_uint,
            )
        };
        if wr_raw < 0 {
            return Err(std::io::Error::last_os_error());
        }
        let mut wr_file = unsafe { std::fs::File::from_raw_fd(wr_raw) };
        if let Err(e) = wr_file.write_all(&out).and_then(|()| wr_file.sync_all()) {
            drop(wr_file);
            unsafe { libc::unlinkat(dir_fd.as_raw_fd(), tmp_c.as_ptr(), 0) };
            return Err(e);
        }
        drop(wr_file);
        let rn = unsafe {
            libc::renameat(
                dir_fd.as_raw_fd(),
                tmp_c.as_ptr(),
                dir_fd.as_raw_fd(),
                manifest_c.as_ptr(),
            )
        };
        if rn != 0 {
            let e = std::io::Error::last_os_error();
            unsafe { libc::unlinkat(dir_fd.as_raw_fd(), tmp_c.as_ptr(), 0) };
            return Err(e);
        }
        Ok(())
    }
    #[cfg(windows)]
    {
        use std::io::{Read, Write};
        use std::os::windows::fs::OpenOptionsExt;
        use std::os::windows::io::AsRawHandle;
        use windows::Win32::Foundation::HANDLE;
        use windows::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, FILE_ATTRIBUTE_REPARSE_POINT, FILE_FLAG_OPEN_REPARSE_POINT,
            GetFileInformationByHandle,
        };

        let p = dir.join("manifest.json");
        // P3-1: open with FILE_FLAG_OPEN_REPARSE_POINT so the handle check inspects the entry
        // itself rather than following a symlink/junction to its target. Note: cloud-placeholder
        // files also carry FILE_ATTRIBUTE_REPARSE_POINT (acceptable for private local recording dirs).
        let mut f = std::fs::OpenOptions::new()
            .read(true)
            .custom_flags(FILE_FLAG_OPEN_REPARSE_POINT.0)
            .open(&p)?;
        let mut info = BY_HANDLE_FILE_INFORMATION::default();
        unsafe {
            GetFileInformationByHandle(HANDLE(f.as_raw_handle()), &mut info)
                .map_err(|e| std::io::Error::other(e.to_string()))?;
        }
        if info.dwFileAttributes & FILE_ATTRIBUTE_REPARSE_POINT.0 != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "manifest must not be a reparse point",
            ));
        }
        let mut buf = Vec::new();
        f.read_to_end(&mut buf)?;
        drop(f);
        let mut v: Value = serde_json::from_slice(&buf)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
        let Some(o) = v.as_object_mut() else {
            return Err(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "manifest is not an object",
            ));
        };
        o.insert(key.into(), val);
        let tmp = dir.join(format!(
            ".manifest.json.{}.tmp",
            monio_native_core::protocol::random_hex(8)
        ));
        let mut tf = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&tmp)?;
        let out = serde_json::to_vec_pretty(&v).unwrap_or_default();
        if let Err(e) = tf.write_all(&out).and_then(|()| tf.sync_all()) {
            drop(tf);
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        drop(tf);
        if let Err(e) = std::fs::rename(&tmp, &p) {
            let _ = std::fs::remove_file(&tmp);
            return Err(e);
        }
        Ok(())
    }
    #[cfg(all(not(unix), not(windows)))]
    {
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
        let tmp = dir.join(format!(
            ".manifest.json.{}.tmp",
            monio_native_core::protocol::random_hex(8)
        ));
        std::fs::write(&tmp, serde_json::to_vec_pretty(&v).unwrap_or_default())?;
        std::fs::rename(&tmp, &p)
    }
}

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

    fn effective_max_concurrent(&self) -> usize {
        let backend_cap = self
            .cfg
            .backend
            .as_ref()
            .map(|b| b.max_concurrency())
            .unwrap_or(1);
        self.cfg.limits.max_concurrent.min(backend_cap).max(1) as usize
    }

    fn has_indicator(&self) -> bool {
        self.cfg.indicator.is_some() || self.cfg.detailed_indicator.is_some()
    }

    fn check_setup(&mut self, cfg_given: bool) -> Option<(&'static str, String)> {
        if !cfg_given || (self.cfg.provider.is_none() && self.cfg.backend.is_none()) {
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
            #[cfg(unix)]
            let created = {
                use std::os::unix::fs::DirBuilderExt;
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
        if !self.has_indicator() {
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
        let mut t = lock(&self.table);
        for p in list_recoverable(&self.dir).unwrap_or_default() {
            // P3-4: sweep stale temp files left by crashed manifest patches.
            if let Ok(entries) = std::fs::read_dir(&p) {
                for entry in entries.flatten() {
                    if let Some(name) = entry.file_name().to_str()
                        && name.starts_with(".manifest.json.")
                        && name.ends_with(".tmp")
                        && entry.file_type().is_ok_and(|ft| ft.is_file())
                    {
                        let _ = std::fs::remove_file(entry.path());
                    }
                }
            }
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
        v["provider"] = json!(self.cfg.provider_name);
        v["simulated"] = json!(self.cfg.simulated);
        v["indicator"] = json!(self.has_indicator());
        v["maxConcurrent"] = json!(self.effective_max_concurrent());
        v["adoptPartial"] = json!("notSupported");
        if let Some((r, d)) = &self.unavailable {
            v["reason"] = json!(r);
            v["detail"] = json!(d);
        }
    }

    fn is_live(s: RecordState) -> bool {
        !s.is_terminal() && s != RecordState::Idle
    }

    fn emit_ind_update(&self, update: &IndicatorUpdate) -> Result<(), RecordError> {
        if let Some(h) = &self.cfg.indicator {
            emit_indicator(h, update.event)?;
        }
        if let Some(dh) = &self.cfg.detailed_indicator {
            emit_indicator_detail(dh, update)?;
        }
        Ok(())
    }

    fn indicate_inner(&self, r: &mut JobInner, ev: IndicatorEvent) -> Result<(), RecordError> {
        r.seq += 1;
        self.emit_ind_update(&IndicatorUpdate {
            recording_id: r.id.clone(),
            owner: r.owner.clone(),
            event: ev,
            seq: r.seq,
            video: r.video,
            system_audio: r.system_audio,
            mic: r.mic,
        })
    }

    fn stop_reason(why: &str) -> Option<RecordReason> {
        match why {
            "requested" => Some(RecordReason::Requested),
            "maxDuration" => Some(RecordReason::MaxDuration),
            "maxBytes" => Some(RecordReason::MaxBytes),
            "diskLow" => Some(RecordReason::DiskLow),
            "limitReached" => Some(RecordReason::LimitReached),
            "sessionEnded" => Some(RecordReason::SessionEnded),
            "hostExit" => Some(RecordReason::HostExit),
            "sourceLost" => Some(RecordReason::SourceLost),
            "sourceFailed" => Some(RecordReason::SourceFailed),
            "startTimeout" => Some(RecordReason::StartTimeout),
            "writerFailed" => Some(RecordReason::WriterFailed),
            "crash" => Some(RecordReason::Crash),
            _ => None,
        }
    }

    fn settle_inner(
        &self,
        r: &mut JobInner,
        out: Result<RecordOutcome, RecordError>,
        why: &'static str,
    ) {
        r.paused_since = None;
        r.finalizing = false;
        match out {
            Ok(o) => {
                r.state = o.state;
                let provider_reason = o.reason.filter(|x| *x != RecordReason::Requested);
                r.reason = Some(provider_reason.map(|x| x.as_str()).unwrap_or(why));
                if provider_reason.is_none() && why != "requested" && o.state == RecordState::Done {
                    // Fallback for legacy/external providers whose stop ignores `reason`, and
                    // host-only reasons (e.g. `indicatorFailed`) with no `RecordReason` variant.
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

    /// Finalize one slot outside `self.table`. Safe for concurrent stop calls (`fin_cond` joins).
    fn finalize_slot(&self, slot: &JobSlot, why: &'static str) {
        let (handle, mut ind) = {
            let mut g = lock(&slot.inner);
            while g.finalizing {
                g = slot.fin_cond.wait(g).unwrap_or_else(|p| p.into_inner());
            }
            if !Self::is_live(g.state) {
                return;
            }
            g.finalizing = true;
            g.state = RecordState::Finalizing;
            g.seq += 1;
            let update = IndicatorUpdate {
                recording_id: g.id.clone(),
                owner: g.owner.clone(),
                event: IndicatorEvent::Stopping,
                seq: g.seq,
                video: g.video,
                system_audio: g.system_audio,
                mic: g.mic,
            };
            (g.handle.clone(), update)
        };
        let _ = self.emit_ind_update(&ind);
        let out = match handle {
            Some(h) => match Self::stop_reason(why) {
                Some(reason) => h.stop_with_reason(reason),
                None => h.stop(),
            },
            None => Err(RecordError::Unsupported),
        };
        let end_seq = {
            let mut g = lock(&slot.inner);
            self.settle_inner(&mut g, out, why);
            g.seq += 1;
            slot.fin_cond.notify_all();
            g.seq
        };
        ind.event = IndicatorEvent::Ended;
        ind.seq = end_seq;
        let _ = self.emit_ind_update(&ind);
    }

    fn poll_slots(&self, slots: &[Arc<JobSlot>]) {
        let now = self.cfg.clock.now_ms();
        for slot in slots {
            enum Action {
                None,
                CollectEnded(Option<JobHandle>),
                FinalizeLimit,
            }
            let act = {
                let g = lock(&slot.inner);
                if !Self::is_live(g.state) || g.finalizing || g.handle.is_none() {
                    Action::None
                } else {
                    let h = g.handle.clone();
                    let wall_cap = g.limits.max_duration_s.saturating_mul(2000);
                    let over_wall = now.saturating_sub(g.started_ms) > wall_cap;
                    drop(g);
                    let st = h.as_ref().map(|j| j.state()).unwrap_or(RecordState::Failed);
                    if st.is_terminal() || st == RecordState::Idle {
                        Action::CollectEnded(h)
                    } else if over_wall {
                        Action::FinalizeLimit
                    } else {
                        Action::None
                    }
                }
            };
            match act {
                Action::None => {}
                Action::CollectEnded(Some(h)) => {
                    let out = h.stop();
                    let ind = {
                        let mut g = lock(&slot.inner);
                        if !Self::is_live(g.state) {
                            continue;
                        }
                        self.settle_inner(&mut g, out, "limitReached");
                        g.seq += 1;
                        slot.fin_cond.notify_all();
                        IndicatorUpdate {
                            recording_id: g.id.clone(),
                            owner: g.owner.clone(),
                            event: IndicatorEvent::Ended,
                            seq: g.seq,
                            video: g.video,
                            system_audio: g.system_audio,
                            mic: g.mic,
                        }
                    };
                    let _ = self.emit_ind_update(&ind);
                }
                Action::CollectEnded(None) => {}
                Action::FinalizeLimit => self.finalize_slot(slot, "limitReached"),
            }
        }
    }

    pub(crate) fn release_dir_lock(&self) {
        self.closed.store(true, Ordering::SeqCst);
        drop(lock(&self.dir_lock).take());
    }

    pub(crate) fn tick(&self) {
        if !self.available() {
            return;
        }
        let slots: Vec<Arc<JobSlot>> = lock(&self.table).slots.clone();
        self.poll_slots(&slots);
    }

    pub(crate) fn session_ended(&self, session: &str) {
        if !self.available() {
            return;
        }
        let slots: Vec<Arc<JobSlot>> = lock(&self.table)
            .slots
            .iter()
            .filter(|s| s.owner == session)
            .cloned()
            .collect();
        for s in &slots {
            lock(&s.inner).cancelled = true;
            self.finalize_slot(s, "sessionEnded");
        }
    }

    pub(crate) fn forget_owner(&self, session: &str) {
        if !self.available() {
            return;
        }
        let mine: Vec<Arc<JobSlot>> = {
            let mut t = lock(&self.table);
            let (m, rest): (Vec<Arc<JobSlot>>, Vec<Arc<JobSlot>>) = std::mem::take(&mut t.slots)
                .into_iter()
                .partition(|s| s.owner == session);
            t.slots = rest;
            t.dedupe.remove(session);
            m
        };
        for s in &mine {
            lock(&s.inner).cancelled = true;
            self.finalize_slot(s, "sessionEnded");
        }
        if !mine.is_empty() {
            let mut t = lock(&self.table);
            for s in mine {
                let g = lock(&s.inner);
                if g.state != RecordState::Idle {
                    t.leftovers.push(Leftover {
                        id: g.id.clone(),
                        kind: "unreleased",
                        state: g.state.as_str(),
                    });
                }
            }
        }
    }

    pub(crate) fn host_exit(&self) {
        self.closed.store(true, Ordering::SeqCst);
        if !self.available() {
            return;
        }
        let slots = lock(&self.table).slots.clone();
        for s in &slots {
            lock(&s.inner).cancelled = true;
            self.finalize_slot(s, "hostExit");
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

    fn state_json(&self, r: &JobInner) -> Value {
        let mut v = json!({
            "recordingId": r.id,
            "state": r.state.as_str(),
            "reason": r.reason,
            "cursor": r.cursor.as_str(),
            "pointer": r.pointer.as_str(),
            "eventSeq": r.seq,
            "simulated": self.cfg.simulated,
            "limits": {
                "maxDurationS": r.limits.max_duration_s,
                "maxBytes": r.limits.max_bytes,
                "minFreeBytes": r.limits.min_free_bytes
            }
        });
        if let Some(o) = &r.outcome {
            v["durationMs"] = json!(o.duration_ms);
        }
        v
    }

    /// Whether `session` owns a live recording whose pointer track takes virtual locations (`pointer: virtual`).
    #[cfg_attr(not(feature = "input-control"), allow(dead_code))]
    pub(crate) fn owns_virtual(&self, session: &str) -> bool {
        let slots = lock(&self.table).slots.clone();
        slots.iter().any(|s| {
            let g = lock(&s.inner);
            g.owner == session && g.pointer == PointerSource::Virtual && Self::is_live(g.state)
        })
    }

    /// Writes one successful action of `session` into every live virtual-pointer recording that SESSION owns and
    /// that shows the acted window (a window recording of exactly `window_id`, or a display recording; the recorder
    /// drops locations outside its display). Another session's recordings are never touched. Returns the outcome
    /// for the caller: `written`, `paused`, `outsideTarget`, `otherTarget` (no owned recording shows this window)
    /// or `failed`. Never fails the action itself.
    #[cfg_attr(not(feature = "input-control"), allow(dead_code))]
    pub(crate) fn virtual_pointer(
        &self,
        session: &str,
        window_id: &str,
        a: &VirtualPointerAction,
    ) -> &'static str {
        let slots = lock(&self.table).slots.clone();
        let mut out = "otherTarget";
        for s in slots {
            let h = {
                let g = lock(&s.inner);
                if g.owner != session
                    || g.pointer != PointerSource::Virtual
                    || !Self::is_live(g.state)
                    || g.finalizing
                    || (g.target_kind == "window" && g.target_id != window_id)
                {
                    continue;
                }
                match g.handle.clone() {
                    Some(h) => h,
                    None => continue,
                }
            };
            let r = match h.virtual_pointer(a) {
                Ok(n) if n > 0 => "written",
                Ok(_) => "paused",
                Err(RecordError::OutsideTarget) => "outsideTarget",
                Err(_) => "failed",
            };
            // The most useful single word: anything written wins over a refusal.
            if out != "written" {
                out = r;
            }
        }
        out
    }

    /// `record.start`. The ONLY caller of `RecorderProvider::start` (`lock(&prov).start(spec)`).
    pub(crate) fn start_recording(
        &self,
        c: &Caller,
        p: &Value,
        resolve: &TargetResolverFn<'_>,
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
        let cursor = match p.get("cursor") {
            None | Some(Value::Null) => CursorMode::Embedded,
            Some(Value::String(s)) => CursorMode::parse(s)
                .ok_or_else(|| bad("badParams", "cursor must be embedded, separate, or both"))?,
            Some(_) => {
                return Err(bad(
                    "badParams",
                    "cursor must be embedded, separate, or both",
                ));
            }
        };
        if !video && cursor != CursorMode::Embedded {
            return Err(bad("badParams", "cursor needs a video track"));
        }
        let pointer = match p.get("pointer") {
            None | Some(Value::Null) => PointerSource::Sampled,
            Some(Value::String(s)) => PointerSource::parse(s)
                .ok_or_else(|| bad("badParams", "pointer must be sampled or virtual"))?,
            Some(_) => return Err(bad("badParams", "pointer must be sampled or virtual")),
        };
        // Virtual pointer locations replace the real cursor: only a clean video (cursor `separate`) can take them.
        if pointer == PointerSource::Virtual && cursor != CursorMode::Separate {
            return Err(bad(
                "virtualPointerNeedsSeparateCursor",
                "pointer virtual needs cursor separate",
            ));
        }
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
        let client_req_id = match p.get("clientRequestId") {
            None | Some(Value::Null) => None,
            Some(Value::String(s)) if !s.is_empty() && s.len() <= 128 => Some(s.clone()),
            _ => {
                return Err(bad(
                    "badParams",
                    "clientRequestId must be a non-empty string",
                ));
            }
        };

        let (target_id, target_kind) = if video {
            if let Some(t) = p.get("target").and_then(Value::as_str) {
                resolve(t)?
            } else if let Some(d) = p.get("displayId").and_then(Value::as_str) {
                resolve(&format!("display:{d}"))?
            } else {
                return Err(bad("badParams", "missing string `target`"));
            }
        } else {
            (String::new(), "")
        };

        let lim = |k: &str| -> Result<Option<u64>, RpcError> {
            match p.get(k) {
                None | Some(Value::Null) => Ok(None),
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

        let params_hash = hash_params(
            target_kind,
            &target_id,
            video,
            system_audio,
            mic,
            cursor,
            pointer,
            &limits,
        );

        let now = self.cfg.clock.now_ms();
        let max_concurrent = self.effective_max_concurrent();

        // Snapshot slots briefly to poll finished jobs outside table lock.
        let existing_slots = lock(&self.table).slots.clone();
        self.poll_slots(&existing_slots);

        let slot = {
            let mut t = lock(&self.table);
            if self.closed.load(Ordering::SeqCst) {
                return Err(
                    RpcError::new(ErrorCode::Stopped, S, "host is shutting down")
                        .reason("hostExit"),
                );
            }
            if let Some(ref cid) = client_req_id
                && let Some(prev) = t.dedupe.get(c.session).and_then(|b| b.entries.get(cid))
            {
                if prev.params_hash != params_hash {
                    return Err(err(
                        ErrorCode::Conflict,
                        S,
                        "wrongState",
                        "clientRequestId already used with different parameters",
                    ));
                }
                if let Some(existing_slot) = t.slots.iter().find(|s| {
                    s.owner == c.session
                        && (s.id == prev.recording_id || lock(&s.inner).id == prev.recording_id)
                }) {
                    let existing_slot = existing_slot.clone();
                    drop(t);
                    let g = lock(&existing_slot.inner);
                    return Ok(self.state_json(&g));
                }
            }

            let live = t
                .slots
                .iter()
                .filter(|s| {
                    let g = lock(&s.inner);
                    Self::is_live(g.state)
                })
                .count();
            if live >= max_concurrent {
                return Err(err(
                    ErrorCode::Busy,
                    S,
                    "alreadyRecording",
                    "maximum concurrent recordings active on this host",
                ));
            }
            // P2-10: enforce per-session dedupe capacity BEFORE reserving a slot; only non-live
            // entries may be evicted (oldest-first). If all entries are live, refuse with resourceLimit.
            if let Some(ref cid) = client_req_id {
                let Table { slots, dedupe, .. } = &mut *t;
                let bucket = dedupe.entry(c.session.to_string()).or_default();
                if !bucket.entries.contains_key(cid)
                    && bucket.entries.len() >= MAX_DEDUPE_PER_SESSION
                {
                    let evicted = bucket.evict_oldest_non_live(|rid| {
                        slots.iter().any(|s| {
                            if s.owner != c.session {
                                return false;
                            }
                            let g = lock(&s.inner);
                            (s.id == rid || g.id == rid) && Self::is_live(g.state)
                        })
                    });
                    if !evicted {
                        return Err(err(
                            ErrorCode::ResourceLimit,
                            S,
                            "limitReached",
                            "too many live clientRequestId entries in this session",
                        ));
                    }
                }
            }
            let rec_id = new_host_recording_id()?;
            let slot = Arc::new(JobSlot {
                id: rec_id.clone(),
                owner: c.session.to_string(),
                inner: Mutex::new(JobInner {
                    id: rec_id.clone(),
                    owner: c.session.to_string(),
                    handle: None,
                    partial_dir: None,
                    video,
                    system_audio,
                    mic,
                    cursor,
                    pointer,
                    target_id: target_id.clone(),
                    target_kind: if video { target_kind } else { "" },
                    state: RecordState::Starting,
                    reason: None,
                    seq: 0,
                    started_ms: now,
                    paused_since: None,
                    limits,
                    outcome: None,
                    cancelled: false,
                    finalizing: false,
                }),
                fin_cond: Condvar::new(),
            });
            t.slots.push(slot.clone());
            if let Some(ref cid) = client_req_id {
                t.dedupe.entry(c.session.to_string()).or_default().insert(
                    cid.clone(),
                    DedupeEntry {
                        params_hash,
                        recording_id: rec_id,
                    },
                );
            }
            slot
        };

        let cleanup_reservation = || {
            let mut t = lock(&self.table);
            t.slots.retain(|s| s.id != slot.id);
            if let Some(ref cid) = client_req_id
                && let Some(bucket) = t.dedupe.get_mut(c.session)
            {
                bucket.remove(cid);
            }
        };

        if let Err(e) = secure_dir_check(&self.dir) {
            cleanup_reservation();
            return Err(rpc(&e, S));
        }
        if free_bytes(&self.dir).is_none_or(|f| f < limits.min_free_bytes) {
            cleanup_reservation();
            return Err(err(
                ErrorCode::ResourceLimit,
                S,
                "diskLow",
                "free space is below the recording floor",
            ));
        }

        {
            let mut g = lock(&slot.inner);
            g.seq += 1;
            let ind = IndicatorUpdate {
                recording_id: g.id.clone(),
                owner: g.owner.clone(),
                event: IndicatorEvent::Start,
                seq: g.seq,
                video: g.video,
                system_audio: g.system_audio,
                mic: g.mic,
            };
            if let Err(e) = self.emit_ind_update(&ind) {
                drop(g);
                cleanup_reservation();
                return Err(rpc(&e, S));
            }
        }

        let spec = RecordSpec {
            recording_id: Some(slot.id.clone()),
            target_id,
            target_kind: if video {
                target_kind.into()
            } else {
                String::new()
            },
            video,
            system_audio,
            mic,
            cursor,
            pointer,
            limits,
            output_dir: self.dir.clone(),
        };

        let start_res: Result<(Option<String>, PathBuf, JobHandle), RecordError> =
            if let Some(backend) = &self.cfg.backend {
                backend.begin(spec).map(|(actual_id, partial, h)| {
                    (Some(actual_id), partial, JobHandle::Concurrent(h))
                })
            } else if let Some(prov) = &self.cfg.provider {
                let prov = prov.clone();
                // SOLE CALL SITE of RecorderProvider::start (test record_one_call_site.rs).
                let res = lock(&prov).start(spec);
                res.map(|h| {
                    (
                        Some(h.id.clone()),
                        h.partial_dir.clone(),
                        JobHandle::Legacy(prov, h),
                    )
                })
            } else {
                Err(RecordError::Unsupported)
            };

        let (actual_id_opt, partial_dir, handle) = match start_res {
            Ok(res) => res,
            Err(e) => {
                let ind = {
                    let mut g = lock(&slot.inner);
                    g.state = RecordState::Failed;
                    g.seq += 1;
                    IndicatorUpdate {
                        recording_id: g.id.clone(),
                        owner: g.owner.clone(),
                        event: IndicatorEvent::Ended,
                        seq: g.seq,
                        video: g.video,
                        system_audio: g.system_audio,
                        mic: g.mic,
                    }
                };
                let _ = self.emit_ind_update(&ind);
                cleanup_reservation();
                return Err(rpc(&e, S));
            }
        };

        let new_state = handle.state();
        let revoked = {
            let mut g = lock(&slot.inner);
            // If legacy SyntheticRecorder or provider chose its own counter id, sync it cleanly.
            if let Some(actual_id) = actual_id_opt
                && actual_id != g.id
            {
                g.id = actual_id.clone();
            }
            g.handle = Some(handle);
            g.partial_dir = Some(partial_dir);
            g.state = new_state;
            g.cancelled || !c.writable.load(Ordering::SeqCst) || self.closed.load(Ordering::SeqCst)
        };

        // Sync outer Slot / Dedupe id if a legacy provider returned a custom id.
        {
            let final_id = lock(&slot.inner).id.clone();
            if final_id != slot.id
                && let Some(ref cid) = client_req_id
            {
                let mut t = lock(&self.table);
                if let Some(d) = t
                    .dedupe
                    .get_mut(c.session)
                    .and_then(|b| b.entries.get_mut(cid))
                {
                    d.recording_id = final_id;
                }
            }
        }

        if revoked {
            self.finalize_slot(&slot, "sessionEnded");
            return Err(
                RpcError::new(ErrorCode::Stopped, S, "session stopped").reason("sessionStopped")
            );
        }

        let g = lock(&slot.inner);
        Ok(self.state_json(&g))
    }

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

        let snapshot_slots = lock(&self.table).slots.clone();
        self.poll_slots(&snapshot_slots);

        if method == "record.list" {
            let t = lock(&self.table);
            let mine: Vec<Value> = t
                .slots
                .iter()
                .filter(|s| s.owner == c.session)
                .map(|s| self.state_json(&lock(&s.inner)))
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

        let id_arg = match p.get("recordingId").and_then(Value::as_str) {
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

        let slot = {
            let t = lock(&self.table);
            match id_arg {
                Some(id) => t
                    .slots
                    .iter()
                    .find(|s| s.owner == c.session && lock(&s.inner).id == id)
                    .cloned(),
                None => {
                    let live_mine: Vec<&Arc<JobSlot>> = t
                        .slots
                        .iter()
                        .filter(|s| s.owner == c.session && Self::is_live(lock(&s.inner).state))
                        .collect();
                    if live_mine.len() > 1 {
                        return Err(err(
                            ErrorCode::BadRequest,
                            method,
                            "badParams",
                            "recordingId is required when multiple concurrent recordings are active",
                        ));
                    }
                    t.slots
                        .iter()
                        .rfind(|s| s.owner == c.session)
                        .cloned()
                }
            }
            .ok_or_else(|| not_found(method))?
        };

        match method {
            "record.state" => {
                let g = lock(&slot.inner);
                Ok(self.state_json(&g))
            }
            "record.pause" | "record.resume" => {
                let pause = method == "record.pause";
                let handle = {
                    let g = lock(&slot.inner);
                    if pause && g.state != RecordState::Recording
                        || !pause && g.state != RecordState::Paused
                    {
                        return Err(err(
                            ErrorCode::Conflict,
                            method,
                            "wrongState",
                            &format!("recording is {}", g.state.as_str()),
                        ));
                    }
                    g.handle.clone().ok_or_else(|| not_found(method))?
                };
                if pause {
                    handle.pause().map_err(|e| rpc(&e, method))?;
                } else {
                    handle.resume().map_err(|e| rpc(&e, method))?;
                }
                let st = handle.state();
                let ind_res = {
                    let mut g = lock(&slot.inner);
                    g.state = st;
                    g.paused_since = pause.then(|| self.cfg.clock.now_ms());
                    self.indicate_inner(
                        &mut g,
                        if pause {
                            IndicatorEvent::Pause
                        } else {
                            IndicatorEvent::Resume
                        },
                    )
                };
                if let Err(e) = ind_res {
                    self.finalize_slot(&slot, "indicatorFailed");
                    return Err(rpc(&e, method));
                }
                let g = lock(&slot.inner);
                Ok(self.state_json(&g))
            }
            "record.stop" => {
                let action = {
                    let g = lock(&slot.inner);
                    match g.state {
                        s if s.is_terminal() => 0,
                        RecordState::Recording | RecordState::Paused | RecordState::Finalizing => 1,
                        other => {
                            return Err(err(
                                ErrorCode::Conflict,
                                method,
                                "wrongState",
                                &format!("recording is {}", other.as_str()),
                            ));
                        }
                    }
                };
                if action == 1 {
                    self.finalize_slot(&slot, "requested");
                }
                let g = lock(&slot.inner);
                Ok(self.state_json(&g))
            }
            "record.release" => {
                let rec_id = {
                    let g = lock(&slot.inner);
                    if g.state != RecordState::Done {
                        return Err(err(
                            ErrorCode::Conflict,
                            method,
                            "wrongState",
                            &format!("recording is {}", g.state.as_str()),
                        ));
                    }
                    let dir = final_dir(&self.dir, &g.id);
                    if !own_child(&self.dir, &dir)
                        || g.outcome.as_ref().map(|o| &o.dir) != Some(&dir)
                    {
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
                    g.id.clone()
                };
                let dir = final_dir(&self.dir, &rec_id);
                let mut t = lock(&self.table);
                t.slots.retain(|s| s.id != slot.id);
                Ok(json!({
                    "recordingId": rec_id,
                    "dir": dir,
                    "manifest": dir.join("manifest.json"),
                    "released": true
                }))
            }
            "record.discard" => {
                let (rec_id, dir) = {
                    let g = lock(&slot.inner);
                    if !g.state.is_terminal() {
                        return Err(err(
                            ErrorCode::Conflict,
                            method,
                            "wrongState",
                            &format!("recording is {}", g.state.as_str()),
                        ));
                    }
                    let dir = g
                        .outcome
                        .as_ref()
                        .map(|o| o.dir.clone())
                        .or_else(|| g.partial_dir.clone())
                        .ok_or_else(|| not_found(method))?;
                    if !own_child(&self.dir, &dir) {
                        return Err(err(
                            ErrorCode::Internal,
                            method,
                            "storageUnavailable",
                            "the recording is not where the host left it",
                        ));
                    }
                    (g.id.clone(), dir)
                };
                std::fs::remove_dir_all(&dir).map_err(|_| {
                    err(
                        ErrorCode::Internal,
                        method,
                        "storageUnavailable",
                        "cannot delete the recording",
                    )
                })?;
                let mut t = lock(&self.table);
                t.slots.retain(|s| s.id != slot.id);
                Ok(json!({"recordingId": rec_id, "discarded": true}))
            }
            _ => Err(RpcError::new(
                ErrorCode::Unsupported,
                method,
                "unknown method",
            )),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn session_dedupe_evicts_only_oldest_non_live_and_refuses_when_all_live() {
        let mut d = SessionDedupe::default();
        for i in 0..MAX_DEDUPE_PER_SESSION {
            d.insert(
                format!("cid-{i}"),
                DedupeEntry {
                    params_hash: i as u64,
                    recording_id: format!("rec-{i}"),
                },
            );
        }
        // All live -> cannot evict.
        assert!(!d.evict_oldest_non_live(|_| true));
        assert_eq!(d.entries.len(), MAX_DEDUPE_PER_SESSION);
        assert!(d.entries.contains_key("cid-0"));

        // Mark only cid-3 non-live; cid-0..cid-2 stay intact and cid-3 is evicted.
        assert!(d.evict_oldest_non_live(|rid| rid != "rec-3"));
        assert!(!d.entries.contains_key("cid-3"));
        assert!(d.entries.contains_key("cid-0"));
        assert!(d.entries.contains_key("cid-1"));
        assert!(d.entries.contains_key("cid-2"));
        assert_eq!(d.entries.len(), MAX_DEDUPE_PER_SESSION - 1);
        assert_eq!(d.order.len(), MAX_DEDUPE_PER_SESSION - 1);

        // Removing an entry cleans both order and entries.
        d.remove("cid-0");
        assert!(!d.entries.contains_key("cid-0"));
        assert!(!d.order.iter().any(|k| k == "cid-0"));
    }

    #[cfg(unix)]
    #[test]
    fn patch_manifest_updates_regular_file_and_rejects_symlinks() {
        let base =
            std::env::temp_dir().join(format!("monio-patch-manifest-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("rec");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.json");
        std::fs::write(&manifest, br#"{"version":1,"state":"recording"}"#).unwrap();

        patch_manifest(&dir, "state", json!("stopped")).unwrap();
        let parsed: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        assert_eq!(parsed["state"], "stopped");

        // Symlinked directory must be rejected (O_DIRECTORY | O_NOFOLLOW).
        let dir_link = base.join("rec-link");
        std::os::unix::fs::symlink(&dir, &dir_link).unwrap();
        assert!(patch_manifest(&dir_link, "state", json!("bad")).is_err());

        // Symlinked manifest.json must be rejected (openat O_NOFOLLOW).
        let target = base.join("target.json");
        std::fs::write(&target, br#"{"version":1,"secret":"keep"}"#).unwrap();
        let sym_dir = base.join("sym-rec");
        std::fs::create_dir_all(&sym_dir).unwrap();
        std::os::unix::fs::symlink(&target, sym_dir.join("manifest.json")).unwrap();
        assert!(patch_manifest(&sym_dir, "secret", json!("overwritten")).is_err());
        let target_parsed: Value =
            serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
        assert_eq!(target_parsed["secret"], "keep");

        // Planted FIFO must fail immediately without blocking (P3-3 O_NONBLOCK).
        let fifo_dir = base.join("fifo-rec");
        std::fs::create_dir_all(&fifo_dir).unwrap();
        let fifo_c =
            std::ffi::CString::new(fifo_dir.join("manifest.json").to_str().unwrap()).unwrap();
        assert_eq!(unsafe { libc::mkfifo(fifo_c.as_ptr(), 0o600) }, 0);
        assert!(patch_manifest(&fifo_dir, "state", json!("bad")).is_err());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[cfg(windows)]
    #[test]
    fn patch_manifest_updates_regular_file_and_rejects_reparse_points() {
        let base =
            std::env::temp_dir().join(format!("monio-patch-manifest-win-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let dir = base.join("rec");
        std::fs::create_dir_all(&dir).unwrap();
        let manifest = dir.join("manifest.json");
        std::fs::write(&manifest, br#"{"version":1,"state":"recording"}"#).unwrap();

        patch_manifest(&dir, "state", json!("stopped")).unwrap();
        let parsed: Value = serde_json::from_slice(&std::fs::read(&manifest).unwrap()).unwrap();
        assert_eq!(parsed["state"], "stopped");

        // File symlink at manifest.json must be rejected via FILE_FLAG_OPEN_REPARSE_POINT +
        // FILE_ATTRIBUTE_REPARSE_POINT without modifying the symlink target.
        let target = base.join("target.json");
        std::fs::write(&target, br#"{"version":1,"secret":"keep"}"#).unwrap();
        let sym_dir = base.join("sym-rec");
        std::fs::create_dir_all(&sym_dir).unwrap();
        let sym_manifest = sym_dir.join("manifest.json");
        let sym_res = std::os::windows::fs::symlink_file(&target, &sym_manifest);
        match sym_res {
            Ok(()) => {
                println!(
                    "patch_manifest Windows test: symlink_file succeeded (exercising reparse-point rejection)"
                );
                let err = patch_manifest(&sym_dir, "secret", json!("overwritten"))
                    .expect_err("symlinked manifest.json must be rejected");
                assert_eq!(err.kind(), std::io::ErrorKind::InvalidInput);
                assert!(err.to_string().contains("reparse point"));
                let target_parsed: Value =
                    serde_json::from_slice(&std::fs::read(&target).unwrap()).unwrap();
                assert_eq!(target_parsed["secret"], "keep");
            }
            // Fail loudly unless caller explicitly opts into skipping on non-Dev-Mode accounts.
            Err(e)
                if e.raw_os_error() == Some(1314)
                    && std::env::var("MONIO_ALLOW_WINDOWS_SYMLINK_SKIP").as_deref() == Ok("1") =>
            {
                println!(
                    "patch_manifest Windows test: SKIPPED symlink_file leg (ERROR_PRIVILEGE_NOT_HELD=1314)"
                );
            }
            Err(e) => panic!(
                "symlink_file failed ({e}); enable Windows Developer Mode or set MONIO_ALLOW_WINDOWS_SYMLINK_SKIP=1"
            ),
        }

        // Unprivileged NTFS directory junction at manifest.json must also be rejected (either
        // PermissionDenied from opening a directory without FILE_FLAG_BACKUP_SEMANTICS or
        // InvalidInput from the reparse-point attribute check).
        let junc_target = base.join("junc-target");
        std::fs::create_dir_all(&junc_target).unwrap();
        let junc_dir = base.join("junc-rec");
        std::fs::create_dir_all(&junc_dir).unwrap();
        let junc_manifest = junc_dir.join("manifest.json");
        let st = std::process::Command::new("cmd")
            .args([
                "/C",
                "mklink",
                "/J",
                junc_manifest.to_str().unwrap(),
                junc_target.to_str().unwrap(),
            ])
            .status()
            .expect("spawn cmd mklink /J");
        assert!(st.success(), "mklink /J failed: {st}");
        let junc_err = patch_manifest(&junc_dir, "state", json!("bad"))
            .expect_err("junction at manifest.json must be rejected");
        assert!(
            matches!(
                junc_err.kind(),
                std::io::ErrorKind::PermissionDenied | std::io::ErrorKind::InvalidInput
            ),
            "unexpected junction error: {junc_err:?}"
        );

        let _ = std::fs::remove_dir_all(&base);
    }
}
