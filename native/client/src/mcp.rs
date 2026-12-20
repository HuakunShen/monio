//! Native MCP server for a running `monio-host`: `monio mcp --runtime-dir DIR [--http [PORT]]`.
//! Built on the official Rust MCP SDK (`rmcp`), so protocol negotiation, lifecycle, capabilities and the
//! Streamable HTTP transport are the SDK's, not ours. No JavaScript runtime. Cargo feature `mcp` (default);
//! `--no-default-features` builds the small CLI without tokio/rmcp.
//!
//! Read-only by default: the default tools are `monio_describe`, `monio_list_targets`, `monio_read_frame` and, per
//! compiled group, `monio_list_windows` (`window`) and `monio_get_window_state` (`ui-tree`). The `input-control`
//! tools (`monio_click`, `monio_type_text`, `monio_press_key`, `monio_scroll`, `monio_drag`, `monio_set_value`, `monio_move`)
//! ACT on a window; they are compiled but served only when named in `--tools`. They never use the foreground
//! FALLBACK; foreground MODE (`cursorMode: foreground`, also `monio_move`) needs `--allow-foreground` plus the host
//! operator's grant of `input.control.foreground`. `cursorMode: virtual` writes action locations into this session's
//! `pointer: virtual` recording instead (see `monio_record_start`).
//! There is no camera, microphone, raw HID injection or OBS tool here. The `record` and `trajectory` tools (features of the
//! same names) are compiled in only when those features are on, are off until named, and forward only to the host's
//! `record.start|stop|state` and `trajectory.start|stop|state` RPCs. They never call `record.release`, `record.discard`,
//! `trajectory.export` or `trajectory.discard`, and take no path: the embedder owns the files. A host refusal comes back as a
//! tool error with the host's `code` and `reason`, never its message text. The session only asks for the capabilities of
//! the selected tools; whatever the host refuses stays refused. The HTTP transport binds 127.0.0.1, requires a random
//! bearer token (printed once on stderr), rejects any request that carries an `Origin` header (the SDK's origin
//! validation with an empty allow-list) or a non-loopback `Host`, and caps the body at 1 MiB.
use crate::{Client, ClientError, host_restarted_error};
use monio_native_core::protocol::{TargetRef, b64};
use monio_native_core::registry::GROUPS;
use rmcp::{
    ErrorData, ServerHandler, ServiceExt,
    handler::server::{router::tool::ToolRouter, wrapper::Parameters},
    model::{CallToolResult, ContentBlock, Implementation, ServerCapabilities, ServerConfig},
    tool, tool_handler, tool_router,
    transport::{
        stdio,
        streamable_http_server::{
            StreamableHttpServerConfig, StreamableHttpService, session::local::LocalSessionManager,
        },
    },
};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

const MAX_BODY: usize = 1 << 20;

struct Inner {
    dir: PathBuf,
    client: Mutex<Option<Client>>,
    /// Capabilities the MCP session asks for: those of the selected tools only.
    caps: Vec<&'static str>,
    /// The host process (`hostId`) this MCP server first opened a session on. It never re-binds to another one.
    bound_host: Mutex<Option<String>>,
    /// Latched once a different host answered: every tool call then fails `stopped` + `hostRestarted` until this
    /// MCP process is restarted (the only way to get a session on the new host, with a fresh approval).
    restarted: AtomicBool,
}

#[derive(Clone)]
pub struct Server {
    inner: Arc<Inner>,
    tool_router: ToolRouter<Server>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchStep {
    /// RPC method name, e.g. `window.list`
    method: String,
    /// that method's params object (default {})
    #[serde(default)]
    params: Option<serde_json::Value>,
}

/// Arguments of `monio_batch`. Closed set.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct BatchArgs {
    /// steps run in order; each is checked exactly like the same call made alone (host ceiling 32, more is refused)
    steps: Vec<BatchStep>,
    /// stop at the first failed step (default true)
    #[serde(default)]
    stop_on_error: Option<bool>,
    /// refuse more steps than this (host ceiling 32)
    #[serde(default)]
    max_steps: Option<u64>,
}

/// Arguments of `monio_run_script`. Closed set.
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScriptArgs {
    /// control-flow script steps (`call`, `if`, `repeat`); validated statically before running
    steps: Vec<serde_json::Value>,
    /// stop at the first failed call step (default true)
    #[serde(default)]
    stop_on_error: Option<bool>,
    /// refuse more executed calls than this (host ceiling 32)
    #[serde(default)]
    max_steps: Option<u64>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReadFrameArgs {
    /// target id from monio_list_targets
    target: String,
}

fn err_result(e: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(e)])
}

/// Tool-error text of the `hostRestarted` refusal (code and reason only, like `typed_err`).
fn restarted_text() -> String {
    serde_json::json!({"code": "stopped", "reason": "hostRestarted"}).to_string()
}

impl Inner {
    /// Connects and opens the session, but only on the host process this server is bound to (the first one it
    /// met). Another host id latches `restarted` and the new connection is closed before any session exists.
    fn connect_bound(&self) -> Result<Client, ClientError> {
        if self.restarted.load(Ordering::SeqCst) {
            return Err(host_restarted_error("mcp"));
        }
        let mut c = Client::connect(&self.dir, "monio-mcp")?;
        let mut b = self
            .bound_host
            .lock()
            .map_err(|_| ClientError::Protocol("client state poisoned".into()))?;
        if b.as_deref().is_some_and(|h| h != c.host_id()) {
            self.restarted.store(true, Ordering::SeqCst);
            return Err(host_restarted_error("mcp"));
        }
        c.open_session_with(&self.caps)?;
        *b = Some(c.host_id().to_string());
        Ok(c)
    }

    /// After a failed call: is a DIFFERENT host process now serving the runtime dir? Connects (hello only, no
    /// session) to find out; latches `restarted` when so. No host at all is not a restart (yet).
    fn probe_restarted(&self) -> bool {
        if self.restarted.load(Ordering::SeqCst) {
            return true;
        }
        let bound = self.bound_host.lock().ok().and_then(|b| b.clone());
        let Some(bound) = bound else { return false };
        match Client::connect(&self.dir, "monio-mcp-probe") {
            Ok(c) if c.host_id() != bound => {
                self.restarted.store(true, Ordering::SeqCst);
                true
            }
            _ => false,
        }
    }

    fn with_client<T>(
        &self,
        f: impl FnOnce(&mut Client) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut g = self.client.lock().map_err(|_| "poisoned".to_string())?;
        if g.is_none() {
            let c = self.connect_bound().map_err(|e| {
                if e.is_host_restarted() {
                    restarted_text()
                } else {
                    e.to_string()
                }
            })?;
            *g = Some(c);
        }
        let r = f(g.as_mut().unwrap());
        if r.is_err() {
            *g = None; // reconnect (and re-check grants) next time
            if self.probe_restarted() {
                return Err(restarted_text());
            }
        }
        r
    }

    /// Record and trajectory calls. Only a broken connection is dropped: a refused call (an RPC error) keeps the
    /// session, because closing the session ends the owner's recording or trajectory (host lifecycle rule).
    fn with_session<T>(
        &self,
        f: impl FnOnce(&mut Client) -> Result<T, ClientError>,
    ) -> Result<T, ClientError> {
        let mut g = self
            .client
            .lock()
            .map_err(|_| ClientError::Protocol("client state poisoned".into()))?;
        if g.is_none() {
            *g = Some(self.connect_bound()?);
        }
        let r = f(g.as_mut().unwrap());
        if matches!(r, Err(ClientError::Io(_) | ClientError::Protocol(_))) {
            *g = None; // the connection is gone: reconnect next time (same host process only)
            if self.probe_restarted() {
                return Err(host_restarted_error("mcp"));
            }
        }
        r
    }
}

