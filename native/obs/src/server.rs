//! Loopback HTTP + WebSocket server implementation for [`crate::ObsBridge`].

use std::collections::{HashMap, VecDeque};
use std::io::{self, Write};
use std::net::{Shutdown, SocketAddr, TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use crate::crypto::{constant_time_eq, random_token_hex, random_uuid_v4};
use crate::page;
use crate::ws::{
    HttpRequest, OP_BINARY, OP_CLOSE, OP_PING, OP_PONG, OP_TEXT, WsFrameReader, encode_frame,
    http_response, read_http_request, websocket_accept, websocket_upgrade_response,
};
use crate::{ObsAudioChunk, ObsError, ObsVideoFrame, PublicationInfo, PublicationSpec};

const MAX_VIEWERS_PER_PUBLICATION: usize = 4;
const MAX_AUDIO_BYTES: usize = 48_000 * 2 * 4 / 2; // ~500 ms stereo f32 PCM at 48 kHz
const MAX_CONTROL_FRAMES: usize = 64;
const HTTP_READ_TIMEOUT: Duration = Duration::from_secs(5);
const AUTH_FAILURE_STEP_MS: u64 = 250;
const AUTH_FAILURE_MAX_MS: u64 = 2_000;

struct PublicationEntry {
    info: PublicationInfo,
    viewers: Vec<Arc<ViewerHandle>>,
}

struct BridgeState {
    listening: bool,
    port: u16,
    failures: u32,
    stop_flag: Option<Arc<AtomicBool>>,
    accept_thread: Option<JoinHandle<()>>,
    publications: HashMap<String, PublicationEntry>,
}

struct ActiveConns {
    count: usize,
    streams: HashMap<u64, TcpStream>,
}

pub(crate) struct BridgeInner {
    lifecycle: Mutex<()>,
    state: Mutex<BridgeState>,
    stop_gate: (Mutex<bool>, Condvar),
    active_conns: Mutex<ActiveConns>,
    active_cv: Condvar,
    next_id: AtomicU64,
}

impl BridgeInner {
    pub(crate) fn new() -> Self {
        Self {
            lifecycle: Mutex::new(()),
            state: Mutex::new(BridgeState {
                listening: false,
                port: 0,
                failures: 0,
                stop_flag: None,
                accept_thread: None,
                publications: HashMap::new(),
            }),
            stop_gate: (Mutex::new(false), Condvar::new()),
            active_conns: Mutex::new(ActiveConns {
                count: 0,
                streams: HashMap::new(),
            }),
            active_cv: Condvar::new(),
            next_id: AtomicU64::new(1),
        }
    }

    pub(crate) fn start(self: &Arc<Self>) -> Result<(), ObsError> {
        let _guard = lock(&self.lifecycle);
        {
            let state = lock(&self.state);
            if state.listening {
                return Ok(());
            }
        }

        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let local_addr = listener.local_addr()?;
        if !local_addr.ip().is_loopback() || local_addr.port() == 0 {
            return Err(ObsError::NonLoopbackBind(local_addr));
        }
        let port = local_addr.port();

        *lock(&self.stop_gate.0) = false;
        let stop_flag = Arc::new(AtomicBool::new(false));
        let accept_inner = Arc::clone(self);
        let accept_stop = Arc::clone(&stop_flag);

        let handle = thread::Builder::new()
            .name("monio-obs-accept".into())
            .spawn(move || accept_loop(accept_inner, listener, port, accept_stop))?;

        let mut state = lock(&self.state);
        state.listening = true;
        state.port = port;
        state.failures = 0;
        state.stop_flag = Some(stop_flag);
        state.accept_thread = Some(handle);
        Ok(())
    }

    pub(crate) fn stop(&self) {
        let _guard = lock(&self.lifecycle);

        let (port, accept_thread, viewers) = {
            let mut state = lock(&self.state);
            let port = state.port;
            state.listening = false;
            state.port = 0;
            state.failures = 0;
            if let Some(flag) = state.stop_flag.take() {
                flag.store(true, Ordering::SeqCst);
            }
            let accept_thread = state.accept_thread.take();
            let mut viewers = Vec::new();
            for (_, mut entry) in state.publications.drain() {
                viewers.append(&mut entry.viewers);
            }
            (port, accept_thread, viewers)
        };

        {
            *lock(&self.stop_gate.0) = true;
            self.stop_gate.1.notify_all();
        }

        for viewer in viewers {
            viewer.close();
        }

        shutdown_all_active(&self.active_conns);

        if port != 0 {
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));
        }

        if let Some(handle) = accept_thread {
            let _ = handle.join();
        }

        shutdown_all_active(&self.active_conns);
        let mut active = lock(&self.active_conns);
        while active.count > 0 {
            active = self
                .active_cv
                .wait(active)
                .unwrap_or_else(|e| e.into_inner());
        }
    }

    pub(crate) fn is_listening(&self) -> bool {
        lock(&self.state).listening
    }

    pub(crate) fn port(&self) -> u16 {
        lock(&self.state).port
    }

    pub(crate) fn viewer_count(&self) -> usize {
        lock(&self.state)
            .publications
            .values()
            .map(|entry| entry.viewers.len())
            .sum()
    }

    pub(crate) fn publication_viewer_count(&self, token_or_id: &str) -> usize {
        let state = lock(&self.state);
        state
            .publications
            .values()
            .find(|entry| entry.info.token == token_or_id || entry.info.id == token_or_id)
            .map(|entry| entry.viewers.len())
            .unwrap_or(0)
    }

    pub(crate) fn publications(&self) -> Vec<PublicationInfo> {
        lock(&self.state)
            .publications
            .values()
            .map(|entry| entry.info.clone())
            .collect()
    }

    pub(crate) fn publish(&self, spec: PublicationSpec) -> Result<PublicationInfo, ObsError> {
        let id = random_uuid_v4()?;
        let token = random_token_hex()?;

        let mut state = lock(&self.state);
        if !state.listening || state.port == 0 {
            return Err(ObsError::NotListening);
        }
        let port = state.port;
        let url = format!("http://127.0.0.1:{port}/#{token}");
        let info = PublicationInfo {
            id,
            token: token.clone(),
            url,
            port,
            spec,
        };
        state.publications.insert(
            token,
            PublicationEntry {
                info: info.clone(),
                viewers: Vec::new(),
            },
        );
        Ok(info)
    }

    pub(crate) fn unpublish(&self, token_or_id: &str) -> bool {
        let removed_viewers = {
            let mut state = lock(&self.state);
            let key = state
                .publications
                .iter()
                .find(|(_, entry)| entry.info.token == token_or_id || entry.info.id == token_or_id)
                .map(|(k, _)| k.clone());
            match key {
                Some(k) => state
                    .publications
                    .remove(&k)
                    .map(|entry| entry.viewers)
                    .unwrap_or_default(),
                None => return false,
            }
        };

        for viewer in removed_viewers {
            viewer.close();
        }
        true
    }

    pub(crate) fn push_video(&self, track_id: &str, frame: &ObsVideoFrame) {
        let targets: Vec<Arc<ViewerHandle>> = {
            let state = lock(&self.state);
            let mut out = Vec::new();
            for entry in state.publications.values() {
                if entry.info.spec.video.as_deref() == Some(track_id) {
                    out.extend(entry.viewers.iter().cloned());
                }
            }
            out
        };
        if targets.is_empty() {
            return;
        }
        let encoded = encode_video_ws_frame(frame);
        for viewer in targets {
            viewer.offer_video(&encoded);
        }
    }

    pub(crate) fn push_audio(&self, track_id: &str, chunk: &ObsAudioChunk) {
        let targets: Vec<Arc<ViewerHandle>> = {
            let state = lock(&self.state);
            let mut out = Vec::new();
            for entry in state.publications.values() {
                if entry.info.spec.audio.as_deref() == Some(track_id) {
                    out.extend(entry.viewers.iter().cloned());
                }
            }
            out
        };
        if targets.is_empty() {
            return;
        }
        let encoded = encode_audio_ws_frame(chunk);
        for viewer in targets {
            viewer.offer_audio(&encoded);
        }
    }

    pub(crate) fn push_video_to(&self, token_or_id: &str, frame: &ObsVideoFrame) -> bool {
        let (found, targets) = {
            let state = lock(&self.state);
            match state
                .publications
                .values()
                .find(|entry| entry.info.token == token_or_id || entry.info.id == token_or_id)
            {
                Some(entry) => (true, entry.viewers.clone()),
                None => (false, Vec::new()),
            }
        };
        if !targets.is_empty() {
            let encoded = encode_video_ws_frame(frame);
            for viewer in targets {
                viewer.offer_video(&encoded);
            }
        }
        found
    }

    pub(crate) fn push_audio_to(&self, token_or_id: &str, chunk: &ObsAudioChunk) -> bool {
        let (found, targets) = {
            let state = lock(&self.state);
            match state
                .publications
                .values()
                .find(|entry| entry.info.token == token_or_id || entry.info.id == token_or_id)
            {
                Some(entry) => (true, entry.viewers.clone()),
                None => (false, Vec::new()),
            }
        };
        if !targets.is_empty() {
            let encoded = encode_audio_ws_frame(chunk);
            for viewer in targets {
                viewer.offer_audio(&encoded);
            }
        }
        found
    }

    pub(crate) fn debug_snapshot(&self) -> (bool, u16, usize, usize) {
        let state = lock(&self.state);
        let pub_count = state.publications.len();
        let viewers: usize = state.publications.values().map(|e| e.viewers.len()).sum();
        (state.listening, state.port, pub_count, viewers)
    }

    fn remove_viewer(&self, token: &str, viewer_id: u64) {
        let mut state = lock(&self.state);
        if let Some(entry) = state.publications.get_mut(token) {
            entry.viewers.retain(|v| v.id != viewer_id);
        }
    }

    fn register_conn(self: &Arc<Self>, stream: &TcpStream) -> Option<ConnGuard> {
        let id = self.next_id.fetch_add(1, Ordering::Relaxed);
        let cloned = stream.try_clone().ok()?;
        let mut active = lock(&self.active_conns);
        active.count += 1;
        active.streams.insert(id, cloned);
        Some(ConnGuard {
            inner: Arc::clone(self),
            id,
        })
    }
}

