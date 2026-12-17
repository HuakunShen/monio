use monio_native_core::capture::{Hub, Provider};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{PermissionProbe, SyntheticProbe};
use monio_native_core::protocol::*;
use monio_native_core::wire::{self, MAX_FRAME};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 32;
const MAX_SUBS: usize = 8;
const MAX_ID_LEN: usize = 64;
const MAX_OPS: usize = 256;
const MAX_SOCKET_PATH: usize = 100; // sun_path is ~104 bytes

/// Stand-in for the host's local consent UI. Default is deny-all (no pixels).
#[derive(Clone, Debug)]
pub enum Approve {
    None,
    All,
    Apps(Vec<String>),
}

pub struct HostConfig {
    pub runtime_dir: PathBuf,
    pub approve: Approve,
    pub granted_capabilities: Vec<String>,
}

pub struct RunningHost {
    pub socket: PathBuf,
    pub token_path: PathBuf,
    pub hub: Arc<Hub>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _lock: std::fs::File, // exclusive flock held for the host's lifetime
}
impl RunningHost {
    pub fn shutdown(mut self) {
        self.stop_inner();
    }
    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = UnixStream::connect(&self.socket); // unblock accept
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
        // End every authenticated connection: sessions and captures die with the host.
        for st in self.shared.streams.lock().unwrap().values() {
            let _ = st.shutdown(std::net::Shutdown::Both);
        }
        let end = std::time::Instant::now() + Duration::from_secs(3);
        while self.shared.conns.load(Ordering::SeqCst) > 0 && std::time::Instant::now() < end {
            std::thread::sleep(Duration::from_millis(5));
        }
        // We still hold the flock, so these paths are ours.
        let _ = std::fs::remove_file(&self.socket);
        let _ = std::fs::remove_file(&self.token_path);
    }
}
impl Drop for RunningHost {
    fn drop(&mut self) {
        self.stop_inner();
    }
}

struct Session {
    id: String,
    generation: AtomicU64,
    writable: AtomicBool,
    approved: Mutex<HashSet<TargetRef>>,
    ops: Mutex<HashMap<String, (u64, Value)>>, // opId -> (params hash, result); bounded
}

struct Shared {
    streams: Mutex<HashMap<u64, UnixStream>>,
    next_conn: AtomicU64,
    hub: Arc<Hub>,
    token: String,
    approve: Approve,
    probe: Box<dyn PermissionProbe>,
    conns: AtomicU64,
    counters: Mutex<HashMap<(String, String), u64>>, // simulated fixture state
}

fn secure_dir(p: &Path) -> std::io::Result<()> {
    if !p.exists() {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(p)?;
    }
    let md = std::fs::symlink_metadata(p)?;
    if md.file_type().is_symlink() || !md.is_dir() {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir is not a plain directory",
        ));
    }
    if unsafe { libc::geteuid() } != std::os::unix::fs::MetadataExt::uid(&md) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::PermissionDenied,
            "runtime dir owned by another user",
        ));
    }
    std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o700))
}

pub fn start(cfg: HostConfig, provider: Arc<dyn Provider>) -> std::io::Result<RunningHost> {
    secure_dir(&cfg.runtime_dir)?;
    let socket = cfg.runtime_dir.join("host.sock");
    if socket.as_os_str().len() > MAX_SOCKET_PATH {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "socket path too long",
        ));
    }
    // Exclusive lifetime lock: only the holder may reclaim, bind, or unlink.
    let lock = std::fs::OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(cfg.runtime_dir.join("host.lock"))?;
    {
        use std::os::fd::AsRawFd;
        if unsafe { libc::flock(lock.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0 {
            return Err(std::io::Error::new(
                std::io::ErrorKind::AddrInUse,
                "a host is already running here",
            ));
        }
    }
    if socket.exists() {
        // We hold the lock, so any leftover socket is dead by construction.
        std::fs::remove_file(&socket)?;
    }
    let token = random_hex(32);
    let token_path = cfg.runtime_dir.join("host.token");
    let listener = UnixListener::bind(&socket)?;
    std::fs::set_permissions(&socket, std::fs::Permissions::from_mode(0o600))?;
    {
        // Publish the token only after a successful bind, atomically.
        use std::io::Write;
        let tmp = cfg.runtime_dir.join("host.token.tmp");
        let _ = std::fs::remove_file(&tmp);
        let mut f = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&tmp)?;
        f.write_all(token.as_bytes())?;
        std::fs::rename(&tmp, &token_path)?;
    }
    let hub = Hub::new(provider);
    let shared = Arc::new(Shared {
        streams: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
        hub: hub.clone(),
        token,
        approve: cfg.approve,
        probe: Box::new(SyntheticProbe {
            granted: cfg.granted_capabilities,
        }),
        conns: AtomicU64::new(0),
        counters: Mutex::new(HashMap::new()),
    });
    let shared_for_host = shared.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    let thread = std::thread::spawn(move || {
        for conn in listener.incoming() {
            if stop2.load(Ordering::SeqCst) {
                break;
            }
            let Ok(c) = conn else { continue };
            if shared.conns.fetch_add(1, Ordering::SeqCst) as usize >= MAX_CONNECTIONS {
                shared.conns.fetch_sub(1, Ordering::SeqCst);
                continue; // drop: over the global limit
            }
            let sh = shared.clone();
            let cid = sh.next_conn.fetch_add(1, Ordering::SeqCst);
            if let Ok(clone) = c.try_clone() {
                sh.streams.lock().unwrap().insert(cid, clone);
            }
            std::thread::spawn(move || {
                // A panic must not leak the slot, stream registration, or session.
                let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&sh, c)));
                sh.streams.lock().unwrap().remove(&cid);
                sh.conns.fetch_sub(1, Ordering::SeqCst);
            });
        }
    });
    Ok(RunningHost {
        socket,
        token_path,
        hub,
        shared: shared_for_host,
        stop,
        thread: Some(thread),
        _lock: lock,
    })
}