#[tool_router]
impl Server {
    /// Serves the default tool set: every compiled tool except the acting ones, which are compiled but off until
    /// named in a launch selection (`select_tools`, `monio mcp --tools`).
    pub fn new(dir: &Path) -> Self {
        let on: Vec<&str> = tools().filter(|t| on_by_default(t)).map(|t| t.0).collect();
        let mut router = Self::full_router();
        for t in tools().filter(|t| !on_by_default(t)) {
            router.remove_route(t.0);
        }
        Self {
            inner: Arc::new(Inner {
                dir: dir.to_path_buf(),
                client: Mutex::new(None),
                caps: caps_for(&on),
                bound_host: Mutex::new(None),
                restarted: AtomicBool::new(false),
            }),
            tool_router: router,
        }
    }

    fn full_router() -> ToolRouter<Self> {
        #[allow(unused_mut)]
        let mut router = Self::tool_router();
        #[cfg(feature = "window")]
        {
            router += Self::window_router();
        }
        #[cfg(feature = "ui-tree")]
        {
            router += Self::ui_tree_router();
        }
        #[cfg(feature = "input-control")]
        {
            router += Self::input_router();
        }
        #[cfg(feature = "display")]
        {
            router += Self::display_router();
        }
        #[cfg(feature = "record")]
        {
            router += Self::record_router();
        }
        #[cfg(feature = "trajectory")]
        {
            router += Self::trajectory_router();
        }
        #[cfg(feature = "menu")]
        {
            router += Self::menu_router();
        }
        #[cfg(feature = "scroll-capture")]
        {
            router += Self::scroll_capture_router();
        }
        #[cfg(feature = "cursor")]
        {
            router += Self::cursor_router();
        }
        router
    }

    #[tool(
        description = "Describe this monio host build: capability groups available or not compiled in, capabilities and served methods."
    )]
    async fn monio_describe(&self) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| c.describe().map_err(|e| e.to_string()))
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => err_result(e),
        })
    }

    #[tool(description = "List the windows this monio host has approved for reading.")]
    async fn monio_list_targets(&self) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| c.targets().map_err(|e| e.to_string()))
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(t) => CallToolResult::success(vec![ContentBlock::text(
                serde_json::to_string(&t).unwrap_or_default(),
            )]),
            Err(e) => err_result(e),
        })
    }

    #[tool(
        description = "Run several host RPC calls in order in one round trip (group batch). Each step is authorised exactly like the same call made alone with this session's grants: a step the session lacks the grant for fails that step, a batch cannot contain a batch, and an expired token fails only its step. Returns per-step ok/result or error and stoppedAt."
    )]
    async fn monio_batch(
        &self,
        Parameters(a): Parameters<BatchArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let steps: Vec<serde_json::Value> = a
            .steps
            .into_iter()
            .map(|s| serde_json::json!({"method": s.method, "params": s.params.unwrap_or_else(|| serde_json::json!({}))}))
            .collect();
        let mut p = serde_json::json!({"steps": steps});
        if let Some(v) = a.stop_on_error {
            p["stopOnError"] = v.into();
        }
        if let Some(v) = a.max_steps {
            p["maxSteps"] = v.into();
        }
        session_tool(self.inner.clone(), "monio_batch", move |c| {
            c.call("batch.run", p)
        })
        .await
    }

    #[tool(
        description = "Run a bounded control-flow script on the host (group batch, method batch.script): call steps with saveAs and $var interpolation, if branches, and bounded repeat loops."
    )]
    async fn monio_run_script(
        &self,
        Parameters(a): Parameters<ScriptArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::json!({"steps": a.steps});
        if let Some(v) = a.stop_on_error {
            p["stopOnError"] = v.into();
        }
        if let Some(v) = a.max_steps {
            p["maxSteps"] = v.into();
        }
        session_tool(self.inner.clone(), "monio_run_script", move |c| {
            c.call("batch.script", p)
        })
        .await
    }

    #[tool(description = "Read one current frame of an approved window. Returns an image.")]
    async fn monio_read_frame(
        &self,
        Parameters(a): Parameters<ReadFrameArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| {
                let t = TargetRef(a.target);
                c.pick(&t).map_err(|e| e.to_string())?;
                let sub = c.subscribe(&t, 5).map_err(|e| e.to_string())?;
                c.next_frame(&sub, 3000).map_err(|e| e.to_string())
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok((m, bytes)) => {
                let mime = if m.format.starts_with("image/") {
                    m.format.clone()
                } else {
                    "application/octet-stream".into()
                };
                CallToolResult::success(vec![
                    ContentBlock::image(b64(&bytes), mime),
                    ContentBlock::text(format!(
                        "{}x{} {} seq={}",
                        m.pixel_size[0], m.pixel_size[1], m.format, m.seq
                    )),
                ])
            }
            Err(e) => err_result(e),
        })
    }
}

/// Run one blocking host call and return its JSON as text (or the host's refusal as a tool error).
async fn json_tool(
    inner: Arc<Inner>,
    f: impl FnOnce(&mut Client) -> Result<serde_json::Value, String> + Send + 'static,
) -> Result<CallToolResult, ErrorData> {
    let r = tokio::task::spawn_blocking(move || inner.with_client(f))
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(match r {
        Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
        Err(e) => err_result(e),
    })
}

#[cfg(feature = "window")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct WindowFrameArgs {
    x: f64,
    y: f64,
    w: f64,
    h: f64,
}

#[cfg(feature = "window")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ManageWindowArgs {
    /// operation: focus, setFrame, launchApp, or killApp
    op: String,
    /// target id from monio_list_targets or monio_list_windows (for focus / setFrame)
    #[serde(default)]
    target: Option<String>,
    /// native window id from monio_list_windows (for focus / setFrame)
    #[serde(default)]
    window_id: Option<String>,
    /// process id (for focus / killApp)
    #[serde(default)]
    pid: Option<i64>,
    /// window frame {x, y, w, h} in display points (required for setFrame, w > 0 and h > 0)
    #[serde(default)]
    frame: Option<WindowFrameArgs>,
    /// application bundle identifier (for launchApp / killApp)
    #[serde(default)]
    bundle_id: Option<String>,
    /// application bundle path (for launchApp)
    #[serde(default)]
    app_path: Option<String>,
    /// force termination (optional for killApp, default false)
    #[serde(default)]
    force: Option<bool>,
}

#[cfg(feature = "window")]
#[tool_router(router = window_router)]
impl Server {
    #[tool(
        description = "List desktop windows: app, pid, window id, on-screen flag and frame. A window that is also a capture target carries a `target` id; titles appear only for windows approved for this session."
    )]
    async fn monio_list_windows(&self) -> Result<CallToolResult, ErrorData> {
        json_tool(self.inner.clone(), |c| {
            c.call("window.list", serde_json::json!({}))
                .map_err(|e| e.to_string())
        })
        .await
    }

    #[tool(
        description = "Manage windows and apps (group window, capability window.manage): focus/raise a window or pid, setFrame {x,y,w,h}, launchApp (bundleId or appPath), or killApp (pid or bundleId). Window-targeted ops require an approved window."
    )]
    async fn monio_manage_window(
        &self,
        Parameters(a): Parameters<ManageWindowArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        json_tool(self.inner.clone(), move |c| {
            let mut p = serde_json::json!({ "op": a.op });
            if let Some(t) = a.target {
                c.pick(&TargetRef(t.clone())).map_err(|e| e.to_string())?;
                p["target"] = t.into();
            }
            if let Some(wid) = a.window_id {
                p["windowId"] = wid.into();
            }
            if let Some(pid) = a.pid {
                p["pid"] = pid.into();
            }
            if let Some(f) = a.frame {
                p["frame"] = serde_json::json!({"x": f.x, "y": f.y, "w": f.w, "h": f.h});
            }
            if let Some(bid) = a.bundle_id {
                p["bundleId"] = bid.into();
            }
            if let Some(ap) = a.app_path {
                p["appPath"] = ap.into();
            }
            if let Some(force) = a.force {
                p["force"] = force.into();
            }
            c.call("window.manage", p).map_err(|e| e.to_string())
        })
        .await
    }
}

#[cfg(feature = "ui-tree")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
struct WindowStateArgs {
    /// target id of the window (from monio_list_targets or monio_list_windows)
    target: String,
    /// deepest level returned (0 = the window only; default 32, max 64)
    #[serde(default, rename = "maxDepth")]
    max_depth: Option<u64>,
    /// most elements returned (default 500, max 2000)
    #[serde(default, rename = "maxElements")]
    max_elements: Option<u64>,
}