struct ConnGuard {
    inner: Arc<BridgeInner>,
    id: u64,
}

impl Drop for ConnGuard {
    fn drop(&mut self) {
        let mut active = lock(&self.inner.active_conns);
        active.streams.remove(&self.id);
        active.count = active.count.saturating_sub(1);
        if active.count == 0 {
            self.inner.active_cv.notify_all();
        }
    }
}

fn shutdown_all_active(active_conns: &Mutex<ActiveConns>) {
    let streams: Vec<TcpStream> = lock(active_conns)
        .streams
        .values()
        .filter_map(|s| s.try_clone().ok())
        .collect();
    for stream in streams {
        let _ = stream.shutdown(Shutdown::Both);
    }
}

fn accept_loop(
    inner: Arc<BridgeInner>,
    listener: TcpListener,
    port: u16,
    stop_flag: Arc<AtomicBool>,
) {
    loop {
        match listener.accept() {
            Ok((stream, peer_addr)) => {
                if stop_flag.load(Ordering::SeqCst) {
                    drop(stream);
                    break;
                }
                let stream_peer_loopback = stream
                    .peer_addr()
                    .map(|a| a.ip().is_loopback())
                    .unwrap_or(false);
                if !peer_addr.ip().is_loopback() || !stream_peer_loopback {
                    drop(stream);
                    continue;
                }
                let Some(guard) = inner.register_conn(&stream) else {
                    drop(stream);
                    continue;
                };
                let conn_inner = Arc::clone(&inner);
                let conn_stop = Arc::clone(&stop_flag);
                let spawn_res =
                    thread::Builder::new()
                        .name("monio-obs-conn".into())
                        .spawn(move || {
                            let _guard = guard;
                            handle_connection(conn_inner, stream, port, conn_stop);
                        });
                if spawn_res.is_err() {
                    break;
                }
            }
            Err(err) => {
                if stop_flag.load(Ordering::SeqCst) {
                    break;
                }
                if matches!(
                    err.kind(),
                    io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
                ) {
                    continue;
                }
                break;
            }
        }
    }
}

