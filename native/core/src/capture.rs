//! Capture hub: one physical capture per source, any number of independent
//! subscriptions, each with its own latest-wins queue and rate cap.
//! Platform providers implement [`Provider`]; [`SyntheticProvider`] is SIMULATED.
use crate::error::{ErrorCode, RpcError};
use crate::protocol::{FrameMeta, TargetInfo, TargetRef, random_hex};
use crate::queue::LatestQueue;
use std::any::Any;
use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

#[derive(Debug, Clone)]
pub struct SourceDesc {
    pub id: String,
    /// Changes whenever the OS object is closed and a new one reuses id/title.
    pub incarnation: u64,
    pub app: String,
    pub title: String,
    pub size: [u32; 2],
    pub geometry_revision: u64,
    /// Process id owning this window, when reported by the backend.
    pub pid: Option<i32>,
    /// Opaque OS process start-time token (e.g. macOS `sec.usec` from `proc_pidinfo`) to detect PID reuse.
    pub proc_start_time: Option<String>,
}

pub struct RawFrame {
    pub seq: u64,
    pub captured_at: Instant,
    pub pixel_size: [u32; 2],
    pub geometry_revision: u64,
    /// Shared, immutable bytes: every subscriber of the capture holds a clone of this `Arc`, not a copy of the pixels.
    pub payload: Arc<[u8]>,
}

pub type Sink = Arc<dyn Fn(RawFrame) + Send + Sync>;

pub trait Provider: Send + Sync {
    fn name(&self) -> &'static str;
    fn is_simulated(&self) -> bool;
    /// What the frame payload is (reported in `FrameMeta.format`), e.g. "image/png".
    fn payload_format(&self) -> &'static str {
        "application/octet-stream"
    }
    /// Real permission state when the provider can measure it (None: use the host's probe).
    fn check_permission(&self, _capability: &str) -> Option<crate::permissions::Status> {
        None
    }
    /// Whether `start_audio` can work (advertised as the `audio.system` feature).
    #[cfg(feature = "audio")]
    fn supports_audio(&self) -> bool {
        false
    }
    /// Start the ONE shared system-audio capture; dropping the guard stops it. Must refuse (never
    /// prompt) when the OS permission is missing.
    #[cfg(feature = "audio")]
    fn start_audio(&self, _sink: crate::audio::AudioSink) -> Result<Box<dyn Any + Send>, RpcError> {
        Err(RpcError::new(
            ErrorCode::Unsupported,
            "audio.subscribe",
            "this provider has no system audio",
        ))
    }
    fn list(&self) -> Vec<SourceDesc>;
    /// Start one physical capture. Dropping the returned guard stops it.
    fn start(
        &self,
        id: &str,
        incarnation: u64,
        sink: Sink,
    ) -> Result<Box<dyn Any + Send>, RpcError>;
}

struct SubInner {
    id: String,
    stream_epoch: u64,
    target: TargetRef,
    session: String,
    min_interval: Duration,
    last: Mutex<Option<Instant>>,
    queue: LatestQueue<(FrameMeta, Arc<[u8]>)>,
}

#[derive(Default)]
struct Entry {
    id: u64,        // identity: a late start may only touch the entry it created
    starting: bool, // provider.start in flight (runs outside the hub lock)
    subs: Arc<Mutex<Vec<Arc<SubInner>>>>,
    capture: Option<Box<dyn Any + Send>>,
}

struct RefInfo {
    id: String,
    inc: u64,
    session: String,
}

struct HubState {
    refs: HashMap<String, RefInfo>, // session-bound target refs
    ref_index: HashMap<(String, String, u64), String>, // (session, id, inc) -> ref (stable)
    entries: HashMap<String, Entry>, // keyed by "id#incarnation"
    subs: HashMap<String, (String, Arc<SubInner>)>, // sub id -> (entry key, sub)
}

pub struct Hub {
    pub host_epoch: String,
    provider: Arc<dyn Provider>,
    st: Mutex<HubState>,
    start_cv: std::sync::Condvar, // signalled whenever an in-flight start resolves
    next_entry: AtomicU64,
    pub physical_captures_started: AtomicU64,
    /// System audio: one shared capture, a bounded FIFO per subscriber.
    #[cfg(feature = "audio")]
    pub audio: crate::audio::AudioHub,
}

#[derive(Clone)]
pub struct Subscription(Arc<SubInner>);

