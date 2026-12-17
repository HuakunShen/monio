//! Latest-wins bounded queue (depth 1) with a drop counter. A slow reader never
//! blocks the producer and always gets the most recent item.
use std::sync::{Condvar, Mutex};
use std::time::{Duration, Instant};

pub struct LatestQueue<T> {
    inner: Mutex<State<T>>,
    cv: Condvar,
}
struct State<T> {
    item: Option<T>,
    last: Option<T>, // newest item ever delivered, for `latest` reads
    dropped: u64,
    closed: bool,
}

impl<T> Default for LatestQueue<T> {
    fn default() -> Self {
        Self {
            inner: Mutex::new(State {
                item: None,
                last: None,
                dropped: 0,
                closed: false,
            }),
            cv: Condvar::new(),
        }
    }
}

impl<T: Clone> LatestQueue<T> {
    pub fn push(&self, v: T) {
        let mut s = self.inner.lock().unwrap();
        if s.closed {
            return;
        }
        if s.item.replace(v).is_some() {
            s.dropped += 1;
        }
        self.cv.notify_all();
    }
    pub fn close(&self) {
        let mut s = self.inner.lock().unwrap();
        s.closed = true;
        s.item = None;
        s.last = None;
        self.cv.notify_all();
    }
    /// Non-consuming read of the newest item, plus total drops so far.
    pub fn peek(&self) -> (Option<T>, u64) {
        let s = self.inner.lock().unwrap();
        (s.item.clone().or_else(|| s.last.clone()), s.dropped)
    }
    /// Take the newest item, waiting until `deadline`. Returns (item, dropped_since_last_take).
    pub fn take(&self, timeout: Duration) -> Option<(T, u64)> {
        let end = Instant::now() + timeout;
        let mut s = self.inner.lock().unwrap();
        loop {
            if let Some(v) = s.item.take() {
                s.last = Some(v.clone());
                let d = std::mem::take(&mut s.dropped);
                return Some((v, d));
            }
            if s.closed {
                return None;
            }
            let left = end.checked_duration_since(Instant::now())?;
            s = self.cv.wait_timeout(s, left).unwrap().0;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn slow_reader_gets_latest_and_counts_drops() {
        let q = LatestQueue::default();
        for i in 0..5 {
            q.push(i);
        }
        assert_eq!(q.take(Duration::from_millis(10)), Some((4, 4)));
        assert_eq!(q.take(Duration::from_millis(10)), None);
        q.push(9);
        q.close();
        assert_eq!(q.take(Duration::from_millis(10)), None);
    }
}
