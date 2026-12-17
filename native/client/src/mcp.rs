//! Native MCP server for a running `monio-host`: `monio mcp --runtime-dir DIR [--http [PORT]]`.
//! Built on the official Rust MCP SDK (`rmcp`), so protocol negotiation, lifecycle, capabilities and the
//! Streamable HTTP transport are the SDK's, not ours. No JavaScript runtime. Cargo feature `mcp` (default);
//! `--no-default-features` builds the small CLI without tokio/rmcp.
//!
//! Read-only by construction: the only tools are `monio_list_targets` and `monio_read_frame`. There is no input
//! injection, camera, microphone, recording or OBS tool here, and the session only asks for the read-only
//! capabilities; whatever the host refuses stays refused. The HTTP transport binds 127.0.0.1, requires a random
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
            c.open_session().map_err(|e| e.to_string())?;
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
        Self {
            inner: Arc::new(Inner {
                dir: dir.to_path_buf(),
                client: Mutex::new(None),
            }),
            tool_router: Self::tool_router(),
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

/// Every tool this build can serve, with the capability group that owns it (design doc 19, section 5.2).
pub const TOOLS: &[(&str, &str)] = &[
    ("monio_describe", "core"),
    ("monio_list_targets", "screen"),
    ("monio_read_frame", "screen"),
];

impl Server {
    /// Narrow the served tools to `names` (a launch-time selection; a selection can only remove tools, never add).
    /// An unknown name is an error so a typo cannot silently expose or hide something.
    pub fn select_tools(mut self, names: &[String]) -> Result<Self, String> {
        for n in names {
            if !TOOLS.iter().any(|(t, _)| t == n) {
                let known: Vec<&str> = TOOLS.iter().map(|(t, _)| *t).collect();
                return Err(format!(
                    "unknown tool {n}; this build has: {}",
                    known.join(", ")
                ));
            }
        }
        for (t, _) in TOOLS {
            if !names.iter().any(|n| n == t) {
                self.tool_router.remove_route(t);
            }
        }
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