impl Subscription {
    pub fn id(&self) -> &str {
        &self.0.id
    }
    pub fn target(&self) -> &TargetRef {
        &self.0.target
    }
    pub fn stream_epoch(&self) -> u64 {
        self.0.stream_epoch
    }
    pub fn take(&self, t: Duration) -> Option<(FrameMeta, Arc<[u8]>, u64)> {
        self.0.queue.take(t).map(|((m, p), d)| (m, p, d))
    }
    pub fn latest(&self) -> Option<(FrameMeta, Arc<[u8]>)> {
        self.0.queue.peek().0
    }
}

fn key(id: &str, inc: u64) -> String {
    format!("{id}#{inc}")
}

impl Hub {
    pub fn new(provider: Arc<dyn Provider>) -> Arc<Self> {
        // The host id: random per process, the prefix of every host-scoped id (see `protocol::host_scope`).
        let host_epoch = random_hex(8);
        Arc::new(Self {
            #[cfg(feature = "audio")]
            audio: crate::audio::AudioHub::with_prefix(&host_epoch),
            host_epoch,
            provider,
            st: Mutex::new(HubState {
                refs: HashMap::new(),
                ref_index: HashMap::new(),
                entries: HashMap::new(),
                subs: HashMap::new(),
            }),
            start_cv: std::sync::Condvar::new(),
            next_entry: AtomicU64::new(1),
            physical_captures_started: AtomicU64::new(0),
        })
    }
    pub fn provider_permission(&self, capability: &str) -> Option<crate::permissions::Status> {
        self.provider.check_permission(capability)
    }
    #[cfg(feature = "audio")]
    pub fn provider_supports_audio(&self) -> bool {
        self.provider.supports_audio()
    }
    #[cfg(feature = "audio")]
    pub fn audio_subscribe(
        &self,
        session: &str,
    ) -> Result<crate::audio::AudioSubscription, RpcError> {
        self.audio
            .subscribe(session, |sink| self.provider.start_audio(sink))
    }
    pub fn provider_name(&self) -> (&'static str, bool) {
        (self.provider.name(), self.provider.is_simulated())
    }

    /// Drop every capture, queue and ref whose source incarnation no longer exists.
    pub fn reap(&self) {
        let live: std::collections::HashSet<String> = self
            .provider
            .list()
            .iter()
            .map(|d| key(&d.id, d.incarnation))
            .collect();
        let mut st = self.st.lock().unwrap();
        let dead: Vec<String> = st
            .entries
            .keys()
            .filter(|k| !live.contains(*k))
            .cloned()
            .collect();
        for k in &dead {
            if let Some(e) = st.entries.remove(k) {
                for s in e.subs.lock().unwrap().iter() {
                    s.queue.close();
                }
            }
        }
        st.subs.retain(|_, (k, _)| !dead.contains(k));
        if !dead.is_empty() {
            self.start_cv.notify_all();
        }
        let gone: Vec<String> = st
            .refs
            .iter()
            .filter(|(_, i)| !live.contains(&key(&i.id, i.inc)))
            .map(|(r, _)| r.clone())
            .collect();
        for r in gone {
            if let Some(i) = st.refs.remove(&r) {
                st.ref_index.remove(&(i.session, i.id, i.inc));
            }
        }
    }

    /// One stable, unguessable ref per (session, source, incarnation).
    fn target_for(&self, session: &str, d: &SourceDesc) -> TargetRef {
        let mut st = self.st.lock().unwrap();
        let k = (session.to_string(), d.id.clone(), d.incarnation);
        if let Some(r) = st.ref_index.get(&k) {
            return TargetRef(r.clone());
        }
        let r = format!("{}.{}", self.host_epoch, random_hex(12));
        st.refs.insert(
            r.clone(),
            RefInfo {
                id: d.id.clone(),
                inc: d.incarnation,
                session: session.into(),
            },
        );
        st.ref_index.insert(k, r.clone());
        TargetRef(r)
    }
    pub fn list(&self, session: &str) -> Vec<(TargetRef, SourceDesc)> {
        self.reap();
        self.provider
            .list()
            .into_iter()
            .map(|d| (self.target_for(session, &d), d))
            .collect()
    }
    pub fn info(
        &self,
        session: &str,
        r: &TargetRef,
        with_title: bool,
    ) -> Result<TargetInfo, RpcError> {
        let d = self.resolve(session, r)?;
        Ok(TargetInfo {
            target: r.clone(),
            kind: "window".into(),
            app: d.app.clone(),
            geometry_revision: d.geometry_revision,
            title: with_title.then(|| d.title.clone()),
            pid: d.pid,
            proc_start_time: d.proc_start_time.clone(),
        })
    }

