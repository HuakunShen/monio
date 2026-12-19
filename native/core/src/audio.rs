//! System audio through the host: a bounded FIFO per subscriber (NOT the depth-1 latest-wins picture
//! queue: dropping PCM silently is a bug, dropping the OLDEST beyond a cap is a counted discontinuity).
//! One provider audio capture is shared by every subscriber: started on the first, stopped on the last.
//! Format on the wire: float32 little-endian, interleaved. SIMULATED when the synthetic provider makes it.
use crate::error::{ErrorCode, RpcError};
use crate::protocol::random_hex;
use serde::{Deserialize, Serialize};
use std::any::Any;
use std::collections::VecDeque;
use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

pub const AUDIO_FORMAT: &str = "audio/f32le-interleaved";
/// Per-subscriber backlog cap in milliseconds of audio; the oldest chunks are dropped beyond it.
pub const QUEUE_CAP_MS: u64 = 500;

/// One block of interleaved float32 PCM. `pts_ns` is on the host monotonic clock ([`crate::capture::now_ns`]).
#[derive(Debug, Clone)]
pub struct AudioChunk {
    pub seq: u64,
    pub pts_ns: u64,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u32,
    pub payload: Vec<u8>,
}

pub type AudioSink = Arc<dyn Fn(AudioChunk) + Send + Sync>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AudioMeta {
    pub host_epoch: String,
    pub seq: u64,
    /// u64 ns as a string so JS does not lose precision.
    pub pts_ns: String,
    pub sample_rate: u32,
    pub channels: u32,
    pub frames: u32,
    /// Chunks dropped (oldest first) because this subscriber was too slow, since its previous read.
    pub dropped_before: u64,
    pub age_ms: u64,
    pub format: String,
}

impl AudioChunk {
    fn duration_ns(&self) -> u64 {
        self.frames as u64 * 1_000_000_000 / self.sample_rate.max(1) as u64
    }
}

/// Bounded FIFO with drop-oldest and a discontinuity counter.
pub struct AudioQueue {
    inner: Mutex<QState>,
    cv: Condvar,
    cap_ns: u64,
}
struct QState {
    q: VecDeque<AudioChunk>,
    buffered_ns: u64,
    dropped: u64,
    closed: bool,
}
impl AudioQueue {
    pub fn new(cap_ms: u64) -> Self {
        Self {
            inner: Mutex::new(QState {
                q: VecDeque::new(),
                buffered_ns: 0,
                dropped: 0,
                closed: false,
            }),
            cv: Condvar::new(),
            cap_ns: cap_ms * 1_000_000,
        }
    }
    pub fn push(&self, c: AudioChunk) {
        let mut s = self.inner.lock().unwrap();
        if s.closed {
            return;
        }
        s.buffered_ns += c.duration_ns();
        s.q.push_back(c);
        while s.buffered_ns > self.cap_ns && s.q.len() > 1 {
            let old = s.q.pop_front().unwrap();
            s.buffered_ns -= old.duration_ns();
            s.dropped += 1;
        }
        self.cv.notify_all();
    }
    pub fn close(&self) {
        let mut s = self.inner.lock().unwrap();
        s.closed = true;
        s.q.clear();
        s.buffered_ns = 0;
        self.cv.notify_all();
    }
    pub fn is_closed(&self) -> bool {
        self.inner.lock().unwrap().closed
    }
    /// Oldest queued chunk, waiting up to `timeout`; also the chunks dropped since the previous take.
    pub fn take(&self, timeout: Duration) -> Option<(AudioChunk, u64)> {
        let end = Instant::now() + timeout;
        let mut s = self.inner.lock().unwrap();
        loop {
            if let Some(c) = s.q.pop_front() {
                s.buffered_ns = s.buffered_ns.saturating_sub(c.duration_ns());
                return Some((c, std::mem::take(&mut s.dropped)));
            }
            if s.closed {
                return None;
            }
            let left = end.checked_duration_since(Instant::now())?;
            s = self.cv.wait_timeout(s, left).unwrap().0;
        }
    }
}

struct SubInner {
    id: String,
    session: String,
    queue: AudioQueue,
}

#[derive(Clone)]
pub struct AudioSubscription(Arc<SubInner>);
impl AudioSubscription {
    pub fn id(&self) -> &str {
        &self.0.id
    }
    pub fn is_closed(&self) -> bool {
        self.0.queue.is_closed()
    }
    pub fn take(&self, t: Duration) -> Option<(AudioChunk, u64)> {
        self.0.queue.take(t)
    }
}

#[derive(Default)]
struct Ctl {
    capture: Option<Box<dyn Any + Send>>,
    starting: bool,
}

#[derive(Default)]
pub struct AudioHub {
    subs: Arc<Mutex<Vec<Arc<SubInner>>>>,
    ctl: Mutex<Ctl>,
    cv: Condvar,
    pub captures_started: std::sync::atomic::AtomicU64,
    /// `<hostId>.` prefix of subscription ids (host-scoped ids; empty only in unit tests).
    pub id_prefix: String,
}

