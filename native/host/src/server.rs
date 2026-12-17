use crate::options::HostOptions;
use crate::transport::{self, Listener, Stream};
use monio_native_core::capture::{Hub, Provider};
use monio_native_core::error::{ErrorCode, RpcError};
use monio_native_core::permissions::{PermissionProbe, SyntheticProbe};
use monio_native_core::protocol::*;
use monio_native_core::wire::{self, MAX_FRAME};
use serde_json::{Value, json};
use std::collections::{HashMap, HashSet};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

const MAX_CONNECTIONS: usize = 32;
const MAX_SUBS: usize = 8;
const MAX_ID_LEN: usize = 64;
const MAX_OPS: usize = 256;
#[cfg_attr(windows, allow(dead_code))]
const MAX_TICKETS: usize = 64;
#[cfg_attr(windows, allow(dead_code))]
const MAX_DATA_PER_SESSION: usize = 4;
/// Hard cap for one raw data-channel frame; a larger one is dropped (the reader gets an error header).
#[cfg_attr(windows, allow(dead_code))]
const MAX_DATA_FRAME: usize = 64 * 1024 * 1024;
const STALE_AFTER_MS: u64 = 2000;

/// Stand-in for the host's local consent UI. Default is deny-all (no pixels).
#[derive(Clone, Debug)]
pub enum Approve {
    None,
    All,
    Apps(Vec<String>),
}

/// Decides which of the requested capabilities a session may have: `(client label, requested) -> allowed`.
/// The label is self-declared and untrusted. A panic denies everything (fail closed).
/// (kernel-observed peer, self-declared client label, capabilities still requested) -> capabilities allowed.
pub type SessionPolicy =
    Arc<dyn Fn(&crate::peer::PeerInfo, &str, &[String]) -> Vec<String> + Send + Sync>;

pub struct HostConfig {
    pub runtime_dir: PathBuf,
    pub approve: Approve,
    pub granted_capabilities: Vec<String>,
    /// Embedder-supplied token (e.g. passed over an inherited fd). When set, NO token file is written.
    pub token: Option<String>,
    /// Total time allowed for hello (ms); 0 = default 10 000.
    pub preauth_ms: u64,
    /// Session lease in ms, renewed by every authenticated call; 0 = default 15 minutes.
    pub lease_ms: u64,
    /// Optional per-session approval (user prompt, app policy) applied on top of `granted_capabilities`.
    pub session_policy: Option<SessionPolicy>,
    /// Refuse the legacy bearer-token hello; only the HMAC challenge handshake authenticates.
    pub require_challenge: bool,
    /// macOS: code-signing requirement the connecting process must satisfy (audit-token based), e.g.
    /// `identifier "one.monio.m02probe"`. Checked right after the same-uid check; failure closes the connection.
    pub peer_requirement: Option<String>,
}