    /// Validate a ref for this session against the live source: unknown, foreign,
    /// closed, or replaced (id/title reuse) all give staleTarget with no detail.
    pub fn resolve(&self, session: &str, r: &TargetRef) -> Result<SourceDesc, RpcError> {
        self.reap();
        let stale = |m: &str| {
            RpcError::new(ErrorCode::StaleTarget, "targets.resolve", m).next("targets.list")
        };
        let (id, inc) = {
            let st = self.st.lock().unwrap();
            let i = st
                .refs
                .get(&r.0)
                .filter(|i| i.session == session)
                .ok_or_else(|| stale("unknown target reference"))?;
            (i.id.clone(), i.inc)
        };
        self.provider
            .list()
            .into_iter()
            .find(|d| d.id == id && d.incarnation == inc)
            .ok_or_else(|| stale("target is gone or was replaced"))
    }

    pub fn subscribe(
        self: &Arc<Self>,
        session: &str,
        r: &TargetRef,
        max_fps: u32,
    ) -> Result<Subscription, RpcError> {
        let d = self.resolve(session, r)?;
        if max_fps == 0 || max_fps > 120 {
            return Err(RpcError::new(
                ErrorCode::BadRequest,
                "capture.subscribe",
                "maxFps must be 1..=120",
            ));
        }
        let sub = Arc::new(SubInner {
            id: format!("{}.u{}", self.host_epoch, random_hex(5)),
            stream_epoch: d.incarnation,
            target: r.clone(),
            session: session.into(),
            min_interval: Duration::from_secs_f64(1.0 / max_fps as f64),
            last: Mutex::new(None),
            queue: LatestQueue::default(),
        });
        let k = key(&d.id, d.incarnation);
        let (need_start, subs_arc, my_entry) = {
            let mut st = self.st.lock().unwrap();
            // A joiner never gets a subscription on a start that may still fail: wait for it.
            while st.entries.get(&k).is_some_and(|e| e.starting) {
                st = self.start_cv.wait(st).unwrap();
            }
            let new_id = self.next_entry.fetch_add(1, Ordering::SeqCst);
            let entry = st.entries.entry(k.clone()).or_insert_with(|| Entry {
                id: new_id,
                ..Default::default()
            });
            let need = entry.capture.is_none();
            if need {
                entry.starting = true;
            }
            let eid = entry.id;
            entry.subs.lock().unwrap().push(sub.clone());
            let subs = entry.subs.clone();
            st.subs.insert(sub.id.clone(), (k.clone(), sub.clone()));
            (need, subs, eid)
        };
        if need_start {
            // The slow platform start runs WITHOUT the hub lock (reads, EOF release and
            // stop of other sessions must not wait on it).
            let host_epoch = self.host_epoch.clone();
            let fmt = self.provider.payload_format().to_string();
            let sink: Sink = Arc::new(move |f: RawFrame| {
                let list: Vec<Arc<SubInner>> = subs_arc.lock().unwrap().clone();
                for s in list {
                    {
                        let mut last = s.last.lock().unwrap();
                        if last.is_some_and(|t| f.captured_at.duration_since(t) < s.min_interval) {
                            continue;
                        }
                        *last = Some(f.captured_at);
                    }
                    let meta = FrameMeta {
                        host_epoch: host_epoch.clone(),
                        target: s.target.clone(), // each subscriber sees only its own ref
                        stream_epoch: s.stream_epoch,
                        seq: f.seq,
                        capture_monotonic_ns: mono_ns(f.captured_at).to_string(),
                        dropped_before: 0,
                        age_ms: 0,
                        geometry_revision: f.geometry_revision,
                        pixel_size: f.pixel_size,
                        format: fmt.clone(),
                        status: "live".into(),
                    };
                    s.queue.push((meta, Arc::clone(&f.payload)));
                }
            });
            let started = self.provider.start(&d.id, d.incarnation, sink);
            let mut st = self.st.lock().unwrap();
            // Only touch the entry THIS call created; a successor with the same key is not ours.
            let mine = st.entries.get(&k).is_some_and(|e| e.id == my_entry);
            let out = match started {
                Ok(guard) if mine => {
                    let e = st.entries.get_mut(&k).unwrap();
                    e.capture = Some(guard);
                    e.starting = false;
                    self.physical_captures_started
                        .fetch_add(1, Ordering::SeqCst);
                    Ok(())
                }
                Ok(guard) => {
                    st.subs.remove(sub.id.as_str());
                    sub.queue.close();
                    drop(guard); // everyone left (or a successor exists) while we were starting
                    Err(RpcError::new(
                        ErrorCode::Stopped,
                        "capture.subscribe",
                        "subscription ended while the capture was starting",
                    ))
                }
                Err(e) => {
                    if mine && let Some(en) = st.entries.remove(&k) {
                        for s in en.subs.lock().unwrap().iter() {
                            s.queue.close();
                        }
                        st.subs.retain(|_, (ek, _)| *ek != k);
                    } else {
                        st.subs.remove(sub.id.as_str());
                        sub.queue.close();
                    }
                    Err(e)
                }
            };
            drop(st);
            self.start_cv.notify_all();
            out?;
        }
        Ok(Subscription(sub))
    }