fn handle_connection(
    inner: Arc<BridgeInner>,
    mut stream: TcpStream,
    port: u16,
    stop_flag: Arc<AtomicBool>,
) {
    let _ = stream.set_read_timeout(Some(HTTP_READ_TIMEOUT));
    let _ = stream.set_write_timeout(Some(HTTP_READ_TIMEOUT));
    let _ = stream.set_nodelay(true);

    let Ok(Some((req, leftover))) = read_http_request(&mut stream) else {
        return;
    };
    if stop_flag.load(Ordering::SeqCst) {
        return;
    }

    if req.method != "GET" {
        let _ = write_and_flush(
            &mut stream,
            &http_response("405 Method Not Allowed", "text/plain", b"", ""),
        );
        return;
    }

    if !validate_host_and_origin(&mut stream, &req, port) {
        return;
    }

    if req.path == "/" {
        let extra = format!(
            "Content-Security-Policy: default-src 'none'; script-src 'unsafe-inline' blob:; worker-src blob:; connect-src ws://127.0.0.1:{port}; img-src blob: data:; style-src 'unsafe-inline'\r\n\
             X-Frame-Options: DENY\r\n\
             Referrer-Policy: no-referrer\r\n"
        );
        let resp = http_response(
            "200 OK",
            "text/html; charset=utf-8",
            page::html().as_bytes(),
            &extra,
        );
        let _ = write_and_flush(&mut stream, &resp);
        return;
    }

    if req.path == "/ws"
        && req
            .upgrade
            .as_deref()
            .is_some_and(|u| u.eq_ignore_ascii_case("websocket"))
        && let Some(ws_key) = req.sec_websocket_key.as_deref().filter(|k| !k.is_empty())
    {
        handle_ws_upgrade(&inner, stream, &req, ws_key, leftover, &stop_flag);
        return;
    }

    let _ = write_and_flush(
        &mut stream,
        &http_response("404 Not Found", "text/plain", b"", ""),
    );
}

