//! Native MCP server for a running `monio-host`: `monio mcp --runtime-dir DIR [--http [PORT]]`.
//! Built on the official Rust MCP SDK (`rmcp`), so protocol negotiation, lifecycle, capabilities and the
//! Streamable HTTP transport are the SDK's, not ours. No JavaScript runtime. Cargo feature `mcp` (default);
//! `--no-default-features` builds the small CLI without tokio/rmcp.
//!
//! Read-only by construction: the tools are `monio_describe`, `monio_list_targets`, `monio_read_frame` and, per
//! compiled group, `monio_list_windows` (`window`) and `monio_get_window_state` (`ui-tree`). There is no input injection, camera, microphone, recording or
//! OBS tool here, and the session only asks for the capabilities of the selected tools; whatever the host refuses
//! stays refused (a host without a group answers `unsupported` + reason `notCompiledIn`). The HTTP transport binds 127.0.0.1, requires a random
//! bearer token (printed once on stderr), rejects any request that carries an `Origin` header (the SDK's origin
//! validation with an empty allow-list) or a non-loopback `Host`, and caps the body at 1 MiB.
use crate::Client;
use monio_native_core::protocol::{TargetRef, b64};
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
use std::sync::{Arc, Mutex};

const MAX_BODY: usize = 1 << 20;

struct Inner {
    dir: PathBuf,
    client: Mutex<Option<Client>>,
    /// Capabilities the MCP session asks for: those of the selected tools only.
    caps: Vec<&'static str>,
}

#[derive(Clone)]
pub struct Server {
    inner: Arc<Inner>,
    tool_router: ToolRouter<Server>,
}

#[derive(serde::Deserialize, schemars::JsonSchema)]
struct ReadFrameArgs {
    /// target id from monio_list_targets
    target: String,
}

fn err_result(e: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(e)])
}

impl Inner {
    fn with_client<T>(
        &self,
        f: impl FnOnce(&mut Client) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut g = self.client.lock().map_err(|_| "poisoned".to_string())?;
        if g.is_none() {
            let mut c = Client::connect(&self.dir, "monio-mcp").map_err(|e| e.to_string())?;
            c.open_session_with(&self.caps).map_err(|e| e.to_string())?;
            *g = Some(c);
        }
        let r = f(g.as_mut().unwrap());
        if r.is_err() {
            *g = None; // reconnect (and re-check grants) next time
        }
        r
    }
}

#[tool_router]
impl Server {
    pub fn new(dir: &Path) -> Self {
        let all: Vec<&str> = tools().map(|t| t.0).collect();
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
        Self {
            inner: Arc::new(Inner {
                dir: dir.to_path_buf(),
                client: Mutex::new(None),
                caps: caps_for(&all),
            }),
            tool_router: router,
        }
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

fn ct_eq(a: &[u8], b: &[u8]) -> bool {
    a.len() == b.len() && a.iter().zip(b).fold(0u8, |d, (x, y)| d | (x ^ y)) == 0
}

/// One MCP tool: (name, owning registry group, capabilities its session needs beyond the base two).
pub type ToolEntry = (&'static str, &'static str, &'static [&'static str]);

/// Every tool this build can serve, with the capability group that owns it (design doc 19, section 5.2). Must match
/// the registry's `mcp_tools` for each group compiled into this crate (test `tools_match_registry`).
const BASE_TOOLS: &[ToolEntry] = &[
    ("monio_describe", "core", &[]),
    ("monio_list_targets", "screen", &[]),
    ("monio_read_frame", "screen", &["screen.read"]),
];
#[cfg(feature = "window")]
const WINDOW_TOOLS: &[ToolEntry] = &[("monio_list_windows", "window", &["window.list"])];
#[cfg(not(feature = "window"))]
const WINDOW_TOOLS: &[ToolEntry] = &[];
#[cfg(feature = "ui-tree")]
const UI_TREE_TOOLS: &[ToolEntry] = &[("monio_get_window_state", "ui-tree", &["ui.read"])];
#[cfg(not(feature = "ui-tree"))]
const UI_TREE_TOOLS: &[ToolEntry] = &[];

/// Groups whose tools are compiled into this build.
pub const COMPILED_GROUPS: &[&str] = &[
    "core",
    "screen",
    #[cfg(feature = "window")]
    "window",
    #[cfg(feature = "ui-tree")]
    "ui-tree",
];

pub fn tools() -> impl Iterator<Item = &'static ToolEntry> {
    BASE_TOOLS.iter().chain(WINDOW_TOOLS).chain(UI_TREE_TOOLS)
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
    /// Narrow the served tools to `names` (a launch-time selection; a selection can only remove tools, never add).
    /// An unknown name is an error so a typo cannot silently expose or hide something.
    pub fn select_tools(mut self, names: &[String]) -> Result<Self, String> {
        for n in names {
            if !tools().any(|t| t.0 == n) {
                let known: Vec<&str> = tools().map(|t| t.0).collect();
                return Err(format!(
                    "unknown tool {n}; this build has: {}",
                    known.join(", ")
                ));
            }
        }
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
        });
        Ok(self)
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
                            .is_some_and(|v| ct_eq(v.as_bytes(), want.as_bytes()));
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
    use monio_native_core::registry::GROUPS;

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
    fn selection_narrows_the_session_request() {
        assert_eq!(
            caps_for(&["monio_list_targets"]),
            ["metadata.list", "target.select"]
        );
        assert!(caps_for(&["monio_read_frame"]).contains(&"screen.read"));
    }
}