fn peer_uid(s: &UnixStream) -> Option<u32> {
    use std::os::fd::AsRawFd;
    #[cfg(target_os = "macos")]
    unsafe {
        let (mut u, mut g) = (0, 0);
        (libc::getpeereid(s.as_raw_fd(), &mut u, &mut g) == 0).then_some(u)
    }
    #[cfg(target_os = "linux")]
    unsafe {
        let mut c: libc::ucred = std::mem::zeroed();
        let mut l = std::mem::size_of::<libc::ucred>() as libc::socklen_t;
        (libc::getsockopt(
            s.as_raw_fd(),
            libc::SOL_SOCKET,
            libc::SO_PEERCRED,
            &mut c as *mut _ as *mut _,
            &mut l,
        ) == 0)
            .then_some(c.uid)
    }
    #[cfg(not(any(target_os = "macos", target_os = "linux")))]
    {
        let _ = s;
        None
    }
}

fn reply(c: &mut UnixStream, id: &Value, r: Result<Value, RpcError>) -> bool {
    let body = match r {
        Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
        Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e.to_json()}),
    };
    let b = serde_json::to_vec(&body).unwrap();
    wire::write_frame(c, &b).is_ok()
}

fn handle(sh: &Arc<Shared>, mut c: UnixStream) {
    if peer_uid(&c) != Some(unsafe { libc::geteuid() }) {
        return;
    }
    let _ = c.set_read_timeout(Some(Duration::from_secs(10))); // hello must arrive promptly
    let mut authed = false;
    let mut session: Option<Arc<Session>> = None;
    while let Ok(Some(frame)) = wire::read_frame(&mut c) {
        let req: Value = match serde_json::from_slice(&frame) {
            Ok(v) => v,
            Err(_) => break,
        };
        let (Some(method), id) = (
            req.get("method").and_then(Value::as_str),
            req.get("id").cloned(),
        ) else {
            break;
        };
        let Some(id) = id.filter(|i| i.is_string() || i.is_number()) else {
            break;
        };
        if req.get("jsonrpc") != Some(&json!("2.0")) || req.is_array() {
            break;
        }
        // The handler is strictly serial (one in-flight request), so no id set is kept.
        if id.to_string().len() > MAX_ID_LEN + 2 {
            break;
        }
        let params = req.get("params").cloned().unwrap_or(json!({}));
        let res = if !authed && method != "host.hello" {
            Err(RpcError::new(
                ErrorCode::NotAuthorized,
                "auth",
                "hello required first",
            ))
        } else {
            dispatch(sh, method, params, &mut authed, &mut session, &mut c)
        };
        let fatal = !authed; // failed hello closes the connection
        if !reply(&mut c, &id, res) || fatal {
            break;
        }
        if authed {
            let _ = c.set_read_timeout(None);
        }
    }
    // EOF, protocol error, or stop: the control connection owns the session.
    if let Some(s) = session {
        s.writable.store(false, Ordering::SeqCst);
        sh.hub.release_session(&s.id);
    }
}