pub struct RunningHost {
    pub socket: PathBuf,
    pub token_path: PathBuf,
    pub hub: Arc<Hub>,
    shared: Arc<Shared>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
    _lock: transport::Lock, // exclusive lock held for the host's lifetime
}
impl RunningHost {
    /// Host-side hard stop of one session; does not wait for the client or any blocked read.
    pub fn stop_session(&self, id: &str) -> bool {
        let s = self.shared.sessions.lock().unwrap().get(id).cloned();
        s.map(|s| stop_now(&self.shared, &s)).is_some()
    }
    /// Host-side global stop: every session's write gate closes and its captures release.
    pub fn stop_all(&self) -> usize {
        let all: Vec<Arc<Session>> = self
            .shared
            .sessions
            .lock()
            .unwrap()
            .values()
            .cloned()
            .collect();
        all.iter().for_each(|s| stop_now(&self.shared, s));
        all.len()
    }
    pub fn shutdown(mut self) {
        self.stop_inner();
    }
    fn stop_inner(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        transport::wake_listener(&self._lock, &self.socket); // unblock accept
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
    caps: HashSet<String>,
    released: std::sync::atomic::AtomicUsize,
    ops: Mutex<HashMap<String, (u64, Value)>>, // opId -> (params hash, result); bounded
    lease_until: Mutex<std::time::Instant>,
    hard_until: std::time::Instant, // a lease can be renewed, never past this
    /// Attached data connections; closed when the session stops.
    data_streams: Mutex<Vec<(u64, Stream)>>,
}

struct Shared {
    streams: Mutex<HashMap<u64, Stream>>,
    next_conn: AtomicU64,
    hub: Arc<Hub>,
    token: String,
    approve: Approve,
    host_caps: Vec<String>,
    preauth: Duration,
    /// Pre-auth deadlines watched by ONE thread: (deadline, stream, authed flag).
    deadlines: Mutex<Vec<(std::time::Instant, Stream, Arc<AtomicBool>)>>,
    lease: Duration,
    policy: Option<SessionPolicy>,
    require_challenge: bool,
    peer_requirement: Option<String>,
    sessions: Mutex<HashMap<String, Arc<Session>>>,
    /// One-time data-channel tickets: ticket -> (session id, subscription id, expiry).
    tickets: Mutex<HashMap<String, (String, String, std::time::Instant)>>,
    #[cfg(all(windows, test))]
    test_bypass_data_gate_nc: AtomicBool,
    probe: Box<dyn PermissionProbe>,
    conns: AtomicU64,
    counters: Mutex<HashMap<(String, String), u64>>, // simulated fixture state
}

#[cfg(not(windows))]
const fn data_channel_disabled_on_windows(_sh: &Shared) -> bool {
    false
}

#[cfg(all(windows, not(test)))]
#[allow(dead_code)]
const fn data_channel_disabled_on_windows(_sh: &Shared) -> bool {
    true
}

#[cfg(all(windows, test))]
fn data_channel_disabled_on_windows(sh: &Shared) -> bool {
    !sh.test_bypass_data_gate_nc.load(Ordering::SeqCst)
}

/// Starts a host with default [`HostOptions`].
pub fn start(cfg: HostConfig, provider: Arc<dyn Provider>) -> std::io::Result<RunningHost> {
    start_with(cfg, provider, HostOptions::default())
}

/// Starts a host. `opts` is checked before any file, socket or thread is created.
pub fn start_with(
    cfg: HostConfig,
    provider: Arc<dyn Provider>,
    opts: HostOptions,
) -> std::io::Result<RunningHost> {
    let HostOptions {} = opts; // exhaustive: a new field does not compile until it is handled here
    let (socket, mut lock) = transport::prepare_endpoint(&cfg.runtime_dir)?;
    if cfg.token.as_ref().is_some_and(|t| t.len() < 32) {
        return Err(std::io::Error::new(
            std::io::ErrorKind::InvalidInput,
            "token must be at least 32 bytes",
        ));
    }
    let token = cfg.token.clone().unwrap_or_else(|| random_hex(32));
    let write_token_file = cfg.token.is_none();
    let token_path = cfg.runtime_dir.join("host.token");
    let listener: Listener = transport::bind_listener(&mut lock, &socket)?;
    if write_token_file {
        // Publish the token only after a successful bind, atomically.
        transport::write_token_file(&cfg.runtime_dir, &token_path, &token)?;
    }
    let hub = Hub::new(provider);
    let shared = Arc::new(Shared {
        streams: Mutex::new(HashMap::new()),
        next_conn: AtomicU64::new(1),
        hub: hub.clone(),
        token,
        approve: cfg.approve,
        host_caps: cfg.granted_capabilities.clone(),
        policy: cfg.session_policy,
        deadlines: Mutex::new(Vec::new()),
        tickets: Mutex::new(HashMap::new()),
        #[cfg(all(windows, test))]
        test_bypass_data_gate_nc: AtomicBool::new(false),
        require_challenge: cfg.require_challenge,
        peer_requirement: cfg.peer_requirement,
        lease: Duration::from_millis(if cfg.lease_ms == 0 {
            15 * 60_000
        } else {
            cfg.lease_ms.min(3_600_000) // clamp: avoids Instant overflow, 1 h max lease
        }),
        preauth: Duration::from_millis(if cfg.preauth_ms == 0 {
            10_000
        } else {
            cfg.preauth_ms
        }),
        sessions: Mutex::new(HashMap::new()),
        probe: Box::new(SyntheticProbe {
            granted: cfg.granted_capabilities,
        }),
        conns: AtomicU64::new(0),
        counters: Mutex::new(HashMap::new()),
    });
    let shared_for_host = shared.clone();
    let stop = Arc::new(AtomicBool::new(false));
    let stop2 = stop.clone();
    // Pre-auth deadline watcher: closes connections that have not authenticated in time and forgets
    // finished ones (their handler dropped its flag, so only this list still holds it).
    {
        let (sh, stop) = (shared.clone(), stop.clone());
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(Duration::from_millis(50));
                let now = std::time::Instant::now();
                sh.deadlines.lock().unwrap().retain(|(due, stream, flag)| {
                    if Arc::strong_count(flag) == 1 || flag.load(Ordering::SeqCst) {
                        return false; // connection ended or authenticated
                    }
                    if now >= *due {
                        let _ = stream.shutdown(std::net::Shutdown::Both);
                        return false;
                    }
                    true
                });
            }
        });
    }
    // Lease reaper: an idle client holding a capture must lose it without sending anything.
    {
        let (sh, stop) = (shared.clone(), stop.clone());
        let tick = (sh.lease / 4).clamp(Duration::from_millis(10), Duration::from_millis(500));
        std::thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                std::thread::sleep(tick);
                let now = std::time::Instant::now();
                let all: Vec<_> = sh.sessions.lock().unwrap().values().cloned().collect();
                for s in all {
                    if now > *s.lease_until.lock().unwrap() && s.writable.load(Ordering::SeqCst) {
                        stop_now(&sh, &s);
                    }
                }
            }
        });
    }
    let socket_for_accept = socket.clone();
    let token_for_accept = token_path.clone();
    let thread = std::thread::spawn(move || {
        accept_loop(
            listener.incoming(),
            shared,
            stop2,
            socket_for_accept,
            token_for_accept,
        );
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

fn accept_loop<I>(
    incoming: I,
    shared: Arc<Shared>,
    stop2: Arc<AtomicBool>,
    #[cfg_attr(not(windows), allow(unused_variables))] socket_for_accept: PathBuf,
    #[cfg_attr(not(windows), allow(unused_variables))] token_for_accept: PathBuf,
) where
    I: Iterator<Item = std::io::Result<Stream>>,
{
    for conn in incoming {
        if stop2.load(Ordering::SeqCst) {
            break;
        }
        let c = match conn {
            Ok(c) => c,
            #[cfg(windows)]
            Err(e) if e.kind() == std::io::ErrorKind::ConnectionAborted => {
                // Terminal Windows pool listener failure (e.g. pool thread panicked or stopped):
                // stop the host immediately so endpoint/token do not outlive the listener.
                if !stop2.swap(true, Ordering::SeqCst) {
                    for st in shared.streams.lock().unwrap().values() {
                        let _ = st.shutdown(std::net::Shutdown::Both);
                    }
                    let _ = std::fs::remove_file(&socket_for_accept);
                    let _ = std::fs::remove_file(&token_for_accept);
                }
                break;
            }
            Err(_) => {
                std::thread::sleep(Duration::from_millis(10)); // e.g. EMFILE / Unix ECONNABORTED: do not spin
                continue;
            }
        };
        if shared.conns.fetch_add(1, Ordering::SeqCst) as usize >= MAX_CONNECTIONS {
            shared.conns.fetch_sub(1, Ordering::SeqCst);
            continue; // drop: over the global limit
        }
        let sh = shared.clone();
        let cid = sh.next_conn.fetch_add(1, Ordering::SeqCst);
        match c.try_clone() {
            Ok(clone) => {
                sh.streams.lock().unwrap().insert(cid, clone);
            }
            Err(_) => {
                sh.conns.fetch_sub(1, Ordering::SeqCst);
                continue; // unregistered connections could not be closed at shutdown
            }
        }
        std::thread::spawn(move || {
            // A panic must not leak the slot, stream registration, or session.
            let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handle(&sh, c)));
            sh.streams.lock().unwrap().remove(&cid);
            sh.conns.fetch_sub(1, Ordering::SeqCst);
        });
    }
}

fn reply(c: &mut Stream, id: &Value, r: Result<Value, RpcError>) -> bool {
    let body = match r {
        Ok(v) => json!({"jsonrpc":"2.0","id":id,"result":v}),
        Err(e) => json!({"jsonrpc":"2.0","id":id,"error":e.to_json()}),
    };
    let mut b = serde_json::to_vec(&body).unwrap();
    if b.len() > MAX_FRAME {
        // Say so instead of dropping the connection (caller can lower maxWidth etc.).
        let e = RpcError::new(
            ErrorCode::ResourceLimit,
            "rpc.reply",
            "reply exceeds the frame limit",
        );
        b = serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"error":e.to_json()})).unwrap();
    }
    wire::write_frame(c, &b).is_ok()
}

/// Close the write gate and release captures (stop is terminal for this session; the
/// generation counter is bumped by the `session.stop` handler). Idempotent; never blocks.
fn stop_now(sh: &Arc<Shared>, s: &Arc<Session>) {
    s.writable.store(false, Ordering::SeqCst);
    s.released
        .fetch_add(sh.hub.release_session(&s.id), Ordering::SeqCst);
    for (_, d) in s.data_streams.lock().unwrap().drain(..) {
        let _ = d.shutdown(std::net::Shutdown::Both);
    }
}

struct Req {
    id: Value,
    method: String,
    params: Value,
}