fn validate_host_and_origin(stream: &mut TcpStream, req: &HttpRequest, port: u16) -> bool {
    let Some(host) = req.host.as_deref().filter(|_| !req.duplicate_host) else {
        let _ = write_and_flush(
            stream,
            &http_response("403 Forbidden", "text/plain", b"bad host", ""),
        );
        return false;
    };
    let expected_ip = format!("127.0.0.1:{port}");
    let expected_name = format!("localhost:{port}");
    if host != expected_ip && host != expected_name {
        let _ = write_and_flush(
            stream,
            &http_response("403 Forbidden", "text/plain", b"bad host", ""),
        );
        return false;
    }

    if req.duplicate_origin {
        let _ = write_and_flush(
            stream,
            &http_response("403 Forbidden", "text/plain", b"bad origin", ""),
        );
        return false;
    }

    if let Some(origin) = req.origin.as_deref() {
        let expected_origin = format!("http://{host}");
        if origin != expected_origin && origin != "null" {
            let _ = write_and_flush(
                stream,
                &http_response("403 Forbidden", "text/plain", b"bad origin", ""),
            );
            return false;
        }
    }

    true
}

enum AttachOutcome {
    Unauthorized {
        delay_ms: u64,
    },
    TooManyViewers,
    Attached {
        token: String,
        viewer: Arc<ViewerHandle>,
    },
}