#[cfg(feature = "ui-tree")]
#[tool_router(router = ui_tree_router)]
impl Server {
    #[tool(
        description = "Accessibility tree of one approved window as a new snapshot: role, label, value, frame and actionable flag per element, each with an elementToken `<snapshotId>:<n>`. A new snapshot of the window replaces the previous one; tokens of a replaced snapshot are refused as stale."
    )]
    async fn monio_get_window_state(
        &self,
        Parameters(a): Parameters<WindowStateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        json_tool(self.inner.clone(), move |c| {
            let t = TargetRef(a.target);
            c.pick(&t).map_err(|e| e.to_string())?;
            let mut p = serde_json::json!({"target": t.0});
            if let Some(d) = a.max_depth {
                p["maxDepth"] = d.into();
            }
            if let Some(n) = a.max_elements {
                p["maxElements"] = n.into();
            }
            c.call("ui.snapshot", p).map_err(|e| e.to_string())
        })
        .await
    }
}

/// Arguments shared by the input tools; each tool fills `op`. Pixel coordinates are window-relative points.
/// The foreground FALLBACK (`allowForeground`) is never sent over MCP; foreground MODE is `cursorMode: foreground`,
/// which the host refuses unless this server asked for `input.control.foreground` (`--allow-foreground`) and the
/// host operator granted it.
#[cfg(feature = "input-control")]
#[derive(Default, serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct InputArgs {
    /// element token from monio_get_window_state (preferred)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    element_token: Option<String>,
    /// target id of an approved window (needed for pixel, key and focused-element typing)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// window-relative x in points
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    /// left (default) or right
    #[serde(default, skip_serializing_if = "Option::is_none")]
    button: Option<String>,
    /// 1 (default) or 2 for a double click
    #[serde(default, skip_serializing_if = "Option::is_none")]
    count: Option<u32>,
    /// background (default; virtual while this session records with pointer virtual), virtual (write the location
    /// into this session's pointer-virtual recording, action stays in the background) or foreground (eased real
    /// pointer, window activated; needs the server started with --allow-foreground and the host grant)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct TypeArgs {
    text: String,
    /// text field to type into; without it, the window's focused element receives the text
    #[serde(default, skip_serializing_if = "Option::is_none")]
    element_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// background (default; virtual while this session records with pointer virtual), virtual (write the location
    /// into this session's pointer-virtual recording, action stays in the background) or foreground (eased real
    /// pointer, window activated; needs the server started with --allow-foreground and the host grant)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct KeyArgs {
    target: String,
    /// key name: a letter or digit, return, tab, space, escape, delete, left, right, up, down, home, end, pageup, pagedown, f1..f12
    key: String,
    /// any of cmd, shift, alt, ctrl, fn
    #[serde(default)]
    modifiers: Vec<String>,
    /// background (default; virtual while this session records with pointer virtual), virtual (write the location
    /// into this session's pointer-virtual recording, action stays in the background) or foreground (eased real
    /// pointer, window activated; needs the server started with --allow-foreground and the host grant)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct ScrollArgs {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    element_token: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    /// points to scroll right (negative: left)
    #[serde(default)]
    dx: f64,
    /// points to scroll down (negative: up)
    #[serde(default)]
    dy: f64,
    /// background (default; virtual while this session records with pointer virtual), virtual (write the location
    /// into this session's pointer-virtual recording, action stays in the background) or foreground (eased real
    /// pointer, window activated; needs the server started with --allow-foreground and the host grant)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct DragArgs {
    target: String,
    x: f64,
    y: f64,
    to_x: f64,
    to_y: f64,
    /// background (default; virtual while this session records with pointer virtual), virtual (write the location
    /// into this session's pointer-virtual recording, action stays in the background) or foreground (eased real
    /// pointer, window activated; needs the server started with --allow-foreground and the host grant)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
/// Arguments of `monio_move`: a pointer move with no click. Needs cursorMode virtual or foreground.
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct MoveArgs {
    /// element token from monio_get_window_state (moves to its centre)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    element_token: Option<String>,
    /// target id of an approved window (with x, y)
    #[serde(default, skip_serializing_if = "Option::is_none")]
    target: Option<String>,
    /// window-relative x in points
    #[serde(default, skip_serializing_if = "Option::is_none")]
    x: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    y: Option<f64>,
    /// virtual (default while this session records with pointer virtual) or foreground; background is refused
    #[serde(default, skip_serializing_if = "Option::is_none")]
    cursor_mode: Option<String>,
}
#[cfg(feature = "input-control")]
#[derive(serde::Serialize, serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase")]
struct SetValueArgs {
    element_token: String,
    value: String,
}

#[cfg(feature = "input-control")]
impl Server {
    /// Approve the window (through the host's policy) when a target is given, then run `input.act`.
    async fn act(
        &self,
        op: &'static str,
        args: impl serde::Serialize,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::to_value(args).unwrap_or_default();
        p["op"] = op.into();
        let tool = match op {
            "type" => "monio_type_text",
            "key" => "monio_press_key",
            "click" => "monio_click",
            "scroll" => "monio_scroll",
            "drag" => "monio_drag",
            "set_value" => "monio_set_value",
            _ => "monio_move",
        };
        // Like the record tools: a refusal keeps the session (closing it would end this session's recording, the
        // one a virtual cursor writes into) and comes back as the host's typed code and reason, never its text.
        session_tool(self.inner.clone(), tool, move |c| {
            if let Some(t) = p.get("target").and_then(|v| v.as_str()) {
                c.pick(&TargetRef(t.into()))?;
            }
            c.call("input.act", p)
        })
        .await
    }
}

#[cfg(feature = "input-control")]
#[tool_router(router = input_router)]
impl Server {
    #[tool(
        description = "Click in an approved window without raising it: by elementToken (accessibility press) or window-relative x,y (events posted to the app). Returns delivery {mode, effect}."
    )]
    async fn monio_click(
        &self,
        Parameters(a): Parameters<InputArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("click", a).await
    }
    #[tool(
        description = "Type text into a text field (elementToken) or the window's focused element (target). Secure fields are refused."
    )]
    async fn monio_type_text(
        &self,
        Parameters(a): Parameters<TypeArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("type", a).await
    }
    #[tool(
        description = "Press a key or hotkey (key + modifiers) in an approved window, delivered to its app."
    )]
    async fn monio_press_key(
        &self,
        Parameters(a): Parameters<KeyArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("key", a).await
    }
    #[tool(
        description = "Scroll at an element or window-relative point of an approved window by dx, dy points."
    )]
    async fn monio_scroll(
        &self,
        Parameters(a): Parameters<ScrollArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("scroll", a).await
    }
    #[tool(
        description = "Drag from x,y to toX,toY (window-relative points) in an approved window."
    )]
    async fn monio_drag(
        &self,
        Parameters(a): Parameters<DragArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("drag", a).await
    }
    #[tool(
        description = "Set the value of an element (elementToken) through accessibility. Secure fields are refused."
    )]
    async fn monio_set_value(
        &self,
        Parameters(a): Parameters<SetValueArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("set_value", a).await
    }
    #[tool(
        description = "Move the pointer to an element (elementToken) or window-relative x,y of an approved window, without clicking. cursorMode virtual writes the move into this session's pointer-virtual recording; foreground moves the real pointer along an eased path (hover). Background is refused (reason moveNeedsCursorMode)."
    )]
    async fn monio_move(
        &self,
        Parameters(a): Parameters<MoveArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        self.act("move", a).await
    }
}

/// A host refusal of a record or trajectory tool: `{tool, code, reason}` from the typed RPC error (wire strings, e.g.
/// `notAuthorized` + `notGranted`). A transport failure has no host code and is reported as `internal` + `transport`.
fn typed_err(tool: &str, e: ClientError) -> CallToolResult {
    let (code, reason) = match e {
        ClientError::Rpc(r) => (serde_json::json!(r.code), r.reason),
        _ => (serde_json::json!("internal"), Some("transport".to_string())),
    };
    err_result(serde_json::json!({"tool": tool, "code": code, "reason": reason}).to_string())
}