fn handle(sh: &Arc<Shared>, mut c: Stream) {
    // One absolute deadline covers admission and hello.
    let due = std::time::Instant::now() + sh.preauth;
    if !transport::admit(&mut c, due) {
        return;
    }
    if !crate::peer::peer_allowed(&c, sh.peer_requirement.as_deref()) {
        return; // not the signed embedder we were told to serve
    }
    let peer_info = crate::peer::peer_info(&c);
    let _ = c.set_write_timeout(Some(Duration::from_secs(5))); // a non-reader cannot pin us
    let slot: Arc<Mutex<Option<Arc<Session>>>> = Arc::new(Mutex::new(None));
    let authed_flag = Arc::new(AtomicBool::new(false));
    if let Ok(c2) = c.try_clone() {
        // Total (not per-read) deadline for hello, so a byte-per-9s client cannot hold a slot.
        // One watcher thread serves every connection (no thread per connection).
        sh.deadlines
            .lock()
            .unwrap()
            .push((due, c2, authed_flag.clone()));
    }
    // Reader thread: parses requests and handles session.stop OUT OF BAND, so a stop
    // is never queued behind a blocked read on this connection.
    let (tx, rx) = std::sync::mpsc::sync_channel::<Req>(16);
    let reader = c.try_clone().ok().map(|mut rc| {
        let (slot, sh, flag) = (slot.clone(), sh.clone(), authed_flag.clone());
        std::thread::spawn(move || {
            while let Ok(Some(frame)) = wire::read_frame(&mut rc) {
                let Ok(req) = serde_json::from_slice::<Value>(&frame) else {
                    break;
                };
                let (Some(method), Some(id)) = (
                    req.get("method").and_then(Value::as_str).map(String::from),
                    req.get("id")
                        .cloned()
                        .filter(|i| i.is_string() || i.is_number()),
                ) else {
                    break;
                };
                if req.get("jsonrpc") != Some(&json!("2.0"))
                    || id.to_string().len() > MAX_ID_LEN + 2
                {
                    break;
                }
                if method == "data.attach" && !flag.load(Ordering::SeqCst) {
                    // This connection becomes a data connection: the reader thread serves it to the end.
                    let params = req.get("params").cloned().unwrap_or(json!({}));
                    serve_data(&sh, &mut rc, &id, &params, &flag);
                    break;
                }
                if method == "session.stop" {
                    let s = slot.lock().unwrap().clone();
                    if let Some(s) = s {
                        stop_now(&sh, &s);
                    }
                }
                let params = req.get("params").cloned().unwrap_or(json!({}));
                if tx.send(Req { id, method, params }).is_err() {
                    break;
                }
            }
        })
    });
    let mut authed = false;
    let mut challenge: Option<String> = None; // outstanding server nonce, single use
    let mut session: Option<Arc<Session>> = None;
    while let Ok(req) = rx.recv() {
        if let Some(s) = &session {
            // Lease: expired sessions are stopped (same path as EOF); live calls renew it.
            let now = std::time::Instant::now();
            let mut l = s.lease_until.lock().unwrap();
            if now > *l && s.writable.load(Ordering::SeqCst) {
                drop(l);
                stop_now(sh, s);
            } else if req.method != "host.hello" && req.method != "host.health" {
                *l = (now + sh.lease).min(s.hard_until);
            }
        }
        let res = if !authed && req.method != "host.hello" && req.method != "host.challenge" {
            Err(RpcError::new(
                ErrorCode::NotAuthorized,
                "auth",
                "hello required first",
            ))
        } else {
            dispatch(
                sh,
                &peer_info,
                &req.method,
                req.params,
                &mut authed,
                &mut session,
                &mut challenge,
            )
        };
        authed_flag.store(authed, Ordering::SeqCst);
        *slot.lock().unwrap() = session.clone();
        let fatal = !authed && req.method != "host.challenge"; // a failed hello closes the connection
        if !reply(&mut c, &req.id, res) || fatal {
            break;
        }
    }
    // EOF, protocol error, or stop: the control connection owns the session.
    let _ = c.shutdown(std::net::Shutdown::Both);
    drop(rx);
    if let Some(r) = reader {
        let _ = r.join();
    }
    if let Some(s) = slot.lock().unwrap().take().or(session) {
        stop_now(sh, &s);
        sh.sessions.lock().unwrap().remove(&s.id);
    }
}