fn handle_ws_upgrade(
    inner: &Arc<BridgeInner>,
    mut stream: TcpStream,
    req: &HttpRequest,
    ws_key: &str,
    leftover: Vec<u8>,
    stop_flag: &Arc<AtomicBool>,
) {
    let offered_proto = req
        .sec_websocket_protocols
        .iter()
        .find(|p| p.starts_with("monio."))
        .cloned();

    let outcome = {
        let mut state = lock(&inner.state);
        let candidate = offered_proto
            .as_deref()
            .and_then(|p| p.strip_prefix("monio."))
            .unwrap_or("");

        // Constant-time compare across every live publication without early return.
        let mut matched_token: Option<String> = None;
        for token in state.publications.keys() {
            if constant_time_eq(token.as_bytes(), candidate.as_bytes()) {
                matched_token = Some(token.clone());
            }
        }

        if offered_proto.is_none() || matched_token.is_none() {
            state.failures = state.failures.saturating_add(1);
            let delay_ms =
                (u64::from(state.failures) * AUTH_FAILURE_STEP_MS).min(AUTH_FAILURE_MAX_MS);
            AttachOutcome::Unauthorized { delay_ms }
        } else if let Some(token) = matched_token {
            let Some(entry) = state.publications.get_mut(&token) else {
                return;
            };
            if entry.viewers.len() >= MAX_VIEWERS_PER_PUBLICATION {
                AttachOutcome::TooManyViewers
            } else {
                let Ok(viewer_stream) = stream.try_clone() else {
                    return;
                };
                let viewer_id = inner.next_id.fetch_add(1, Ordering::Relaxed);
                let hello = format!(
                    "{{\"hello\":1,\"video\":{},\"audio\":{}}}",
                    entry.info.spec.video.is_some(),
                    entry.info.spec.audio.is_some()
                );
                let viewer = Arc::new(ViewerHandle::new(viewer_id, viewer_stream, &hello));
                entry.viewers.push(Arc::clone(&viewer));
                AttachOutcome::Attached { token, viewer }
            }
        } else {
            return;
        }
    };

    match outcome {
        AttachOutcome::Unauthorized { delay_ms } => {
            if wait_interruptible(&inner.stop_gate, Duration::from_millis(delay_ms))
                || stop_flag.load(Ordering::SeqCst)
            {
                return;
            }
            let _ = write_and_flush(
                &mut stream,
                &http_response("401 Unauthorized", "text/plain", b"", ""),
            );
        }
        AttachOutcome::TooManyViewers => {
            let _ = write_and_flush(
                &mut stream,
                &http_response("503 Service Unavailable", "text/plain", b"", ""),
            );
        }
        AttachOutcome::Attached { token, viewer } => {
            let proto = offered_proto.as_deref().unwrap_or("");
            let accept = websocket_accept(ws_key);
            let upgrade_bytes = websocket_upgrade_response(&accept, proto);
            if write_and_flush(&mut stream, &upgrade_bytes).is_err() {
                viewer.close();
                inner.remove_viewer(&token, viewer.id);
                return;
            }

            let Ok(writer_stream) = stream.try_clone() else {
                viewer.close();
                inner.remove_viewer(&token, viewer.id);
                return;
            };
            let _ = stream.set_read_timeout(None);
            let _ = writer_stream.set_write_timeout(None);

            viewer.set_ready();

            let writer_viewer = Arc::clone(&viewer);
            let writer_inner = Arc::clone(inner);
            let writer_token = token.clone();
            let writer_handle = thread::Builder::new()
                .name("monio-obs-ws-writer".into())
                .spawn(move || {
                    run_writer_loop(writer_stream, writer_viewer, writer_inner, writer_token);
                });

            let Ok(writer_handle) = writer_handle else {
                viewer.close();
                inner.remove_viewer(&token, viewer.id);
                return;
            };

            run_reader_loop(stream, leftover, &viewer, inner, &token);
            viewer.close();
            inner.remove_viewer(&token, viewer.id);
            let _ = writer_handle.join();
        }
    }
}

fn run_writer_loop(
    mut stream: TcpStream,
    viewer: Arc<ViewerHandle>,
    inner: Arc<BridgeInner>,
    token: String,
) {
    while let Some(frame) = viewer.next_frame() {
        if write_and_flush(&mut stream, &frame).is_err() {
            break;
        }
    }
    viewer.close();
    inner.remove_viewer(&token, viewer.id);
}

fn run_reader_loop(
    stream: TcpStream,
    leftover: Vec<u8>,
    viewer: &Arc<ViewerHandle>,
    inner: &Arc<BridgeInner>,
    token: &str,
) {
    let mut reader = WsFrameReader::new(stream, leftover);
    while let Ok(frame) = reader.read_frame() {
        match frame.opcode {
            OP_CLOSE => break,
            OP_PING => viewer.offer_pong(&frame.payload),
            _ => {
                // Read-only server: ignore client commands and continuation/pong frames.
            }
        }
    }
    viewer.close();
    inner.remove_viewer(token, viewer.id);
}

struct ViewerQueue {
    ready: bool,
    closed: bool,
    control_q: VecDeque<Arc<[u8]>>,
    audio_q: VecDeque<Arc<[u8]>>,
    audio_bytes: usize,
    pending_video: Option<Arc<[u8]>>,
}