/// One record or trajectory call on the session: the host's JSON as text, or a typed refusal (see `typed_err`).
async fn session_tool(
    inner: Arc<Inner>,
    tool: &'static str,
    f: impl FnOnce(&mut Client) -> Result<serde_json::Value, ClientError> + Send + 'static,
) -> Result<CallToolResult, ErrorData> {
    let r = tokio::task::spawn_blocking(move || inner.with_session(f))
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
    Ok(match r {
        Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
        Err(e) => typed_err(tool, e),
    })
}

/// A refusal of a display tool as the typed JSON text every group tool uses (code and reason, never the message).
#[cfg(feature = "display")]
fn display_err(tool: &str, e: ClientError) -> String {
    let (code, reason) = match e {
        ClientError::Rpc(r) => (serde_json::json!(r.code), r.reason),
        _ => (serde_json::json!("internal"), Some("transport".to_string())),
    };
    serde_json::json!({"tool": tool, "code": code, "reason": reason}).to_string()
}

/// Arguments of `monio_screenshot_display`. Closed set. `region` is in display-local PIXELS, top-left origin.
#[cfg(feature = "display")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScreenshotArgs {
    /// display id from monio_list_displays
    display_id: String,
    /// optional crop {x,y,w,h} in whole pixels of that display's bitmap, origin top-left; must lie inside the display (never clamped)
    #[serde(default)]
    region: Option<serde_json::Value>,
    /// png (default) or jpeg
    #[serde(default)]
    format: Option<String>,
    /// largest image in bytes (default and maximum 180000: the image travels inline)
    #[serde(default)]
    max_bytes: Option<u64>,
}

#[cfg(feature = "display")]
#[derive(serde::Deserialize, serde::Serialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ZoomRegionArgs {
    x: i64,
    y: i64,
    w: i64,
    h: i64,
}

#[cfg(feature = "display")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ZoomArgs {
    /// display id from monio_list_displays (defaults to primary display when omitted)
    #[serde(default)]
    display_id: Option<String>,
    /// display-local pixel region {x,y,w,h}, origin top-left; must lie inside the display (never clamped)
    #[serde(default)]
    region: Option<ZoomRegionArgs>,
    /// top-left pixel x (alternative to `region`)
    #[serde(default)]
    x: Option<i64>,
    /// top-left pixel y (alternative to `region`)
    #[serde(default)]
    y: Option<i64>,
    /// region width in pixels (alternative to `region`)
    #[serde(default)]
    w: Option<i64>,
    /// region height in pixels (alternative to `region`)
    #[serde(default)]
    h: Option<i64>,
    /// png (default) or jpeg
    #[serde(default)]
    format: Option<String>,
    /// largest image in bytes (default and maximum 180000: the image travels inline)
    #[serde(default)]
    max_bytes: Option<u64>,
}

#[cfg(feature = "display")]
#[tool_router(router = display_router)]
impl Server {
    #[tool(
        description = "List the displays: id, primary flag, frame in global points, pixel size, scale and whether this session approved the display. Region coordinates of monio_screenshot_display are pixels of these displays, top-left origin."
    )]
    async fn monio_list_displays(&self) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| {
                c.call("display.list", serde_json::json!({}))
                    .map_err(|e| display_err("monio_list_displays", e))
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(v) => CallToolResult::success(vec![ContentBlock::text(v.to_string())]),
            Err(e) => err_result(e),
        })
    }
    #[tool(
        description = "One-shot screenshot of a whole display or a pixel region of it (group display, capability screen.display.read). The host asks its owner to approve the display; nothing is saved by the host. Returns an image. Refusals are tool errors with code and reason (e.g. consentNeeded/screenRecordingNotGranted, badRequest/regionOutsideDisplay, resourceLimit/maxBytesExceeded)."
    )]
    async fn monio_screenshot_display(
        &self,
        Parameters(a): Parameters<ScreenshotArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| {
                const T: &str = "monio_screenshot_display";
                c.call(
                    "display.pick",
                    serde_json::json!({"displayId": a.display_id}),
                )
                .map_err(|e| display_err(T, e))?;
                let mut p = serde_json::json!({"displayId": a.display_id});
                if let Some(r) = a.region {
                    p["region"] = r;
                }
                if let Some(f) = a.format {
                    p["format"] = f.into();
                }
                if let Some(n) = a.max_bytes {
                    p["maxBytes"] = n.into();
                }
                c.call("display.capture", p).map_err(|e| display_err(T, e))
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(mut v) => {
                let data = v
                    .as_object_mut()
                    .and_then(|o| o.remove("dataB64"))
                    .unwrap_or_default();
                let mime = v["mime"].as_str().unwrap_or("image/png").to_string();
                CallToolResult::success(vec![
                    ContentBlock::image(data.as_str().unwrap_or_default().to_string(), mime),
                    ContentBlock::text(v.to_string()),
                ])
            }
            Err(e) => err_result(e),
        })
    }

    #[tool(
        description = "Zoom into a display-local pixel region {x,y,w,h} of a display (group display, capability screen.display.read). Convenience wrapper over display.capture for CUA zoom parity; returns an image."
    )]
    async fn monio_zoom(
        &self,
        Parameters(a): Parameters<ZoomArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        const T: &str = "monio_zoom";
        let has_flat = a.x.is_some() || a.y.is_some() || a.w.is_some() || a.h.is_some();
        let region_val = match (a.region, a.x, a.y, a.w, a.h) {
            (Some(_), _, _, _, _) if has_flat => {
                return Ok(err_result(
                    serde_json::json!({"tool": T, "code": "badRequest", "reason": "badRegion"})
                        .to_string(),
                ));
            }
            (Some(r), None, None, None, None) => {
                serde_json::json!({"x": r.x, "y": r.y, "w": r.w, "h": r.h})
            }
            (None, Some(x), Some(y), Some(w), Some(h)) => {
                serde_json::json!({"x": x, "y": y, "w": w, "h": h})
            }
            _ => {
                return Ok(err_result(
                    serde_json::json!({"tool": T, "code": "badRequest", "reason": "badRegion"})
                        .to_string(),
                ));
            }
        };
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_client(|c| {
                let display_id = match a.display_id {
                    Some(id) => id,
                    None => {
                        let list = c
                            .call("display.list", serde_json::json!({}))
                            .map_err(|e| display_err(T, e))?;
                        let displays = list["displays"].as_array().ok_or_else(|| {
                            serde_json::json!({"tool": T, "code": "notFound", "reason": "unknownDisplay"}).to_string()
                        })?;
                        let chosen = displays
                            .iter()
                            .find(|d| d["primary"].as_bool() == Some(true))
                            .or_else(|| displays.first())
                            .and_then(|d| d["displayId"].as_str())
                            .ok_or_else(|| {
                                serde_json::json!({"tool": T, "code": "notFound", "reason": "unknownDisplay"}).to_string()
                            })?;
                        chosen.to_string()
                    }
                };
                c.call(
                    "display.pick",
                    serde_json::json!({"displayId": display_id}),
                )
                .map_err(|e| display_err(T, e))?;
                let mut p = serde_json::json!({"displayId": display_id, "region": region_val});
                if let Some(f) = a.format {
                    p["format"] = f.into();
                }
                if let Some(n) = a.max_bytes {
                    p["maxBytes"] = n.into();
                }
                c.call("display.capture", p).map_err(|e| display_err(T, e))
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(mut v) => {
                let data = v
                    .as_object_mut()
                    .and_then(|o| o.remove("dataB64"))
                    .unwrap_or_default();
                let mime = v["mime"].as_str().unwrap_or("image/png").to_string();
                CallToolResult::success(vec![
                    ContentBlock::image(data.as_str().unwrap_or_default().to_string(), mime),
                    ContentBlock::text(v.to_string()),
                ])
            }
            Err(e) => err_result(e),
        })
    }
}