/// Data connection: a JSON header frame, then exactly `len` raw bytes, per request. Pull model, so a slow
/// reader never queues frames (the hub already keeps only the latest) and never touches the control channel.
fn serve_data(sh: &Arc<Shared>, c: &mut Stream, id: &Value, p: &Value, authed: &AtomicBool) {
    let fail = |c: &mut Stream, e: RpcError| {
        let _ = wire::write_frame(
            c,
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"error":e.to_json()})).unwrap(),
        );
    };
    if data_channel_disabled_on_windows(sh) {
        return fail(
            c,
            RpcError::new(
                ErrorCode::Unsupported,
                "data.attach",
                "data channel requires W-S5b process-bound tickets on Windows",
            ),
        );
    }
    {
        let bad = || RpcError::new(ErrorCode::NotAuthorized, "data.attach", "bad ticket");
        let Some(ticket) = p.get("ticket").and_then(Value::as_str) else {
            return fail(c, bad());
        };
        // Single use: removed whether or not it turns out valid.
        let entry = sh.tickets.lock().unwrap().remove(ticket);
        let Some((sid, sub_id, exp)) = entry.filter(|e| e.2 > std::time::Instant::now()) else {
            return fail(c, bad());
        };
        let (Some(s), sub, asub) = (
            sh.sessions.lock().unwrap().get(&sid).cloned(),
            sh.hub.subscription(&sub_id),
            sh.hub.audio.get(&sub_id),
        ) else {
            return fail(c, bad());
        };
        if sub.is_none() && asub.is_none() {
            return fail(c, bad());
        }
        let _ = exp;
        if !s.writable.load(Ordering::SeqCst) {
            return fail(
                c,
                RpcError::new(ErrorCode::Stopped, "data.attach", "session stopped"),
            );
        }
        // Register for stop-time shutdown BEFORE confirming, then re-check, so a stop cannot slip between.
        let my_id = sh.next_conn.fetch_add(1, Ordering::SeqCst);
        {
            let mut ds = s.data_streams.lock().unwrap();
            if ds.len() >= MAX_DATA_PER_SESSION {
                drop(ds);
                return fail(
                    c,
                    RpcError::new(
                        ErrorCode::ResourceLimit,
                        "data.attach",
                        "too many data channels",
                    ),
                );
            }
            match c.try_clone() {
                Ok(cl) => ds.push((my_id, cl)),
                Err(_) => return,
            }
        }
        // Always forget our own registration when this connection ends (no fd kept until session stop).
        struct Forget<'a>(&'a Session, u64);
        impl Drop for Forget<'_> {
            fn drop(&mut self) {
                self.0
                    .data_streams
                    .lock()
                    .unwrap()
                    .retain(|(i, _)| *i != self.1);
            }
        }
        let _forget = Forget(&s, my_id);
        if !s.writable.load(Ordering::SeqCst) {
            return fail(
                c,
                RpcError::new(ErrorCode::Stopped, "data.attach", "session stopped"),
            );
        }
        authed.store(true, Ordering::SeqCst); // cancels the pre-auth deadline
        if !wire::write_frame(
            c,
            &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":id,"result":{"ok":true}})).unwrap(),
        )
        .is_ok()
        {
            return;
        }
        while let Ok(Some(frame)) = wire::read_frame(c) {
            let Ok(req) = serde_json::from_slice::<Value>(&frame) else {
                return;
            };
            let rid = req.get("id").cloned().unwrap_or(Value::Null);
            let rp = req.get("params").cloned().unwrap_or(json!({}));
            // Keep the control session's lease alive while it is being read through the data channel.
            {
                let mut l = s.lease_until.lock().unwrap();
                *l = (std::time::Instant::now() + sh.lease).min(s.hard_until);
            }
            if req.get("method").and_then(Value::as_str) == Some("data.readAudio") {
                // Audio is a FIFO, never latest-wins; a ticket for pictures cannot read audio and vice versa.
                let r = match &asub {
                    Some(a) => {
                        audio_read_checked(sh, &s, a, rp.get("timeoutMs").and_then(Value::as_u64))
                    }
                    None => Err(RpcError::new(
                        ErrorCode::BadRequest,
                        "data.readAudio",
                        "this data channel is not bound to an audio subscription",
                    )),
                };
                let sent = match r {
                    Ok((meta, pl)) => {
                        let h =
                            json!({"jsonrpc":"2.0","id":rid,"result":{"meta":meta,"len":pl.len()}});
                        wire::write_frame(c, &serde_json::to_vec(&h).unwrap()).is_ok()
                            && std::io::Write::write_all(c, &pl).is_ok()
                    }
                    Err(e) => wire::write_frame(
                        c,
                        &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                            .unwrap(),
                    )
                    .is_ok(),
                };
                if !sent || !s.writable.load(Ordering::SeqCst) {
                    return;
                }
                continue;
            }
            let Some(sub) = &sub else {
                let e = RpcError::new(
                    ErrorCode::BadRequest,
                    "data.read",
                    "this data channel is not bound to a capture subscription",
                );
                if wire::write_frame(
                    c,
                    &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()}))
                        .unwrap(),
                )
                .is_err()
                {
                    return;
                }
                continue;
            };
            let r = read_checked(
                sh,
                &s,
                sub,
                rp.get("latest").and_then(Value::as_bool).unwrap_or(false),
                rp.get("timeoutMs").and_then(Value::as_u64),
                rp.get("maxAgeMs").and_then(Value::as_u64),
            );
            let sent = match r {
                Ok((meta, pl)) if pl.len() <= MAX_DATA_FRAME => {
                    let h = json!({"jsonrpc":"2.0","id":rid,"result":{"meta":meta,"len":pl.len()}});
                    let ok = wire::write_frame(c, &serde_json::to_vec(&h).unwrap()).is_ok();
                    ok && std::io::Write::write_all(c, &pl).is_ok()
                }
                Ok(_) => wire::write_frame(
                    c,
                    &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":
                        RpcError::new(ErrorCode::ResourceLimit, "data.read", "frame exceeds the data-channel cap").to_json()}))
                    .unwrap(),
                )
                .is_ok(),
                Err(e) => wire::write_frame(
                    c,
                    &serde_json::to_vec(&json!({"jsonrpc":"2.0","id":rid,"error":e.to_json()})).unwrap(),
                )
                .is_ok(),
            };
            if !sent || !s.writable.load(Ordering::SeqCst) {
                return;
            }
        }
    }
}

