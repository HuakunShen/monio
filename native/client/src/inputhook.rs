//! Client methods for groups `input-hook` and `input-inject` (G14). Embedder-only: `monio mcp` never exposes them.
//! A session needs `input.hook.listen` (and `input.hook.grab` to block, `input.hook.listen.keys` for printable key
//! content under a `keys: all` policy) or `input.inject` (`input.inject.keys` for keys). Events arrive by polling;
//! every `inputhook.poll` / `inputhook.state` is also the heartbeat the host's watchdog expects.
use crate::{Client, ClientError};
use serde_json::{Value, json};

impl Client {
    /// `inputhook.start`: `opts` may hold `grab`, `classes`, `block`, `rate`, `maxDurationSeconds`.
    #[cfg(feature = "input-hook")]
    pub fn inputhook_start(&mut self, opts: Value) -> Result<Value, ClientError> {
        self.call("inputhook.start", opts)
    }
    #[cfg(feature = "input-hook")]
    pub fn inputhook_stop(&mut self) -> Result<Value, ClientError> {
        self.call("inputhook.stop", json!({}))
    }
    #[cfg(feature = "input-hook")]
    pub fn inputhook_state(&mut self) -> Result<Value, ClientError> {
        self.call("inputhook.state", json!({}))
    }
    /// Up to `max` buffered events, waiting up to `timeout_ms` (host caps at 5000) when none are buffered.
    #[cfg(feature = "input-hook")]
    pub fn inputhook_poll(&mut self, max: u32, timeout_ms: u64) -> Result<Value, ClientError> {
        self.call(
            "inputhook.poll",
            json!({"max": max, "timeoutMs": timeout_ms}),
        )
    }
    /// `inputinject.send`: `target` must be approved for this session (`targets.pick`); pointer points are
    /// window-relative.
    #[cfg(feature = "input-inject")]
    pub fn inputinject_send(&mut self, target: &str, events: Value) -> Result<Value, ClientError> {
        self.call(
            "inputinject.send",
            json!({"target": target, "events": events}),
        )
    }
    #[cfg(feature = "input-inject")]
    pub fn inputinject_state(&mut self) -> Result<Value, ClientError> {
        self.call("inputinject.state", json!({}))
    }
}