/// Arguments of `monio_record_start`. Closed set: an unknown field (a path, a directory) is refused by name.
#[cfg(feature = "record")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordStartArgs {
    /// target id of an approved window (monio_list_targets); required when video is true
    #[serde(default)]
    target: Option<String>,
    /// record the window's video (default true)
    #[serde(default)]
    video: Option<bool>,
    /// system audio: needs the audio.system grant, which this tool does not request (refused as notGranted)
    #[serde(default)]
    system_audio: Option<bool>,
    /// microphone: needs the audio.mic grant, which this tool does not request (refused as notGranted)
    #[serde(default)]
    mic: Option<bool>,
    /// cursor handling: `embedded` (default: cursor in the video pixels only), `separate` (clean video plus a
    /// pointer track for the editor) or `both` (cursor in the video pixels and a pointer track for auto zoom)
    #[serde(default)]
    cursor: Option<String>,
    /// pointer track source with cursor `separate`: `sampled` (default: the real pointer) or `virtual` (the real
    /// pointer is never sampled; this session's monio_click/drag/scroll/move locations are written as a smooth path)
    #[serde(default)]
    pointer: Option<String>,
    /// media-time ceiling in seconds; the session may ask lower than the host owner's limit, never higher
    #[serde(default)]
    max_duration_s: Option<u64>,
    /// byte ceiling; lower than the host owner's limit only
    #[serde(default)]
    max_bytes: Option<u64>,
    /// free-space floor in bytes; higher than the host owner's floor only
    #[serde(default)]
    min_free_bytes: Option<u64>,
}

#[cfg(feature = "record")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordIdArgs {
    /// recording id returned by monio_record_start
    recording_id: String,
}

#[cfg(feature = "record")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct RecordStateArgs {
    /// recording id; without it the newest recording of this session
    #[serde(default)]
    recording_id: Option<String>,
}

#[cfg(feature = "record")]
#[tool_router(router = record_router)]
impl Server {
    #[tool(
        description = "Start a screen recording of one approved window into the host owner's recordings directory (group record). Returns the recording id and state; files are handed over by the embedder, never by this tool. Refusals are tool errors with code and reason (e.g. notAuthorized/notGranted, busy/alreadyRecording, unsupported/backendUnavailable)."
    )]
    async fn monio_record_start(
        &self,
        Parameters(a): Parameters<RecordStartArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::Map::new();
        if let Some(t) = a.target.clone() {
            p.insert("target".into(), t.into());
        }
        if let Some(v) = a.video {
            p.insert("video".into(), v.into());
        }
        if let Some(v) = a.system_audio {
            p.insert("systemAudio".into(), v.into());
        }
        if let Some(v) = a.mic {
            p.insert("mic".into(), v.into());
        }
        if let Some(v) = a.cursor {
            p.insert("cursor".into(), v.into());
        }
        if let Some(v) = a.pointer {
            p.insert("pointer".into(), v.into());
        }
        if let Some(v) = a.max_duration_s {
            p.insert("maxDurationS".into(), v.into());
        }
        if let Some(v) = a.max_bytes {
            p.insert("maxBytes".into(), v.into());
        }
        if let Some(v) = a.min_free_bytes {
            p.insert("minFreeBytes".into(), v.into());
        }
        let target = a.target;
        session_tool(self.inner.clone(), "monio_record_start", move |c| {
            // The target must be approved for this session before the host will record it.
            if let Some(t) = target {
                c.pick(&TargetRef(t))?;
            }
            c.call("record.start", serde_json::Value::Object(p))
        })
        .await
    }
    #[tool(
        description = "Stop a screen recording (group record). Idempotent for a finished recording. Returns the state and reason; the files stay in the host's recordings directory for the embedder."
    )]
    async fn monio_record_stop(
        &self,
        Parameters(a): Parameters<RecordIdArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        session_tool(self.inner.clone(), "monio_record_stop", move |c| {
            c.call(
                "record.stop",
                serde_json::json!({"recordingId": a.recording_id}),
            )
        })
        .await
    }
    #[tool(
        description = "State of a screen recording of this session (group record): state, reason, event sequence and limits."
    )]
    async fn monio_record_state(
        &self,
        Parameters(a): Parameters<RecordStateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let p = match a.recording_id {
            Some(id) => serde_json::json!({"recordingId": id}),
            None => serde_json::json!({}),
        };
        session_tool(self.inner.clone(), "monio_record_state", move |c| {
            c.call("record.state", p)
        })
        .await
    }
}

/// Arguments of `monio_trajectory_start`. Closed set: no path, no directory.
#[cfg(feature = "trajectory")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrajectoryStartArgs {
    /// the host's trajectory options object (what is recorded per turn); the host validates it and refuses what it does not allow
    #[serde(default)]
    options: Option<serde_json::Value>,
    /// turn ceiling; lower than the host owner's limit only
    #[serde(default)]
    max_turns: Option<u64>,
    /// byte ceiling; lower than the host owner's limit only
    #[serde(default)]
    max_bytes: Option<u64>,
}

#[cfg(feature = "trajectory")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrajIdArgs {
    /// trajectory id returned by monio_trajectory_start
    traj_id: String,
}

#[cfg(feature = "trajectory")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct TrajStateArgs {
    /// trajectory id; without it the newest trajectory of this session
    #[serde(default)]
    traj_id: Option<String>,
}

#[cfg(feature = "trajectory")]
#[tool_router(router = trajectory_router)]
impl Server {
    #[tool(
        description = "Start a trajectory: an audit folder of the turns (calls) this session makes to the host (group trajectory). Off unless started; written only into the host owner's trajectory directory. Refusals are tool errors with code and reason."
    )]
    async fn monio_trajectory_start(
        &self,
        Parameters(a): Parameters<TrajectoryStartArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::Map::new();
        if let Some(o) = a.options {
            p.insert("options".into(), o);
        }
        if let Some(v) = a.max_turns {
            p.insert("maxTurns".into(), v.into());
        }
        if let Some(v) = a.max_bytes {
            p.insert("maxBytes".into(), v.into());
        }
        session_tool(self.inner.clone(), "monio_trajectory_start", move |c| {
            c.call("trajectory.start", serde_json::Value::Object(p))
        })
        .await
    }
    #[tool(
        description = "Stop the trajectory of this session (group trajectory). The folder stays in the host owner's trajectory directory; the embedder exports or discards it."
    )]
    async fn monio_trajectory_stop(
        &self,
        Parameters(a): Parameters<TrajIdArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        session_tool(self.inner.clone(), "monio_trajectory_stop", move |c| {
            c.call("trajectory.stop", serde_json::json!({"trajId": a.traj_id}))
        })
        .await
    }
    #[tool(
        description = "State of a trajectory of this session (group trajectory): state, turn count and limits."
    )]
    async fn monio_trajectory_state(
        &self,
        Parameters(a): Parameters<TrajStateArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let p = match a.traj_id {
            Some(id) => serde_json::json!({"trajId": id}),
            None => serde_json::json!({}),
        };
        session_tool(self.inner.clone(), "monio_trajectory_state", move |c| {
            c.call("trajectory.state", p)
        })
        .await
    }
}

#[cfg(feature = "menu")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ListMenusArgs {
    /// target id of an approved window (from monio_list_targets)
    target: String,
    /// maximum menu tree depth (default 8, ceiling 8)
    #[serde(default)]
    max_depth: Option<u64>,
    /// optional target process id fallback when window metadata is absent
    #[serde(default)]
    pid: Option<i64>,
}

#[cfg(feature = "menu")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct InvokeMenuArgs {
    /// target id of an approved window (from monio_list_targets)
    target: String,
    /// non-empty menu bar item path, e.g. ["Edit", "Copy"]
    path: Vec<String>,
    /// optional target process id fallback when window metadata is absent
    #[serde(default)]
    pid: Option<i64>,
}