/// Shared by `capture.next|latest` (base64 on the control channel) and the data channel (raw bytes).
/// Order matters: stop wins, the source is re-resolved before and after any wait, age is stamped last.
fn read_checked(
    sh: &Arc<Shared>,
    s: &Arc<Session>,
    sub: &monio_native_core::capture::Subscription,
    latest: bool,
    timeout_ms: Option<u64>,
    max_age_ms: Option<u64>,
) -> Result<(FrameMeta, Vec<u8>), RpcError> {
    let stopped = || RpcError::new(ErrorCode::Stopped, "capture.read", "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    // Re-validate the source at read time: closed or replaced => stale, no pixels.
    sh.hub.resolve(&s.id, sub.target())?;
    let frame = if latest {
        sub.latest().map(|(m, pl)| (m, pl, 0))
    } else {
        sub.take(Duration::from_millis(
            timeout_ms.unwrap_or(1000).min(10_000),
        ))
    };
    // Stop wins over everything else (it also purges this session's refs).
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    // Re-check after any wait: a frame that raced a close/replace is not returned.
    sh.hub.resolve(&s.id, sub.target())?;
    let (mut meta, pl, dropped) = frame.ok_or_else(|| {
        RpcError::new(ErrorCode::FreshUnavailable, "capture.read", "no frame yet").retryable()
    })?;
    meta.dropped_before = dropped;
    let born: u64 = meta.capture_monotonic_ns.parse().unwrap_or(0);
    meta.age_ms = monio_native_core::capture::now_ns().saturating_sub(born) / 1_000_000;
    // A frame is only "live" while recent; a heartbeat or old cache is never presented as fresh.
    meta.status = if meta.age_ms > STALE_AFTER_MS {
        "stale".into()
    } else {
        "live".into()
    };
    if let Some(max) = max_age_ms
        && meta.age_ms > max
    {
        return Err(RpcError::new(
            ErrorCode::StaleFrame,
            "capture.read",
            "newest frame is older than maxAgeMs",
        )
        .retryable());
    }
    Ok((meta, pl))
}

/// Next audio chunk of this subscriber's FIFO (waits up to `timeout_ms`, max 10 s). Stop wins.
#[cfg_attr(windows, allow(dead_code))]
fn audio_read_checked(
    sh: &Arc<Shared>,
    s: &Arc<Session>,
    sub: &monio_native_core::audio::AudioSubscription,
    timeout_ms: Option<u64>,
) -> Result<(monio_native_core::audio::AudioMeta, Vec<u8>), RpcError> {
    use monio_native_core::audio::{AUDIO_FORMAT, AudioMeta};
    let stopped = || RpcError::new(ErrorCode::Stopped, "audio.read", "session stopped");
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let got = sub.take(Duration::from_millis(
        timeout_ms.unwrap_or(1000).min(10_000),
    ));
    if !s.writable.load(Ordering::SeqCst) {
        return Err(stopped());
    }
    let Some((c, dropped)) = got else {
        return Err(if sub.is_closed() {
            RpcError::new(ErrorCode::NotFound, "audio.read", "subscription ended")
        } else {
            RpcError::new(ErrorCode::FreshUnavailable, "audio.read", "no audio yet").retryable()
        });
    };
    let age_ms = monio_native_core::capture::now_ns().saturating_sub(c.pts_ns) / 1_000_000;
    Ok((
        AudioMeta {
            host_epoch: sh.hub.host_epoch.clone(),
            seq: c.seq,
            pts_ns: c.pts_ns.to_string(),
            sample_rate: c.sample_rate,
            channels: c.channels,
            frames: c.frames,
            dropped_before: dropped,
            age_ms,
            format: AUDIO_FORMAT.into(),
        },
        c.payload,
    ))
}

fn require(s: &Session, cap: &str, stage: &str) -> Result<(), RpcError> {
    if s.caps.contains(cap) {
        return Ok(());
    }
    Err(RpcError::new(
        ErrorCode::NotAuthorized,
        stage,
        format!("capability {cap} was not granted to this session"),
    )
    .next("session.open"))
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
    peer_info: &crate::peer::PeerInfo,
    method: &str,
    p: Value,
    authed: &mut bool,
    session: &mut Option<Arc<Session>>,
    challenge: &mut Option<String>,
) -> Result<Value, RpcError> {
    match method {
        "host.challenge" => {
            if *authed {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "challenge",
                    "already authenticated",
                ));
            }
            let n = random_hex(32);
            *challenge = Some(n.clone());
            Ok(json!({"serverNonce": n}))
        }
        "host.hello" => {
            let h: Hello = serde_json::from_value(p)
                .map_err(|e| RpcError::new(ErrorCode::BadRequest, "hello", e.to_string()))?;
            let mut host_proof = None;
            let bad = || RpcError::new(ErrorCode::NotAuthorized, "hello", "bad credentials");
            match (&h.proof, &h.client_nonce) {
                (Some(pr), Some(cn)) => {
                    // The server nonce is single use: a replayed hello finds none.
                    let sn = challenge.take().ok_or_else(bad)?;
                    let want = monio_native_core::protocol::proof(
                        &sh.token,
                        "client",
                        &[&sn, cn, &h.client_name],
                    );
                    if !ct_eq(pr, &want) {
                        return Err(bad());
                    }
                    host_proof = Some(monio_native_core::protocol::proof(
                        &sh.token,
                        "host",
                        &[cn, &sn, &sh.hub.host_epoch],
                    ));
                }
                _ if sh.require_challenge || !ct_eq(&h.token, &sh.token) => return Err(bad()),
                _ => {}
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
                host_proof,
                features: {
                    let mut f = vec![format!(
                        "capture.{name}{}",
                        if sim { ".simulated" } else { "" }
                    )];
                    if sh.hub.provider_supports_audio() {
                        f.push(format!(
                            "audio.system{}",
                            if sim { ".simulated" } else { "" }
                        ));
                    }
                    f
                },
                limits: Limits {
                    max_frame_bytes: MAX_FRAME,
                    max_subscriptions_per_session: MAX_SUBS,
                    max_in_flight_reads: 1,
                },
            })
            .unwrap())
        }
        "host.health" => Ok(json!({"ok": true, "hostEpoch": sh.hub.host_epoch})),
        "session.open" => {
            if session.is_some() {
                return Err(RpcError::new(
                    ErrorCode::Busy,
                    "session.open",
                    "connection already has a session",
                ));
            }
            use monio_native_core::permissions::CAPABILITIES;
            // Always-available (no OS permission): enumerating and choosing targets.
            let allowed = |c: &str| {
                matches!(c, "metadata.list" | "target.select")
                    || sh.host_caps.iter().any(|g| g == c)
            };
            let requested: Vec<String> = match p.get("request") {
                None => vec!["metadata.list".into(), "target.select".into()],
                Some(v) => serde_json::from_value(v.clone()).map_err(|_| {
                    RpcError::new(
                        ErrorCode::BadRequest,
                        "session.open",
                        "request must be a string array",
                    )
                })?,
            };
            if requested.len() > 32
                || requested
                    .iter()
                    .any(|c| !CAPABILITIES.contains(&c.as_str()))
            {
                return Err(RpcError::new(
                    ErrorCode::BadRequest,
                    "session.open",
                    "unknown capability",
                ));
            }
            let (mut granted, mut denied): (Vec<String>, Vec<String>) =
                requested.into_iter().partition(|c| allowed(c));
            if let Some(pol) = sh.policy.as_ref().filter(|_| !granted.is_empty()) {
                let label = p.get("client").and_then(Value::as_str).unwrap_or("unknown");
                let label: String = label.chars().filter(|c| !c.is_control()).take(64).collect();
                let asked = granted.clone();
                let ok = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                    pol(peer_info, &label, &asked)
                }))
                .unwrap_or_default();
                // The policy can only narrow, never widen.
                let (keep, drop): (Vec<String>, Vec<String>) =
                    granted.drain(..).partition(|c| ok.contains(c));
                granted = keep;
                denied.extend(drop);
            }
            let s = Arc::new(Session {
                data_streams: Mutex::new(Vec::new()),
                id: random_hex(8),
                generation: AtomicU64::new(1),
                writable: AtomicBool::new(true),
                approved: Mutex::new(HashSet::new()),
                caps: granted.iter().cloned().collect(),
                released: std::sync::atomic::AtomicUsize::new(0),
                ops: Mutex::new(HashMap::new()),
                lease_until: Mutex::new(std::time::Instant::now() + sh.lease),
                hard_until: std::time::Instant::now() + sh.lease * 32,
            });
            let out =
                json!({"session": s.id, "generation": 1, "granted": granted, "denied": denied});
            sh.sessions.lock().unwrap().insert(s.id.clone(), s.clone());
            *session = Some(s);
            Ok(out)
        }
        "session.stop" => {
            let s = need_session(session)?;
            stop_now(sh, &s); // normally already done out of band by the reader thread
            let g = s.generation.fetch_add(1, Ordering::SeqCst) + 1;
            let released = s.released.swap(0, Ordering::SeqCst);
            Ok(json!({"stopped": true, "generation": g, "releasedSubscriptions": released}))
        }
        "session.close" => {
            let s = need_session(session)?;
            // Stop is terminal for the connection: a stopped session cannot be closed and
            // reopened to get a fresh write gate. The client must disconnect.
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "session.close",
                    "session was stopped; disconnect to start over",
                ));
            }
            stop_now(sh, &s);
            sh.sessions.lock().unwrap().remove(&s.id);
            *session = None;
            Ok(json!({"closed": true}))
        }
        "permissions.check" => {
            let cap = param(&p, "capability")?;
            let st = sh
                .hub
                .provider_permission(cap)
                .unwrap_or_else(|| sh.probe.check(cap));
            Ok(serde_json::to_value(st).unwrap())
        }
        "targets.list" => {
            let s = need_session(session)?;
            require(&s, "metadata.list", "targets.list")?;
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
            require(&s, "target.select", "targets.pick")?;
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
            require(&s, "screen.read", "capture.subscribe")?;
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
            // A stop that raced this subscribe must not leave a capture behind for a stopped session.
            if !s.writable.load(Ordering::SeqCst) {
                sh.hub.unsubscribe(sub.id());
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "capture.subscribe",
                    "session stopped",
                ));
            }
            Ok(
                json!({"subscription": sub.id(), "streamEpoch": sub.stream_epoch(), "queueLimit": 1, "delivery": "latest"}),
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
            let (meta, pl) = read_checked(
                sh,
                &s,
                &sub,
                method == "capture.latest",
                p.get("timeoutMs").and_then(Value::as_u64),
                p.get("maxAgeMs").and_then(Value::as_u64),
            )?;
            Ok(serde_json::to_value(FrameReply {
                meta,
                payload_b64: b64(&pl),
            })
            .unwrap())
        }
        "capture.dataChannel" => {
            let s = need_session(session)?;
            require(&s, "screen.read", "capture.dataChannel")?;
            if data_channel_disabled_on_windows(sh) {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "capture.dataChannel",
                    "data channel requires W-S5b process-bound tickets on Windows",
                ));
            }
            let sid = param(&p, "subscription")?;
            if sh.hub.session_of(sid).as_deref() != Some(&s.id)
                || !s.writable.load(Ordering::SeqCst)
            {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "capture.dataChannel",
                    "unknown subscription",
                ));
            }
            let mut t = sh.tickets.lock().unwrap();
            let now = std::time::Instant::now();
            t.retain(|_, v| v.2 > now);
            if t.len() >= MAX_TICKETS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "capture.dataChannel",
                    "too many outstanding tickets",
                ));
            }
            let ticket = random_hex(24);
            t.insert(
                ticket.clone(),
                (s.id.clone(), sid.to_string(), now + Duration::from_secs(10)),
            );
            Ok(json!({"ticket": ticket, "maxFrameBytes": MAX_DATA_FRAME, "expiresInMs": 10_000}))
        }
        "audio.subscribe" => {
            let s = need_session(session)?;
            require(&s, "audio.system", "audio.subscribe")?;
            if !s.writable.load(Ordering::SeqCst) {
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "audio.subscribe",
                    "session stopped",
                ));
            }
            if sh.hub.audio.session_count(&s.id) >= MAX_SUBS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "audio.subscribe",
                    "too many subscriptions",
                ));
            }
            let sub = sh.hub.audio_subscribe(&s.id)?;
            // A stop that raced this subscribe must not leave a capture behind for a stopped session.
            if !s.writable.load(Ordering::SeqCst) {
                sh.hub.audio.unsubscribe(sub.id());
                return Err(RpcError::new(
                    ErrorCode::Stopped,
                    "audio.subscribe",
                    "session stopped",
                ));
            }
            Ok(
                json!({"subscription": sub.id(), "queueLimitMs": monio_native_core::audio::QUEUE_CAP_MS,
                "delivery": "fifo", "format": monio_native_core::audio::AUDIO_FORMAT}),
            )
        }
        "audio.dataChannel" => {
            let s = need_session(session)?;
            require(&s, "audio.system", "audio.dataChannel")?;
            if data_channel_disabled_on_windows(sh) {
                return Err(RpcError::new(
                    ErrorCode::Unsupported,
                    "audio.dataChannel",
                    "data channel requires W-S5b process-bound tickets on Windows",
                ));
            }
            let sid = param(&p, "subscription")?;
            if sh.hub.audio.session_of(sid).as_deref() != Some(&s.id)
                || !s.writable.load(Ordering::SeqCst)
            {
                return Err(RpcError::new(
                    ErrorCode::NotAuthorized,
                    "audio.dataChannel",
                    "unknown subscription",
                ));
            }
            let mut t = sh.tickets.lock().unwrap();
            let now = std::time::Instant::now();
            t.retain(|_, v| v.2 > now);
            if t.len() >= MAX_TICKETS {
                return Err(RpcError::new(
                    ErrorCode::ResourceLimit,
                    "audio.dataChannel",
                    "too many outstanding tickets",
                ));
            }
            let ticket = random_hex(24);
            t.insert(
                ticket.clone(),
                (s.id.clone(), sid.to_string(), now + Duration::from_secs(10)),
            );
            Ok(json!({"ticket": ticket, "maxFrameBytes": MAX_DATA_FRAME, "expiresInMs": 10_000}))
        }
        "audio.unsubscribe" => {
            let s = need_session(session)?;
            let sid = param(&p, "subscription")?;
            if sh.hub.audio.session_of(sid).as_deref() != Some(&s.id) {
                return Err(RpcError::new(
                    ErrorCode::NotFound,
                    "audio.unsubscribe",
                    "unknown subscription",
                ));
            }
            Ok(json!({"released": sh.hub.audio.unsubscribe(sid)}))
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
            require(&s, "ui.act", "action.commit")?;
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

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn oversize_reply_becomes_resource_limit_not_a_dropped_connection() {
        let (mut a, mut b) = transport::test_pair().unwrap();
        let big = json!({"x": "y".repeat(MAX_FRAME)});
        assert!(reply(&mut a, &json!("1"), Ok(big)));
        let raw = wire::read_frame(&mut b).unwrap().unwrap();
        let v: Value = serde_json::from_slice(&raw).unwrap();
        assert_eq!(v["error"]["data"]["code"], "resourceLimit");
        assert_eq!(v["id"], "1");
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
    #[test]
    fn windows_running_host_stops_when_accept_returns_connection_aborted() {
        let rt = std::env::temp_dir().join(format!("monio-srv-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let mut c = monio_native_client::Client::connect(&rt, "srv-ca").unwrap();
        c.open_session().unwrap();
        assert!(rt.join("host.endpoint").exists());
        assert!(rt.join("host.token").exists());

        let core_ref = match &h._lock.0 {
            transport::LockKind::Win(w) => w.pool_lock.as_ref().unwrap().core().clone(),
            _ => unreachable!(),
        };
        // Trigger ConnectionAborted in accept() while RunningHost is still held.
        core_ref.set_test_panic_while_running(true);

        let deadline = std::time::Instant::now() + Duration::from_secs(2);
        while (rt.join("host.endpoint").exists() || rt.join("host.token").exists())
            && std::time::Instant::now() < deadline
        {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(
            !rt.join("host.endpoint").exists(),
            "host.endpoint must be removed when accept returns ConnectionAborted"
        );
        assert!(
            !rt.join("host.token").exists(),
            "host.token must be removed when accept returns ConnectionAborted"
        );
        assert!(c.targets().is_err(), "active client stream must close");
        assert_eq!(core_ref.open_handle_count(), 48);

        h.shutdown();
        assert_eq!(core_ref.open_handle_count(), 0);
        let _ = std::fs::remove_dir_all(&rt);
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
    #[test]
    fn windows_running_host_shutdown_is_bounded_when_pool_thread_stalls() {
        let rt = std::env::temp_dir().join(format!("monio-srv-stall-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let mut h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let (stall_tx, stall_rx) = std::sync::mpsc::channel();
        let core_ref = match &mut h._lock.0 {
            transport::LockKind::Win(w) => {
                let pl = w.pool_lock.as_mut().unwrap();
                pl.set_join_timeout(Duration::from_millis(150));
                pl.core().set_test_stall_before_park_rx(stall_rx);
                pl.core().clone()
            }
            _ => unreachable!(),
        };

        let t0 = std::time::Instant::now();
        h.shutdown();
        assert!(
            t0.elapsed() < Duration::from_secs(1),
            "RunningHost::shutdown hung for {:?}",
            t0.elapsed()
        );
        assert!(!rt.join("host.endpoint").exists());
        assert!(!rt.join("host.token").exists());
        assert!(core_ref.test_join_timed_out());
        assert_eq!(core_ref.open_handle_count(), 48);

        // Lock file must still be held (second host start in same dir fails with AddrInUse).
        let err = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::None,
                granted_capabilities: vec![],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                require_challenge: false,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .err()
        .expect("host.lock must remain locked while pool thread is wedged");
        assert_eq!(err.kind(), std::io::ErrorKind::AddrInUse);

        let _ = stall_tx.send(());
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
    #[ignore = "child-process helper invoked by windows_t_shut_5_real_start_token_fail_and_second_process_race"]
    #[test]
    fn windows_t_shut_5_squatter_helper() {
        use std::ffi::OsStr;
        use std::os::windows::ffi::OsStrExt;
        use windows::Win32::Foundation::{CloseHandle, INVALID_HANDLE_VALUE};
        use windows::Win32::Storage::FileSystem::{
            FILE_FLAG_FIRST_PIPE_INSTANCE, FILE_FLAG_OVERLAPPED, PIPE_ACCESS_DUPLEX,
        };
        use windows::Win32::System::Pipes::{
            CreateNamedPipeW, PIPE_READMODE_BYTE, PIPE_REJECT_REMOTE_CLIENTS, PIPE_TYPE_BYTE,
            PIPE_WAIT,
        };
        use windows::core::PCWSTR;

        let try_create = |pipe_name: &str, first: bool| -> bool {
            let w: Vec<u16> = OsStr::new(pipe_name).encode_wide().chain(Some(0)).collect();
            let mut mode = FILE_FLAG_OVERLAPPED | PIPE_ACCESS_DUPLEX;
            if first {
                mode |= FILE_FLAG_FIRST_PIPE_INSTANCE;
            }
            let h = unsafe {
                CreateNamedPipeW(
                    PCWSTR(w.as_ptr()),
                    mode,
                    PIPE_TYPE_BYTE | PIPE_READMODE_BYTE | PIPE_WAIT | PIPE_REJECT_REMOTE_CLIENTS,
                    48,
                    64 * 1024,
                    64 * 1024,
                    0,
                    None,
                )
            };
            if h == INVALID_HANDLE_VALUE {
                false
            } else {
                unsafe {
                    let _ = CloseHandle(h);
                }
                true
            }
        };

        let ep = PathBuf::from(std::env::var("MONIO_TSHUT5_EP").unwrap());
        let ready = PathBuf::from(std::env::var("MONIO_TSHUT5_READY").unwrap());
        let stop = PathBuf::from(std::env::var("MONIO_TSHUT5_STOP").unwrap());
        let out = std::env::var("MONIO_TSHUT5_OUT").unwrap();
        std::fs::write(&ready, b"ready").unwrap();

        let mut attempts = 0u64;
        let mut violations = 0u64;
        while !stop.exists() {
            let Ok(raw) = std::fs::read(&ep) else {
                std::thread::yield_now();
                continue;
            };
            let Ok(v) = serde_json::from_slice::<Value>(&raw) else {
                continue;
            };
            let Some(pipe_name) = v.get("pipe").and_then(|p| p.as_str()) else {
                continue;
            };
            let a_ok = try_create(pipe_name, true);
            let b_ok = try_create(pipe_name, false);
            if std::fs::read(&ep).ok().as_deref() == Some(raw.as_slice()) {
                attempts += 1;
                if a_ok || b_ok {
                    violations += 1;
                }
            }
        }
        std::fs::write(&out, format!("{attempts} {violations}")).unwrap();
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
    #[test]
    fn windows_t_shut_5_real_start_token_fail_and_second_process_race() {
        let w = std::env::temp_dir().join(format!("monio-srv-tshut5-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&w);
        let rt = w.join("rt");
        std::fs::create_dir_all(rt.join("host.token.tmp")).unwrap();

        let ep = rt.join("host.endpoint");
        let ready = w.join("ready.flag");
        let stop = w.join("stop.flag");
        let out = w.join("out.txt");

        let exe = std::env::current_exe().unwrap();
        let mut child = std::process::Command::new(&exe)
            .args([
                "--ignored",
                "--exact",
                "server::tests::windows_t_shut_5_squatter_helper",
                "--nocapture",
            ])
            .env("MONIO_TSHUT5_EP", &ep)
            .env("MONIO_TSHUT5_READY", &ready)
            .env("MONIO_TSHUT5_STOP", &stop)
            .env("MONIO_TSHUT5_OUT", &out)
            .spawn()
            .unwrap();

        let dl = std::time::Instant::now() + Duration::from_secs(5);
        while !ready.exists() && std::time::Instant::now() < dl {
            std::thread::sleep(Duration::from_millis(10));
        }
        assert!(ready.exists(), "tshut5 squatter helper ready timeout");

        // Hold host.endpoint published for 250 ms before write_token_file fails, across 3 rounds,
        // so the second process reliably hammers (a) FIRST_PIPE_INSTANCE and (b) ordinary 48.
        crate::transport::windows_wire::set_test_pre_token_pause_ms(250);
        for _ in 0..3 {
            let err = start(
                HostConfig {
                    runtime_dir: rt.clone(),
                    approve: Approve::All,
                    granted_capabilities: vec!["screen.read".into()],
                    token: None,
                    preauth_ms: 0,
                    lease_ms: 0,
                    session_policy: None,
                    require_challenge: true,
                    peer_requirement: None,
                },
                monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
            )
            .err()
            .expect("start() must fail when host.token.tmp is blocked");
            assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
            assert!(!ep.exists());
            assert!(!rt.join("host.token").exists());
        }
        crate::transport::windows_wire::set_test_pre_token_pause_ms(0);

        std::fs::write(&stop, b"stop").unwrap();
        assert!(child.wait().unwrap().success());
        let txt = std::fs::read_to_string(&out).unwrap();
        let nums: Vec<u64> = txt.split_whitespace().map(|s| s.parse().unwrap()).collect();
        println!(
            "T-SHUT-5(server): attempts={} violations={}",
            nums[0], nums[1]
        );
        assert!(
            nums[0] >= 20,
            "T-SHUT-5 squatter must observe >= 20 real races while host.endpoint existed, got {}",
            nums[0]
        );
        assert_eq!(
            nums[1], 0,
            "T-SHUT-5 squatter succeeded while host.endpoint existed"
        );

        std::fs::remove_dir(rt.join("host.token.tmp")).unwrap();
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();
        assert!(monio_native_client::Client::connect(&rt, "tshut5-ok").is_ok());
        h.shutdown();
        let _ = std::fs::remove_dir_all(&w);
    }

    #[cfg(all(windows, feature = "win-test-transport"))]
    #[test]
    fn windows_g1_data_channel_refused_and_tickets_stay_empty_and_nc() {
        let rt = std::env::temp_dir().join(format!("monio-srv-g1-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let h = start(
            HostConfig {
                runtime_dir: rt.clone(),
                approve: Approve::All,
                granted_capabilities: vec!["screen.read".into(), "audio.system".into()],
                token: None,
                preauth_ms: 0,
                lease_ms: 0,
                session_policy: None,
                require_challenge: true,
                peer_requirement: None,
            },
            monio_native_core::capture::SyntheticProvider::lab(Duration::from_millis(5)),
        )
        .unwrap();

        let mut c = monio_native_client::Client::connect(&rt, "g1-check").unwrap();
        c.open_session_with(&[
            "metadata.list",
            "target.select",
            "screen.read",
            "audio.system",
        ])
        .unwrap();
        let t = c.targets().unwrap().remove(0).target;
        c.pick(&t).unwrap();
        let sub = c.subscribe(&t, 30).unwrap();
        let asub = c.call("audio.subscribe", json!({})).unwrap()["subscription"]
            .as_str()
            .unwrap()
            .to_string();

        // 1) G-1 positive: both ticket issuance methods & attach fail Unsupported, tickets table empty.
        let e_cap = c
            .call("capture.dataChannel", json!({"subscription": sub}))
            .unwrap_err();
        assert!(matches!(
            e_cap,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::Unsupported
        ));
        let e_aud = c
            .call("audio.dataChannel", json!({"subscription": asub}))
            .unwrap_err();
        assert!(matches!(
            e_aud,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::Unsupported
        ));
        assert!(
            h.shared.tickets.lock().unwrap().is_empty(),
            "tickets table must remain empty when G-1 refuses data channels"
        );
        let e_att = monio_native_client::DataChannel::attach(&rt.join("host.sock"), "forged", 1024)
            .err()
            .unwrap();
        assert!(matches!(
            e_att,
            monio_native_client::ClientError::Rpc(ref r) if r.code == ErrorCode::Unsupported
        ));

        // 2) Negative control (G-1c): bypassing the refusal gate mints tickets and attaches.
        h.shared
            .test_bypass_data_gate_nc
            .store(true, Ordering::SeqCst);
        let t1 = c
            .call("capture.dataChannel", json!({"subscription": sub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(h.shared.tickets.lock().unwrap().len(), 1);
        let _t2 = c
            .call("audio.dataChannel", json!({"subscription": asub}))
            .unwrap()["ticket"]
            .as_str()
            .unwrap()
            .to_string();
        assert_eq!(h.shared.tickets.lock().unwrap().len(), 2);
        assert!(
            monio_native_client::DataChannel::attach(&rt.join("host.sock"), &t1, 64 * 1024 * 1024)
                .is_ok(),
            "G-1c negative control must observe attach succeeding when gate is bypassed"
        );

        h.shutdown();
        let _ = std::fs::remove_dir_all(&rt);
    }

    #[cfg(unix)]
    #[test]
    fn unix_transient_connection_aborted_does_not_stop_host() {
        let rt = std::env::temp_dir().join(format!("m-ca-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&rt);
        let (socket, mut lock) = transport::prepare_endpoint(&rt).unwrap();
        let token = "t".repeat(40);
        let token_path = rt.join("host.token");
        let listener = transport::bind_listener(&mut lock, &socket).unwrap();
        transport::write_token_file(&rt, &token_path, &token).unwrap();

        let hub = Hub::new(monio_native_core::capture::SyntheticProvider::lab(
            Duration::from_millis(5),
        ));
        let shared = Arc::new(Shared {
            streams: Mutex::new(HashMap::new()),
            next_conn: AtomicU64::new(1),
            hub: hub.clone(),
            token,
            approve: Approve::All,
            host_caps: vec!["screen.read".into()],
            policy: None,
            deadlines: Mutex::new(Vec::new()),
            tickets: Mutex::new(HashMap::new()),
            require_challenge: true,
            peer_requirement: None,
            lease: Duration::from_secs(60),
            preauth: Duration::from_secs(10),
            sessions: Mutex::new(HashMap::new()),
            probe: Box::new(SyntheticProbe {
                granted: vec!["screen.read".into()],
            }),
            conns: AtomicU64::new(0),
            counters: Mutex::new(HashMap::new()),
        });
        let stop = Arc::new(AtomicBool::new(false));
        let (tx, rx) = std::sync::mpsc::channel::<std::io::Result<Stream>>();
        let tx_real = tx.clone();
        let stop_fwd = stop.clone();
        std::thread::spawn(move || {
            for item in listener.incoming() {
                if stop_fwd.load(Ordering::SeqCst) {
                    break;
                }
                if tx_real.send(item).is_err() {
                    break;
                }
            }
        });

        let sh_acc = shared.clone();
        let stop_acc = stop.clone();
        let sock_acc = socket.clone();
        let tok_acc = token_path.clone();
        let accept_th = std::thread::spawn(move || {
            accept_loop(rx.into_iter(), sh_acc, stop_acc, sock_acc, tok_acc);
        });
        let host = RunningHost {
            socket,
            token_path,
            hub,
            shared,
            stop,
            thread: Some(accept_th),
            _lock: lock,
        };

        let mut c1 = monio_native_client::Client::connect(&rt, "unix-before").unwrap();
        c1.open_session().unwrap();

        // Inject a transient ECONNABORTED into Unix accept_loop.
        tx.send(Err(std::io::Error::new(
            std::io::ErrorKind::ConnectionAborted,
            "injected transient ECONNABORTED",
        )))
        .unwrap();
        std::thread::sleep(Duration::from_millis(80));

        // Existing client, socket/token files, and new connections MUST all continue working!
        assert!(
            host.socket.exists(),
            "Unix socket must remain after ECONNABORTED"
        );
        assert!(
            host.token_path.exists(),
            "Unix token must remain after ECONNABORTED"
        );
        assert!(c1.targets().is_ok(), "existing client must remain alive");
        let mut c2 = monio_native_client::Client::connect(&rt, "unix-after").unwrap();
        c2.open_session().unwrap();
        assert_eq!(c2.targets().unwrap().len(), 3);

        drop(tx);
        host.shutdown();
        let _ = std::fs::remove_dir_all(&rt);
    }
}