impl ViewerQueue {
    fn new(hello_json: &str) -> Self {
        let mut control_q = VecDeque::new();
        control_q.push_back(Arc::from(encode_frame(OP_TEXT, hello_json.as_bytes())));
        Self {
            ready: false,
            closed: false,
            control_q,
            audio_q: VecDeque::new(),
            audio_bytes: 0,
            pending_video: None,
        }
    }

    fn offer_video(&mut self, frame: &Arc<[u8]>) {
        if !self.closed {
            self.pending_video = Some(Arc::clone(frame));
        }
    }

    fn offer_audio(&mut self, frame: &Arc<[u8]>) {
        if self.closed {
            return;
        }
        self.audio_bytes = self.audio_bytes.saturating_add(frame.len());
        self.audio_q.push_back(Arc::clone(frame));
        while self.audio_bytes > MAX_AUDIO_BYTES && self.audio_q.len() > 1 {
            if let Some(dropped) = self.audio_q.pop_front() {
                self.audio_bytes = self.audio_bytes.saturating_sub(dropped.len());
            }
        }
    }

    fn offer_pong(&mut self, payload: &[u8]) {
        if !self.closed && self.control_q.len() < MAX_CONTROL_FRAMES {
            self.control_q
                .push_back(Arc::from(encode_frame(OP_PONG, payload)));
        }
    }

    fn pop_next(&mut self) -> Option<Arc<[u8]>> {
        if !self.ready || self.closed {
            return None;
        }
        if let Some(ctrl) = self.control_q.pop_front() {
            return Some(ctrl);
        }
        if let Some(audio) = self.audio_q.pop_front() {
            self.audio_bytes = self.audio_bytes.saturating_sub(audio.len());
            return Some(audio);
        }
        self.pending_video.take()
    }
}

struct ViewerHandle {
    id: u64,
    stream: TcpStream,
    queue: Mutex<ViewerQueue>,
    cv: Condvar,
}

impl ViewerHandle {
    fn new(id: u64, stream: TcpStream, hello_json: &str) -> Self {
        Self {
            id,
            stream,
            queue: Mutex::new(ViewerQueue::new(hello_json)),
            cv: Condvar::new(),
        }
    }

    fn set_ready(&self) {
        let mut q = lock(&self.queue);
        q.ready = true;
        self.cv.notify_all();
    }

    fn offer_video(&self, frame: &Arc<[u8]>) {
        let mut q = lock(&self.queue);
        q.offer_video(frame);
        self.cv.notify_one();
    }

    fn offer_audio(&self, frame: &Arc<[u8]>) {
        let mut q = lock(&self.queue);
        q.offer_audio(frame);
        self.cv.notify_one();
    }

    fn offer_pong(&self, payload: &[u8]) {
        let mut q = lock(&self.queue);
        q.offer_pong(payload);
        self.cv.notify_one();
    }

    fn close(&self) {
        {
            let mut q = lock(&self.queue);
            if q.closed {
                return;
            }
            q.closed = true;
            q.control_q.clear();
            q.audio_q.clear();
            q.audio_bytes = 0;
            q.pending_video = None;
            self.cv.notify_all();
        }
        let _ = self.stream.shutdown(Shutdown::Both);
    }

    fn next_frame(&self) -> Option<Arc<[u8]>> {
        let mut q = lock(&self.queue);
        loop {
            if q.closed {
                return None;
            }
            if let Some(frame) = q.pop_next() {
                return Some(frame);
            }
            q = self.cv.wait(q).unwrap_or_else(|e| e.into_inner());
        }
    }
}

fn encode_video_ws_frame(frame: &ObsVideoFrame) -> Arc<[u8]> {
    let payload_len = 17usize.saturating_add(frame.jpeg.len());
    let mut out = Vec::with_capacity(10 + payload_len);
    push_ws_header(&mut out, OP_BINARY, payload_len);
    out.push(1);
    out.extend_from_slice(&frame.pts_ns.to_be_bytes());
    out.extend_from_slice(&frame.width.to_be_bytes());
    out.extend_from_slice(&frame.height.to_be_bytes());
    out.extend_from_slice(&frame.jpeg);
    Arc::from(out)
}