#[cfg(feature = "menu")]
#[tool_router(router = menu_router)]
impl Server {
    #[tool(
        description = "List application menu bar items of an approved window (group menu, capability menu.read)."
    )]
    async fn monio_list_menus(
        &self,
        Parameters(a): Parameters<ListMenusArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        session_tool(self.inner.clone(), "monio_list_menus", move |c| {
            let t = TargetRef(a.target);
            c.pick(&t)?;
            let mut p = serde_json::json!({"target": t.0});
            if let Some(d) = a.max_depth {
                p["maxDepth"] = d.into();
            }
            if let Some(pid) = a.pid {
                p["pid"] = pid.into();
            }
            c.call("menu.list", p)
        })
        .await
    }

    #[tool(
        description = "Invoke an enabled menu bar item by path on an approved window (group menu, capability menu.invoke)."
    )]
    async fn monio_invoke_menu(
        &self,
        Parameters(a): Parameters<InvokeMenuArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        session_tool(self.inner.clone(), "monio_invoke_menu", move |c| {
            let t = TargetRef(a.target);
            c.pick(&t)?;
            let mut p = serde_json::json!({"target": t.0, "path": a.path});
            if let Some(pid) = a.pid {
                p["pid"] = pid.into();
            }
            c.call("menu.invoke", p)
        })
        .await
    }
}

#[cfg(feature = "scroll-capture")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct ScrollCaptureArgs {
    /// target id of an approved window (from monio_list_targets)
    target: String,
    /// scroll direction: down (default) or up
    #[serde(default)]
    direction: Option<String>,
    /// scroll increment in points/pixels per step (default 120)
    #[serde(default)]
    step_px: Option<u64>,
    /// maximum scroll steps (default 20, host ceiling 50)
    #[serde(default)]
    max_steps: Option<u64>,
    /// maximum stitched output height in pixels (host ceiling 32768)
    #[serde(default)]
    max_height_px: Option<u64>,
    /// maximum inline PNG byte ceiling (default and max 196608)
    #[serde(default)]
    max_bytes: Option<u64>,
    /// stop after N consecutive duplicate frames (default 2)
    #[serde(default)]
    stop_on_duplicate: Option<u64>,
}

#[cfg(feature = "scroll-capture")]
#[tool_router(router = scroll_capture_router)]
impl Server {
    #[tool(
        description = "Capture a scrolling window by stepping and vertically stitching frames into an inline PNG (group scroll-capture, capability screen.scroll)."
    )]
    async fn monio_scroll_capture(
        &self,
        Parameters(a): Parameters<ScrollCaptureArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let inner = self.inner.clone();
        let r = tokio::task::spawn_blocking(move || {
            inner.with_session(|c| {
                let t = TargetRef(a.target);
                c.pick(&t)?;
                let mut p = serde_json::json!({"target": t.0});
                if let Some(d) = a.direction {
                    p["direction"] = d.into();
                }
                if let Some(s) = a.step_px {
                    p["stepPx"] = s.into();
                }
                if let Some(m) = a.max_steps {
                    p["maxSteps"] = m.into();
                }
                if let Some(mh) = a.max_height_px {
                    p["maxHeightPx"] = mh.into();
                }
                if let Some(mb) = a.max_bytes {
                    p["maxBytes"] = mb.into();
                }
                if let Some(sd) = a.stop_on_duplicate {
                    p["stopOnDuplicate"] = sd.into();
                }
                c.call("scroll.capture", p)
            })
        })
        .await
        .map_err(|e| ErrorData::internal_error(e.to_string(), None))?;
        Ok(match r {
            Ok(mut v) => {
                let data = v
                    .as_object_mut()
                    .and_then(|o| o.remove("dataB64"))
                    .unwrap_or_default();
                CallToolResult::success(vec![
                    ContentBlock::image(data.as_str().unwrap_or_default().to_string(), "image/png"),
                    ContentBlock::text(v.to_string()),
                ])
            }
            Err(e) => typed_err("monio_scroll_capture", e),
        })
    }
}

#[cfg(feature = "cursor")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorMoveArgs {
    /// horizontal coordinate
    x: f64,
    /// vertical coordinate
    y: f64,
    /// optional glide animation duration in milliseconds
    #[serde(default)]
    duration_ms: Option<u64>,
    /// optional cursor motion style (arc|spring|straight)
    #[serde(default)]
    style: Option<String>,
}

#[cfg(feature = "cursor")]
#[derive(serde::Deserialize, schemars::JsonSchema)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
struct CursorClickArgs {
    /// optional horizontal coordinate (must be paired with y)
    #[serde(default)]
    x: Option<f64>,
    /// optional vertical coordinate (must be paired with x)
    #[serde(default)]
    y: Option<f64>,
    /// optional cursor style (arc|spring|straight)
    #[serde(default)]
    style: Option<String>,
}

#[cfg(feature = "cursor")]
#[tool_router(router = cursor_router)]
impl Server {
    #[tool(
        description = "Move the click-through agent cursor overlay (auto-shows and binds session ownership; group cursor, capability cursor.control)."
    )]
    async fn monio_cursor_move(
        &self,
        Parameters(a): Parameters<CursorMoveArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::json!({"x": a.x, "y": a.y});
        if let Some(d) = a.duration_ms {
            p["durationMs"] = d.into();
        }
        if let Some(s) = a.style {
            p["style"] = s.into();
        }
        session_tool(self.inner.clone(), "monio_cursor_move", move |c| {
            c.call("cursor.move", p)
        })
        .await
    }

    #[tool(
        description = "Animate a click on the agent cursor overlay at the current or given coordinate (group cursor, capability cursor.control)."
    )]
    async fn monio_cursor_click(
        &self,
        Parameters(a): Parameters<CursorClickArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        let mut p = serde_json::Map::new();
        if let Some(x) = a.x {
            p.insert("x".into(), x.into());
        }
        if let Some(y) = a.y {
            p.insert("y".into(), y.into());
        }
        if let Some(s) = a.style {
            p.insert("style".into(), s.into());
        }
        session_tool(self.inner.clone(), "monio_cursor_click", move |c| {
            c.call("cursor.click", serde_json::Value::Object(p))
        })
        .await
    }

    #[tool(
        description = "Hide the click-through agent cursor overlay and release session ownership (group cursor, capability cursor.control)."
    )]
    async fn monio_cursor_hide(&self) -> Result<CallToolResult, ErrorData> {
        session_tool(self.inner.clone(), "monio_cursor_hide", |c| {
            c.call("cursor.hide", serde_json::json!({}))
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for Server {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(ServerCapabilities::builder().enable_tools().build())
            .with_server_info(Implementation::new("monio-mcp", env!("CARGO_PKG_VERSION")))
    }
}

fn runtime() -> Result<tokio::runtime::Runtime, String> {
    tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|e| e.to_string())
}

use monio_native_core::protocol::ct_eq_bytes;

/// One MCP tool: (name, owning registry group, capabilities its session needs beyond the base two, served by
/// default). Tools that ACT (design 19 §5.2 "○") are compiled but off until named in the launch selection.
pub type ToolEntry = (&'static str, &'static str, &'static [&'static str], bool);