    pub fn physical_captures_running(&self) -> usize {
        self.st
            .lock()
            .unwrap()
            .entries
            .values()
            .filter(|e| e.capture.is_some())
            .count()
    }

    pub fn unsubscribe(&self, sub_id: &str) -> bool {
        let mut st = self.st.lock().unwrap();
        let Some((k, sub)) = st.subs.remove(sub_id) else {
            return false;
        };
        sub.queue.close();
        if let Some(e) = st.entries.get_mut(&k) {
            let empty = {
                let mut l = e.subs.lock().unwrap();
                l.retain(|s| s.id != sub_id);
                l.is_empty()
            };
            if empty {
                st.entries.remove(&k); // last reference releases the system capture
                self.start_cv.notify_all();
            }
        }
        true
    }
    /// Release everything a session owns (EOF, stop, lease expiry), refs included.
    pub fn release_session(&self, session: &str) -> usize {
        let ids: Vec<String> = self
            .st
            .lock()
            .unwrap()
            .subs
            .iter()
            .filter(|(_, (_, s))| s.session == session)
            .map(|(k, _)| k.clone())
            .collect();
        for i in &ids {
            self.unsubscribe(i);
        }
        #[cfg(feature = "audio")]
        let n_audio = self.audio.release_session(session);
        #[cfg(not(feature = "audio"))]
        let n_audio = 0;
        let mut st = self.st.lock().unwrap();
        st.refs.retain(|_, i| i.session != session);
        st.ref_index.retain(|(s, _, _), _| s != session);
        ids.len() + n_audio
    }
    pub fn ref_count(&self) -> usize {
        self.st.lock().unwrap().refs.len()
    }
    pub fn session_subscription_count(&self, session: &str) -> usize {
        self.st
            .lock()
            .unwrap()
            .subs
            .values()
            .filter(|(_, s)| s.session == session)
            .count()
    }
    pub fn subscription(&self, sub_id: &str) -> Option<Subscription> {
        let st = self.st.lock().unwrap();
        let (_, s) = st.subs.get(sub_id)?;
        Some(Subscription(s.clone()))
    }
    pub fn session_of(&self, sub_id: &str) -> Option<String> {
        self.st
            .lock()
            .unwrap()
            .subs
            .get(sub_id)
            .map(|(_, s)| s.session.clone())
    }
}

/// Nanoseconds on the host's monotonic clock (same base as frame timestamps).
pub fn now_ns() -> u64 {
    mono_ns(Instant::now())
}

pub fn mono_ns(t: Instant) -> u64 {
    static BASE: std::sync::OnceLock<Instant> = std::sync::OnceLock::new();
    t.duration_since(*BASE.get_or_init(Instant::now).min(&t))
        .as_nanos() as u64
}

// ---------------------------------------------------------------- synthetic