impl AudioHub {
    /// A hub whose subscription ids are scoped to one host process (`<hostId>.a<hex>`).
    pub fn with_prefix(host_id: &str) -> Self {
        Self {
            id_prefix: format!("{host_id}."),
            ..Default::default()
        }
    }
    /// Join (or start) the shared capture. `start` runs without any hub lock held.
    pub fn subscribe(
        &self,
        session: &str,
        start: impl FnOnce(AudioSink) -> Result<Box<dyn Any + Send>, RpcError>,
    ) -> Result<AudioSubscription, RpcError> {
        let sub = Arc::new(SubInner {
            id: format!("{}a{}", self.id_prefix, random_hex(5)),
            session: session.into(),
            queue: AudioQueue::new(QUEUE_CAP_MS),
        });
        let need_start = {
            let mut c = self.ctl.lock().unwrap();
            // A joiner never attaches to a start that may still fail: wait for it.
            while c.starting {
                c = self.cv.wait(c).unwrap();
            }
            self.subs.lock().unwrap().push(sub.clone());
            let need = c.capture.is_none();
            if need {
                c.starting = true;
            }
            need
        };
        if need_start {
            let subs = self.subs.clone();
            let sink: AudioSink = Arc::new(move |chunk: AudioChunk| {
                let list: Vec<Arc<SubInner>> = subs.lock().unwrap().clone();
                for s in list {
                    s.queue.push(chunk.clone());
                }
            });
            let started = start(sink);
            let mut c = self.ctl.lock().unwrap();
            c.starting = false;
            let out = match started {
                Ok(g) => {
                    if self.subs.lock().unwrap().is_empty() {
                        drop(g); // everyone left while we were starting
                        Err(RpcError::new(
                            ErrorCode::Stopped,
                            "audio.subscribe",
                            "subscription ended while the capture was starting",
                        ))
                    } else {
                        c.capture = Some(g);
                        self.captures_started
                            .fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        Ok(())
                    }
                }
                Err(e) => {
                    self.subs.lock().unwrap().retain(|s| s.id != sub.id);
                    sub.queue.close();
                    Err(e)
                }
            };
            drop(c);
            self.cv.notify_all();
            out?;
        }
        Ok(AudioSubscription(sub))
    }

    pub fn unsubscribe(&self, id: &str) -> bool {
        let mut c = self.ctl.lock().unwrap();
        let mut subs = self.subs.lock().unwrap();
        let Some(i) = subs.iter().position(|s| s.id == id) else {
            return false;
        };
        let s = subs.remove(i);
        s.queue.close();
        if subs.is_empty() {
            drop(subs);
            c.capture = None; // last subscriber releases the system capture
        }
        true
    }
    pub fn release_session(&self, session: &str) -> usize {
        let ids: Vec<String> = self
            .subs
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.session == session)
            .map(|s| s.id.clone())
            .collect();
        ids.iter().filter(|i| self.unsubscribe(i)).count()
    }
    pub fn session_count(&self, session: &str) -> usize {
        self.subs
            .lock()
            .unwrap()
            .iter()
            .filter(|s| s.session == session)
            .count()
    }
    pub fn session_of(&self, id: &str) -> Option<String> {
        self.get(id).map(|s| s.0.session.clone())
    }
    pub fn get(&self, id: &str) -> Option<AudioSubscription> {
        self.subs
            .lock()
            .unwrap()
            .iter()
            .find(|s| s.id == id)
            .map(|s| AudioSubscription(s.clone()))
    }
    pub fn running(&self) -> bool {
        self.ctl.lock().unwrap().capture.is_some()
    }
}

/// SIMULATED: a 440 Hz sine, 48 kHz stereo, amplitude 0.5, 20 ms chunks paced in real time.
pub fn synthetic_tone(sink: AudioSink) -> Box<dyn Any + Send> {
    use std::sync::atomic::{AtomicBool, Ordering};
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let flag = Arc::new(AtomicBool::new(false));
    let f2 = flag.clone();
    std::thread::spawn(move || {
        const FRAMES: u32 = 960;
        let (mut seq, mut n) = (0u64, 0u64);
        let t0 = crate::capture::now_ns();
        let began = Instant::now();
        while !f2.load(Ordering::SeqCst) {
            let mut payload = Vec::with_capacity(FRAMES as usize * 8);
            for _ in 0..FRAMES {
                let v =
                    (0.5 * (2.0 * std::f64::consts::PI * 440.0 * n as f64 / 48000.0).sin()) as f32;
                payload.extend_from_slice(&v.to_le_bytes());
                payload.extend_from_slice(&v.to_le_bytes());
                n += 1;
            }
            seq += 1;
            sink(AudioChunk {
                seq,
                pts_ns: t0 + (seq - 1) * 20_000_000,
                sample_rate: 48000,
                channels: 2,
                frames: FRAMES,
                payload,
            });
            // Real-time pacing against the start, so the rate does not drift.
            let due = began + Duration::from_millis(20 * seq);
            std::thread::sleep(due.saturating_duration_since(Instant::now()));
        }
    });
    Box::new(Stop(flag))
}

#[cfg(test)]
mod tests {
    use super::*;
    fn chunk(seq: u64) -> AudioChunk {
        AudioChunk {
            seq,
            pts_ns: seq * 20_000_000,
            sample_rate: 48000,
            channels: 2,
            frames: 960,
            payload: vec![0; 960 * 8],
        }
    }
    #[test]
    fn fifo_in_order_and_drops_oldest_beyond_cap() {
        let q = AudioQueue::new(100); // 5 chunks of 20 ms
        for i in 1..=5 {
            q.push(chunk(i));
        }
        assert_eq!(q.take(Duration::ZERO).unwrap().0.seq, 1);
        for i in 6..=12 {
            q.push(chunk(i));
        }
        let (c, d) = q.take(Duration::ZERO).unwrap();
        assert_eq!(
            (c.seq, d),
            (8, 6),
            "chunks 2..7 dropped, oldest first, newest 5 kept"
        );
        assert_eq!(q.take(Duration::ZERO).unwrap().0.seq, 9);
        q.close();
        assert!(q.take(Duration::ZERO).is_none());
    }
}