/// Every tool this build can serve, with the capability group that owns it (design doc 19, section 5.2). Must match
/// the registry's `mcp_tools` for each group compiled into this crate (test `tools_match_registry`).
const BASE_TOOLS: &[ToolEntry] = &[
    ("monio_describe", "core", &[], true),
    ("monio_list_targets", "screen", &[], true),
    ("monio_read_frame", "screen", &["screen.read"], true),
    // G11: owns no capability (each step is checked as the same call made alone); off unless named in `--tools`.
    ("monio_batch", "batch", &[], false),
    ("monio_run_script", "batch", &[], false),
];
#[cfg(feature = "window")]
const WINDOW_TOOLS: &[ToolEntry] = &[
    ("monio_list_windows", "window", &["window.list"], true),
    ("monio_manage_window", "window", &["window.manage"], false),
];
#[cfg(not(feature = "window"))]
const WINDOW_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "ui-tree")]
const UI_TREE_TOOLS: &[ToolEntry] = &[("monio_get_window_state", "ui-tree", &["ui.read"], true)];
#[cfg(not(feature = "ui-tree"))]
const UI_TREE_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "input-control")]
const INPUT_TOOLS: &[ToolEntry] = &[
    ("monio_click", "input-control", &["input.control"], false),
    (
        "monio_type_text",
        "input-control",
        &["input.control"],
        false,
    ),
    (
        "monio_press_key",
        "input-control",
        &["input.control"],
        false,
    ),
    ("monio_scroll", "input-control", &["input.control"], false),
    ("monio_drag", "input-control", &["input.control"], false),
    (
        "monio_set_value",
        "input-control",
        &["input.control"],
        false,
    ),
    ("monio_move", "input-control", &["input.control"], false),
];
#[cfg(not(feature = "input-control"))]
const INPUT_TOOLS: &[ToolEntry] = &[];
/// Display tools (G7): compiled with feature `display`, off until named. Reading a display needs `screen.display.read`.
#[cfg(feature = "display")]
const DISPLAY_TOOLS: &[ToolEntry] = &[
    (
        "monio_list_displays",
        "display",
        &["screen.display.read"],
        false,
    ),
    (
        "monio_screenshot_display",
        "display",
        &["screen.display.read"],
        false,
    ),
    ("monio_zoom", "display", &["screen.display.read"], false),
];
#[cfg(not(feature = "display"))]
const DISPLAY_TOOLS: &[ToolEntry] = &[];
/// Recording tools (R0): compiled with feature `record`, off until named; the host does not serve them yet.
#[cfg(feature = "record")]
const RECORD_TOOLS: &[ToolEntry] = &[
    ("monio_record_start", "record", &["screen.record"], false),
    ("monio_record_stop", "record", &["screen.record"], false),
    ("monio_record_state", "record", &["screen.record"], false),
];
#[cfg(not(feature = "record"))]
const RECORD_TOOLS: &[ToolEntry] = &[];
/// Trajectory tools (R0): compiled with feature `trajectory`, off until named; the host does not serve them yet.
#[cfg(feature = "trajectory")]
const TRAJECTORY_TOOLS: &[ToolEntry] = &[
    (
        "monio_trajectory_start",
        "trajectory",
        &["trajectory.record"],
        false,
    ),
    (
        "monio_trajectory_stop",
        "trajectory",
        &["trajectory.record"],
        false,
    ),
    (
        "monio_trajectory_state",
        "trajectory",
        &["trajectory.record"],
        false,
    ),
];
#[cfg(not(feature = "trajectory"))]
const TRAJECTORY_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "menu")]
const MENU_TOOLS: &[ToolEntry] = &[
    ("monio_list_menus", "menu", &["menu.read"], false),
    ("monio_invoke_menu", "menu", &["menu.invoke"], false),
];
#[cfg(not(feature = "menu"))]
const MENU_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "scroll-capture")]
const SCROLL_CAPTURE_TOOLS: &[ToolEntry] = &[(
    "monio_scroll_capture",
    "scroll-capture",
    &["screen.scroll"],
    false,
)];
#[cfg(not(feature = "scroll-capture"))]
const SCROLL_CAPTURE_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "cursor")]
const CURSOR_TOOLS: &[ToolEntry] = &[
    ("monio_cursor_move", "cursor", &["cursor.control"], false),
    ("monio_cursor_click", "cursor", &["cursor.control"], false),
    ("monio_cursor_hide", "cursor", &["cursor.control"], false),
];
#[cfg(not(feature = "cursor"))]
const CURSOR_TOOLS: &[ToolEntry] = &[];

/// Groups that never own an MCP tool, in any build (G14).
pub const NEVER_MCP_GROUPS: &[&str] = &["input-hook", "input-inject"];

/// A requested tool name that would belong to a never-MCP group (by group or by name).
fn never_mcp(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n.contains("hook") || n.contains("inject") || n.contains("keylog") || n.contains("grab")
}

fn on_by_default(t: &ToolEntry) -> bool {
    t.3
}

/// Groups whose tools are compiled into this build.
pub const COMPILED_GROUPS: &[&str] = &[
    "core",
    "screen",
    "batch",
    #[cfg(feature = "window")]
    "window",
    #[cfg(feature = "ui-tree")]
    "ui-tree",
    #[cfg(feature = "input-control")]
    "input-control",
    #[cfg(feature = "display")]
    "display",
    #[cfg(feature = "record")]
    "record",
    #[cfg(feature = "trajectory")]
    "trajectory",
    #[cfg(feature = "menu")]
    "menu",
    #[cfg(feature = "scroll-capture")]
    "scroll-capture",
    #[cfg(feature = "cursor")]
    "cursor",
];

pub fn tools() -> impl Iterator<Item = &'static ToolEntry> {
    BASE_TOOLS
        .iter()
        .chain(WINDOW_TOOLS)
        .chain(UI_TREE_TOOLS)
        .chain(INPUT_TOOLS)
        .chain(DISPLAY_TOOLS)
        .chain(RECORD_TOOLS)
        .chain(TRAJECTORY_TOOLS)
        .chain(MENU_TOOLS)
        .chain(SCROLL_CAPTURE_TOOLS)
        .chain(CURSOR_TOOLS)
}

/// Session request for a tool selection: listing and choosing targets, plus each selected tool's capabilities.
fn caps_for(names: &[&str]) -> Vec<&'static str> {
    let mut caps = vec!["metadata.list", "target.select"];
    for t in tools().filter(|t| names.contains(&t.0)) {
        for c in t.2 {
            if !caps.contains(c) {
                caps.push(c);
            }
        }
    }
    caps
}

impl Server {
    /// Serve exactly `names` (launch-time selection, fixed for the process). It can turn on a compiled tool that is
    /// off by default (`act`/`export` groups), never one that is not compiled. An unknown name is an error so a
    /// typo cannot silently expose or hide something.
    pub fn select_tools(mut self, names: &[String]) -> Result<Self, String> {
        for n in names {
            // G14: a global input hook (a keylogger-class surface) or injection never reaches an LLM tool surface.
            if never_mcp(n) {
                return Err(format!(
                    "unknown tool {n}: global input hook and inject (groups input-hook, input-inject) are never exposed over MCP; use the embedder RPC"
                ));
            }
            if !tools().any(|t| t.0 == n) {
                // A tool the registry owns but this build does not compile: say so, not "unknown".
                if let Some(g) = GROUPS.iter().find(|g| g.mcp_tools.contains(&n.as_str())) {
                    return Err(format!(
                        "unknown tool {n}: not available in this build (group {} is not compiled in)",
                        g.id
                    ));
                }
                let known: Vec<&str> = tools().map(|t| t.0).collect();
                return Err(format!(
                    "unknown tool {n}; this build has: {}",
                    known.join(", ")
                ));
            }
        }
        self.tool_router = Self::full_router();
        for t in tools() {
            if !names.iter().any(|n| n == t.0) {
                self.tool_router.remove_route(t.0);
            }
        }
        let keep: Vec<&str> = names.iter().map(String::as_str).collect();
        self.inner = Arc::new(Inner {
            dir: self.inner.dir.clone(),
            client: Mutex::new(None),
            caps: caps_for(&keep),
            bound_host: Mutex::new(None),
            restarted: AtomicBool::new(false),
        });
        Ok(self)
    }

    /// `monio mcp --allow-foreground`: the session also asks for `input.control.foreground`, so input tools may
    /// use `cursorMode: foreground` (activate the window, move the real pointer). The host still decides: without
    /// its operator's `--grant input.control.foreground` the capability is denied and every foreground call is
    /// refused `notAuthorized` + `notGranted`. Needs an input-control tool in the selection.
    pub fn allow_foreground(mut self) -> Result<Self, String> {
        if !cfg!(debug_assertions) {
            return Err(
                "--allow-foreground is disabled in release builds pending R16-1/R16-2 foreground isolation hardening"
                    .into(),
            );
        }
        if !self.inner.caps.contains(&"input.control") {
            return Err(
                "--allow-foreground needs an input tool in --tools (e.g. monio_click,monio_move)"
                    .into(),
            );
        }
        let mut caps = self.inner.caps.clone();
        caps.push("input.control.foreground");
        self.inner = Arc::new(Inner {
            dir: self.inner.dir.clone(),
            client: Mutex::new(None),
            caps,
            bound_host: Mutex::new(None),
            restarted: AtomicBool::new(false),
        });
        Ok(self)
    }