/// Deterministic fake windows. Each frame payload is `MFK1` + marker + seq(be u64),
/// so tests can prove isolation between sources. SIMULATED; not a real capture.
pub struct SyntheticProvider {
    sources: Mutex<Vec<SourceDesc>>,
    markers: Mutex<HashMap<String, String>>,
    pub tick: Duration,
    next_inc: AtomicU64,
}
struct Ticker(Arc<AtomicBool>);
impl Drop for Ticker {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

impl SyntheticProvider {
    pub fn new(tick: Duration) -> Arc<Self> {
        Arc::new(Self {
            sources: Mutex::new(vec![]),
            markers: Mutex::new(HashMap::new()),
            tick,
            next_inc: AtomicU64::new(1),
        })
    }
    /// Standard lab: A, B in one app, C in another.
    pub fn lab(tick: Duration) -> Arc<Self> {
        let p = Self::new(tick);
        p.add("A", "FixtureOne", "Window A");
        p.add("B", "FixtureOne", "Window B");
        p.add("C", "FixtureTwo", "Window C");
        p
    }
    pub fn add(&self, id: &str, app: &str, title: &str) {
        let mut s = self.sources.lock().unwrap();
        s.retain(|d| d.id != id);
        self.markers
            .lock()
            .unwrap()
            .insert(id.into(), format!("SRC-{id}"));
        let inc = self.next_inc.fetch_add(1, Ordering::SeqCst);
        s.push(SourceDesc {
            id: id.into(),
            incarnation: inc,
            app: app.into(),
            title: title.into(),
            size: [64, 48],
            geometry_revision: 1,
            pid: None,
            proc_start_time: None,
        });
    }
    pub fn close(&self, id: &str) {
        self.sources.lock().unwrap().retain(|d| d.id != id);
    }
    /// Close and reopen with the same id and title: a new incarnation.
    pub fn reopen_same_title(&self, id: &str) {
        let (app, title) = {
            let s = self.sources.lock().unwrap();
            let d = s.iter().find(|d| d.id == id).expect("source");
            (d.app.clone(), d.title.clone())
        };
        self.close(id);
        let inc = self.next_inc.fetch_add(1, Ordering::SeqCst);
        self.sources.lock().unwrap().push(SourceDesc {
            id: id.into(),
            incarnation: inc,
            app,
            title,
            size: [64, 48],
            geometry_revision: 1,
            pid: None,
            proc_start_time: None,
        });
    }
    pub fn marker(&self, id: &str) -> String {
        self.markers.lock().unwrap()[id].clone()
    }
}

impl Provider for SyntheticProvider {
    fn name(&self) -> &'static str {
        "synthetic"
    }
    fn payload_format(&self) -> &'static str {
        "synthetic-bgra-marker"
    }
    fn is_simulated(&self) -> bool {
        true
    }
    #[cfg(feature = "audio")]
    fn supports_audio(&self) -> bool {
        true
    }
    #[cfg(feature = "audio")]
    fn start_audio(&self, sink: crate::audio::AudioSink) -> Result<Box<dyn Any + Send>, RpcError> {
        Ok(crate::audio::synthetic_tone(sink))
    }
    fn list(&self) -> Vec<SourceDesc> {
        self.sources.lock().unwrap().clone()
    }
    fn start(
        &self,
        id: &str,
        incarnation: u64,
        sink: Sink,
    ) -> Result<Box<dyn Any + Send>, RpcError> {
        let d = self
            .list()
            .into_iter()
            .find(|d| d.id == id && d.incarnation == incarnation)
            .ok_or_else(|| RpcError::new(ErrorCode::StaleTarget, "capture.start", "source gone"))?;
        let marker = self.marker(id);
        let (stop, tick) = (Arc::new(AtomicBool::new(false)), self.tick);
        let flag = stop.clone();
        std::thread::spawn(move || {
            let mut seq = 0u64;
            while !flag.load(Ordering::SeqCst) {
                seq += 1;
                let mut payload = b"MFK1".to_vec();
                payload.extend_from_slice(marker.as_bytes());
                payload.extend_from_slice(&seq.to_be_bytes());
                sink(RawFrame {
                    seq,
                    captured_at: Instant::now(),
                    pixel_size: d.size,
                    geometry_revision: d.geometry_revision,
                    payload: payload.into(),
                });
                std::thread::sleep(tick);
            }
        });
        Ok(Box::new(Ticker(stop)))
    }
}

/// Parse a synthetic payload back into (marker, seq).
pub fn parse_synthetic(p: &[u8]) -> Option<(String, u64)> {
    if p.len() < 12 || &p[..4] != b"MFK1" {
        return None;
    }
    let seq = u64::from_be_bytes(p[p.len() - 8..].try_into().ok()?);
    Some((String::from_utf8(p[4..p.len() - 8].to_vec()).ok()?, seq))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fan-out must share one allocation per frame (IO04): two subscribers of the same source see the same bytes
    /// through the same `Arc`, so the pixel cost does not grow with the subscriber count.
    #[test]
    fn subscribers_share_one_payload_allocation() {
        let p = SyntheticProvider::lab(Duration::from_millis(40));
        let hub = Hub::new(p);
        let (r, _) = hub.list("s").into_iter().next().expect("a lab window");
        let a = hub.subscribe("s", &r, 60).unwrap();
        let b = hub.subscribe("s", &r, 60).unwrap();
        let mut shared = false;
        for _ in 0..200 {
            std::thread::sleep(Duration::from_millis(10));
            if let (Some((ma, pa)), Some((mb, pb))) = (a.latest(), b.latest())
                && ma.seq == mb.seq
            {
                assert!(Arc::ptr_eq(&pa, &pb), "same frame must be one allocation");
                shared = true;
                break;
            }
        }
        assert!(shared, "never observed both subscribers on the same frame");
    }
}