fn need_session(s: &Option<Arc<Session>>) -> Result<Arc<Session>, RpcError> {
    s.clone().ok_or_else(|| {
        RpcError::new(ErrorCode::NotAuthorized, "session", "session.open required")
            .next("session.open")
    })
}
fn param<'a>(p: &'a Value, k: &str) -> Result<&'a str, RpcError> {
    p.get(k).and_then(Value::as_str).ok_or_else(|| {
        RpcError::new(
            ErrorCode::BadRequest,
            "params",
            format!("missing string `{k}`"),
        )
    })
}
fn ct_eq(a: &str, b: &str) -> bool {
    a.len() == b.len() && a.bytes().zip(b.bytes()).fold(0, |x, (p, q)| x | (p ^ q)) == 0
}

fn dispatch(
    sh: &Arc<Shared>,
    method: &str,
    p: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    _c: &mut UnixStream,
) -> Result<Value, RpcError> {
    match method {
        "host.hello" => {
            let h: Hello = serde_json::from_value(p)
                .map_err(|e| RpcError::new(ErrorCode::BadRequest, "hello", e.to_string()))?;
            if !ct_eq(&h.token, &sh.token) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "hello",
                    "bad credentials",
                ));
            }
            if h.major != PROTOCOL_MAJOR {
                return Err(RpcError::new(
                    ErrorCode::VersionMismatch,
                    "hello",
                    format!("host speaks major {PROTOCOL_MAJOR}"),
                )
                .next("upgrade"));
            }
            *authed = true;
            let (name, sim) = sh.hub.provider_name();
            Ok(serde_json::to_value(HelloResult {
                major: PROTOCOL_MAJOR,
                minor: PROTOCOL_MINOR.min(h.minor),
                host_epoch: sh.hub.host_epoch.clone(),
                features: vec![format!(
                    "capture.{name}{}",
                    if sim { ".simulated" } else { "" }
                )],
                limits: Limits {
                    max_frame_bytes: MAX_FRAME,
                    max_subscriptions_per_session: MAX_SUBS,
                    max_in_flight_reads: 1,
                },
            })
            .unwrap())
        }
        "host.health" => Ok(json!({"ok": true, "hostEpoch": sh.hub.host_epoch,
            "physicalCaptures": sh.hub.physical_captures_running(), "connections": sh.conns.load(Ordering::SeqCst)})),
        "session.open" => {
            if session.is_some() {
                return Err(RpcError::new(
                    ErrorCode::Busy,
                    "session.open",
                    "connection already has a session",
                ));
            }
            let s = Arc::new(Session {
                id: random_hex(8),
                generation: AtomicU64::new(1),
                writable: AtomicBool::new(true),
                approved: Mutex::new(HashSet::new()),
                ops: Mutex::new(HashMap::new()),
            });
            let out = json!({"session": s.id, "generation": 1});
            *session = Some(s);
            Ok(out)
        }
        "session.stop" => {
            let s = need_session(session)?;
            s.writable.store(false, Ordering::SeqCst); // close the write gate first
            let g = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let released = sh.hub.release_session(&s.id);
            Ok(json!({"stopped": true, "generation": g, "releasedSubscriptions": released}))
        }
        "session.close" => {
            let s = need_session(session)?;
            s.writable.store(false, Ordering::SeqCst);
            sh.hub.release_session(&s.id);
            *session = None;
            Ok(json!({"closed": true}))
        }
        "permissions.check" => {
            Ok(serde_json::to_value(sh.probe.check(param(&p, "capability")?)).unwrap())
        }
        "targets.list" => {
            let s = need_session(session)?;
            // Unapproved targets expose no title; app name only.
            let v: Vec<_> = sh
                .hub
                .list(&s.id)
                .into_iter()
                .map(|(r, d)| TargetInfo {
                    target: r,
                    kind: "window".into(),
                    app: d.app,
                    geometry_revision: d.geometry_revision,
                    title: None,
                })
                .collect();
            Ok(json!({"targets": v}))
        }
        "targets.pick" => {
            let s = need_session(session)?;
            let r = TargetRef(param(&p, "target")?.into());
            let d = sh.hub.resolve(&s.id, &r)?;
            let ok = match &sh.approve {
                Approve::All => true,
                Approve::None => false,
                Approve::Apps(a) => a.contains(&d.app),
            };
            if !ok {
                return Err(RpcError::new(
                    ErrorCode::ConsentNeeded,
                    "targets.pick",
                    "user has not approved this target",
                )
                .next("showHostConsent"));
            }
            s.approved.lock().unwrap().insert(r.clone());
            Ok(serde_json::to_value(sh.hub.info(&s.id, &r, true)?).unwrap())
        }
        "capture.subscribe" => {
            let s = need_session(session)?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "capture.subscribe",
                    "session stopped",
                ));
            }
            let r = TargetRef(param(&p, "target")?.into());
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.subscribe",
                    "target not approved for this session",
                )
                .next("targets.pick"));
            }
            let mine = sh.hub.session_subscription_count(&s.id);
            if mine >= MAX_SUBS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "capture.subscribe",
                    "too many subscriptions",
                ));
            }
            let fps = p.get("maxFps").and_then(Value::as_u64).unwrap_or(30) as u32;
            let sub = sh.hub.subscribe(&s.id, &r, fps)?;
            Ok(
                json!({"subscription": sub.id(), "streamEpoch": 1, "queueLimit": 1, "delivery": "latest"}),
            )
        }
        "capture.latest" | "capture.next" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.read",
                    "unknown subscription",
                )); // never reveal other sessions'
            }
            let sub = sh.hub.subscription(sid).ok_or_else(|| {
                RpcError::new(ErrorCode::NotFound, "capture.read", "subscription gone")
            })?;
            // Re-validate the source at read time: closed or replaced => stale, no pixels.
            sh.hub.resolve(&s.id, sub.target())?;
            let frame = if method == "capture.latest" {
                sub.latest().map(|(m, pl)| (m, pl, 0))
            } else {
                let ms = p
                    .get("timeoutMs")
                    .and_then(Value::as_u64)
                    .unwrap_or(1000)
                    .min(10_000);
                sub.take(Duration::from_millis(ms))
            };
            // Re-check after any wait: a frame that raced a close/replace is not returned.
            sh.hub.resolve(&s.id, sub.target())?;
            let (mut meta, pl, dropped) = frame.ok_or_else(|| {
                RpcError::new(ErrorCode::FreshUnavailable, "capture.read", "no frame yet")
                    .retryable()
            })?;
            meta.dropped_before = dropped;
            Ok(serde_json::to_value(FrameReply {
                meta,
                payload_b64: b64(&pl),
            })
            .unwrap())
        }
        "capture.unsubscribe" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "capture.unsubscribe",
                    "unknown subscription",
                ));
            }
            Ok(json!({"released": sh.hub.unsubscribe(sid)}))
        }
        "action.commit" => {
            // SIMULATED fixture action: "blue"/"green" counter +1 on a synthetic target.
            let s = need_session(session)?;
            let op = param(&p, "opId")?.to_string();
            let fp = {
                use std::hash::{Hash, Hasher};
                let mut h = std::collections::hash_map::DefaultHasher::new();
                p.to_string().hash(&mut h);
                h.finish()
            };
            if op.len() > MAX_ID_LEN {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "action.commit",
                    "opId too long",
                ));
            }
            if let Some((f, res)) = s.ops.lock().unwrap().get(&op) {
                return if *f == fp {
                    Ok(res.clone())
                } else {
                    Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "action.commit",
                        "opId reused with different parameters",
                    ))
                };
            }
            let gen_req = p.get("generation").and_then(Value::as_u64).unwrap_or(0);
            // Last check before dispatch: gate, generation, target, approval.
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "action.commit",
                    "session stopped; nothing dispatched",
                ));
            }
            if gen_req != s.generation.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "action.commit",
                    "stale generation",
                ));
            }
            let r = TargetRef(param(&p, "target")?.into());
            if !s.approved.lock().unwrap().contains(&r) {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "action.commit",
                    "target not approved",
                ));
            }
            let d = sh.hub.resolve(&s.id, &r)?;
            let color = param(&p, "color")?.to_string();
            if color != "blue" && color != "green" {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "action.commit",
                    "color must be blue|green",
                ));
            }
            if s.ops.lock().unwrap().len() >= MAX_OPS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "action.commit",
                    "op cache full",
                ));
            }
            let n = {
                let mut m = sh.counters.lock().unwrap();
                let e = m.entry((d.id.clone(), color.clone())).or_insert(0);
                *e += 1;
                *e
            };
            let res = json!({"ack": "dispatched", "opId": op, "color": color, "counter": n, "simulated": true});
            s.ops.lock().unwrap().insert(op, (fp, res.clone()));
            Ok(res)
        }
        _ => Err(RpcError::new(
            ErrorCode::Unsupported,
            "rpc",
            "unknown method",
        )),
    }
}