fn encode_audio_ws_frame(chunk: &ObsAudioChunk) -> Arc<[u8]> {
    let payload_len = 19usize.saturating_add(chunk.f32le.len());
    let mut out = Vec::with_capacity(10 + payload_len);
    push_ws_header(&mut out, OP_BINARY, payload_len);
    out.push(2);
    out.extend_from_slice(&chunk.pts_ns.to_be_bytes());
    out.extend_from_slice(&chunk.sample_rate.to_be_bytes());
    out.extend_from_slice(&chunk.channels.to_be_bytes());
    out.extend_from_slice(&chunk.frames.to_be_bytes());
    out.extend_from_slice(&chunk.f32le);
    Arc::from(out)
}

fn push_ws_header(out: &mut Vec<u8>, opcode: u8, payload_len: usize) {
    out.push(0x80 | (opcode & 0x0f));
    if payload_len < 126 {
        out.push(payload_len as u8);
    } else if payload_len <= u16::MAX as usize {
        out.push(126);
        out.extend_from_slice(&(payload_len as u16).to_be_bytes());
    } else {
        out.push(127);
        out.extend_from_slice(&(payload_len as u64).to_be_bytes());
    }
}

fn write_and_flush(stream: &mut TcpStream, data: &[u8]) -> io::Result<()> {
    stream.write_all(data)?;
    stream.flush()
}

fn wait_interruptible(gate: &(Mutex<bool>, Condvar), duration: Duration) -> bool {
    let guard = lock(&gate.0);
    let (guard, _) = gate
        .1
        .wait_timeout_while(guard, duration, |stopped| !*stopped)
        .unwrap_or_else(|e| e.into_inner());
    *guard
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|e| e.into_inner())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode_ws_payload(frame: &[u8]) -> &[u8] {
        let len7 = frame[1] & 0x7f;
        match len7 {
            0..=125 => &frame[2..],
            126 => &frame[4..],
            _ => &frame[10..],
        }
    }

    #[test]
    fn viewer_queue_hello_first_and_latest_wins_video() {
        let mut q = ViewerQueue::new("{\"hello\":1,\"video\":true,\"audio\":false}");
        q.ready = true;

        let v1 = encode_video_ws_frame(&ObsVideoFrame {
            pts_ns: 1,
            width: 10,
            height: 20,
            jpeg: vec![1, 2],
        });
        let v2 = encode_video_ws_frame(&ObsVideoFrame {
            pts_ns: 2,
            width: 10,
            height: 20,
            jpeg: vec![3, 4],
        });
        let v3 = encode_video_ws_frame(&ObsVideoFrame {
            pts_ns: 3,
            width: 10,
            height: 20,
            jpeg: vec![5, 6],
        });

        q.offer_video(&v1);
        q.offer_video(&v2);
        q.offer_video(&v3);

        let first = q.pop_next().unwrap();
        assert_eq!(first[0] & 0x0f, OP_TEXT);
        assert_eq!(
            decode_ws_payload(&first),
            br#"{"hello":1,"video":true,"audio":false}"#
        );

        let second = q.pop_next().unwrap();
        let payload = decode_ws_payload(&second);
        assert_eq!(payload[0], 1);
        assert_eq!(u64::from_be_bytes(payload[1..9].try_into().unwrap()), 3);
        assert!(q.pop_next().is_none());
    }

    #[test]
    fn viewer_queue_audio_fifo_bounded_and_preserves_hello() {
        let mut q = ViewerQueue::new("{\"hello\":1,\"video\":false,\"audio\":true}");
        q.ready = true;

        for seq in 0u64..10 {
            let chunk = encode_audio_ws_frame(&ObsAudioChunk {
                pts_ns: seq,
                sample_rate: 48_000,
                channels: 2,
                frames: 12_000,
                f32le: vec![0; 48_000],
            });
            q.offer_audio(&chunk);
        }

        assert!(q.audio_bytes <= MAX_AUDIO_BYTES);

        let hello = q.pop_next().unwrap();
        assert_eq!(hello[0] & 0x0f, OP_TEXT);

        let mut pts_seen = Vec::new();
        while let Some(fr) = q.pop_next() {
            let payload = decode_ws_payload(&fr);
            assert_eq!(payload[0], 2);
            pts_seen.push(u64::from_be_bytes(payload[1..9].try_into().unwrap()));
        }
        assert!(pts_seen.len() < 10);
        assert_eq!(*pts_seen.last().unwrap(), 9);
        assert!(*pts_seen.first().unwrap() > 0);
    }
}