    /// Capabilities this server's session asks the host for (tests and `monio mcp` diagnostics).
    pub fn requested_capabilities(&self) -> Vec<&'static str> {
        self.inner.caps.clone()
    }

    /// JSON-RPC over stdio until the client closes stdin.
    pub fn serve_stdio(&self) -> Result<(), String> {
        let rt = runtime()?;
        let s = self.clone();
        let r = rt.block_on(async move {
            let running = s.serve(stdio()).await.map_err(|e| e.to_string())?;
            running.waiting().await.map_err(|e| e.to_string())?;
            Ok::<(), String>(())
        });
        rt.shutdown_background(); // a pending stdin read must not hold the process
        r
    }

    /// Streamable HTTP on 127.0.0.1 (`PORT` 0 = any free port) at `/mcp`, behind a random bearer token.
    pub fn serve_http(&self, port: u16) -> Result<(), String> {
        use axum::{
            Router,
            body::Body,
            http::{StatusCode, header::AUTHORIZATION},
            middleware::{self, Next},
            response::IntoResponse,
        };
        let mut raw = [0u8; 32];
        getrandom::fill(&mut raw).map_err(|e| e.to_string())?;
        let token: String = raw.iter().map(|b| format!("{b:02x}")).collect();
        let want = format!("Bearer {token}");
        let s = self.clone();
        let cfg = StreamableHttpServerConfig::default().enforce_origin_validation();
        let svc = StreamableHttpService::new(
            move || Ok(s.clone()),
            Arc::new(LocalSessionManager::default()),
            cfg,
        );
        let app = Router::new()
            .nest_service("/mcp", svc)
            .layer(middleware::from_fn(
                move |req: axum::extract::Request, next: Next| {
                    let want = want.clone();
                    async move {
                        let ok = req
                            .headers()
                            .get(AUTHORIZATION)
                            .and_then(|v| v.to_str().ok())
                            .is_some_and(|v| ct_eq_bytes(v.as_bytes(), want.as_bytes()));
                        if !ok {
                            return StatusCode::UNAUTHORIZED.into_response();
                        }
                        let (parts, body) = req.into_parts();
                        let body = Body::new(http_body_util::Limited::new(body, MAX_BODY));
                        next.run(axum::extract::Request::from_parts(parts, body))
                            .await
                    }
                },
            ));
        let rt = runtime()?;
        rt.block_on(async move {
            let l = tokio::net::TcpListener::bind(("127.0.0.1", port))
                .await
                .map_err(|e| e.to_string())?;
            let addr = l.local_addr().map_err(|e| e.to_string())?;
            eprintln!("monio-mcp http ready url=http://{addr}/mcp token={token}");
            axum::serve(l, app).await.map_err(|e| e.to_string())
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use monio_native_core::permissions::CAPABILITIES;

    #[test]
    fn tools_match_registry() {
        for g in GROUPS {
            let mine: Vec<&str> = tools().filter(|t| t.1 == g.id).map(|t| t.0).collect();
            if COMPILED_GROUPS.contains(&g.id) {
                assert_eq!(mine, g.mcp_tools, "group {} tools", g.id);
            } else {
                assert!(
                    mine.is_empty(),
                    "group {} is not compiled but has tools",
                    g.id
                );
            }
        }
        for t in tools() {
            assert!(
                GROUPS.iter().any(|g| g.id == t.1),
                "{} has unknown group",
                t.0
            );
            for c in t.2 {
                assert!(CAPABILITIES.contains(c), "{} asks unknown {c}", t.0);
            }
        }
    }

    #[test]
    fn input_hook_and_inject_never_have_mcp_tools() {
        for g in NEVER_MCP_GROUPS {
            let reg = GROUPS.iter().find(|x| x.id == *g).unwrap();
            assert!(reg.mcp_tools.is_empty(), "{g} owns MCP tools");
            assert!(tools().all(|t| t.1 != *g), "{g} tool compiled");
        }
        for t in tools() {
            assert!(!never_mcp(t.0), "{} looks like a hook/inject tool", t.0);
            assert!(
                !t.2.iter()
                    .any(|c| c.starts_with("input.hook") || c.starts_with("input.inject")),
                "{} asks a hook/inject capability",
                t.0
            );
        }
        let e = Server::new(Path::new("/nonexistent"))
            .select_tools(&["monio_input_hook_start".to_string()])
            .err()
            .unwrap();
        assert!(e.contains("never exposed over MCP"), "{e}");
    }

    #[test]
    fn acting_tools_are_off_by_default() {
        for t in tools() {
            let g = GROUPS.iter().find(|g| g.id == t.1).unwrap();
            // Recording and trajectory tools are all off by default (R0: nothing is served yet).
            let records = t.1 == "record" || t.1 == "trajectory";
            if records
                || t.2.iter().any(|c| {
                    c.starts_with("input.")
                        || *c == "ui.act"
                        || *c == "window.manage"
                        || *c == "menu.invoke"
                        || *c == "screen.scroll"
                })
            {
                assert!(
                    !t.3,
                    "{} acts and must be off by default (group risk {})",
                    t.0, g.risk
                );
            }
        }
    }

    #[cfg(feature = "record")]
    #[test]
    fn record_start_args_accept_cursor_and_stay_closed() {
        let v: RecordStartArgs =
            serde_json::from_value(serde_json::json!({"target": "t", "cursor": "separate"}))
                .unwrap();
        assert_eq!(v.target.as_deref(), Some("t"));
        assert_eq!(v.cursor.as_deref(), Some("separate"));
        let v: RecordStartArgs =
            serde_json::from_value(serde_json::json!({"target": "t"})).unwrap();
        assert_eq!(v.cursor, None, "absent cursor keeps the host default");
        assert!(
            serde_json::from_value::<RecordStartArgs>(
                serde_json::json!({"target": "t", "outputDir": "/elsewhere"})
            )
            .is_err(),
            "unknown fields stay refused"
        );
    }

    #[cfg(feature = "input-control")]
    #[test]
    fn foreground_is_opt_in_and_needs_an_input_tool() {
        let s = Server::new(Path::new("/nonexistent"))
            .select_tools(&["monio_click".to_string(), "monio_move".to_string()])
            .unwrap();
        assert!(
            !s.requested_capabilities()
                .contains(&"input.control.foreground"),
            "never asked unless --allow-foreground"
        );
        let s = s.allow_foreground().unwrap();
        assert!(
            s.requested_capabilities()
                .contains(&"input.control.foreground")
        );
        let e = Server::new(Path::new("/nonexistent"))
            .select_tools(&["monio_list_targets".to_string()])
            .unwrap()
            .allow_foreground()
            .err()
            .unwrap();
        assert!(e.contains("--allow-foreground"), "{e}");
        // Default server: no move tool, no foreground.
        let d = Server::new(Path::new("/nonexistent"));
        assert!(
            !d.requested_capabilities()
                .contains(&"input.control.foreground")
        );
        let mv = tools().find(|t| t.0 == "monio_move").unwrap();
        assert!(!mv.3, "monio_move is off by default");
        // cursorMode is optional and old argument shapes still parse.
        let a: InputArgs =
            serde_json::from_value(serde_json::json!({"target": "t", "x": 1, "y": 2})).unwrap();
        assert_eq!(a.cursor_mode, None);
        let a: InputArgs = serde_json::from_value(
            serde_json::json!({"target": "t", "x": 1, "y": 2, "cursorMode": "virtual"}),
        )
        .unwrap();
        assert_eq!(a.cursor_mode.as_deref(), Some("virtual"));
    }

    #[cfg(feature = "record")]
    #[test]
    fn record_start_args_accept_pointer() {
        let v: RecordStartArgs = serde_json::from_value(
            serde_json::json!({"target": "t", "cursor": "separate", "pointer": "virtual"}),
        )
        .unwrap();
        assert_eq!(v.pointer.as_deref(), Some("virtual"));
        let v: RecordStartArgs =
            serde_json::from_value(serde_json::json!({"target": "t"})).unwrap();
        assert_eq!(v.pointer, None);
    }

    #[test]
    fn selection_narrows_the_session_request() {
        assert_eq!(
            caps_for(&["monio_list_targets"]),
            ["metadata.list", "target.select"]
        );
        assert!(caps_for(&["monio_read_frame"]).contains(&"screen.read"));
    }
}
