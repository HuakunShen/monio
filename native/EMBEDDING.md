# Embedding monio (status 2026-12-18)

monio is a headless host plus clients. It has no UI of its own; every embedding app brings its own. The Sample and Demo apps are reference code only. Design (private, Drive): `19-embedding-and-trimming-design.md`.

## Modes (recommendation from design 19, not all built)
1. **Embedder-owned private host (primary, for Xross).** The embedder's signed app contains `monio-host` (and the helper) under `Contents/Helpers`, starts it itself, and owns the OS grants (the permission shown in System Settings is the embedder's). Built today: host, helper, Rust/TS/Swift clients, typed host dir, per-profile build. Not built: `HostHandle` (start/stop/restart generations), `permissions grant` command, the UI-less embedded sample.
2. **In-process library** from the same Rust crates. Not built as a packaged API.
3. **Shared daemon app** (CUA model): one `MonioHost.app` owns the grants for every embedder. Opt-in and later; not built.

## What an embedder can trim
- **Build:** cargo features and Swift products per capability group (`native/capabilities.toml`, `native/profiles/*.toml`). `monio-host --no-default-features` has no audio. `monio` built with `--no-default-features` has no MCP, tokio or rmcp (747 KB against 7.1 MB).
- **Host policy:** `host.describe` says which groups are `available` or `notCompiledIn`; a group the build lacks is refused at `session.open` even if the operator passes `--grant` for it.
- **MCP:** `monio mcp --tools a,b` serves only the named tools (only narrows; unknown names fail at startup). Embedders that bring their own MCP (Xross has `xs mcp serve`) turn the `mcp` feature off and call the host through the SDK.

## Connecting
Rust: `monio_native_client::Client::connect(runtime_dir, "my-app")`, then `describe()`, `targets()`, frames. TypeScript: `bindings/ts` (client only). MCP: `monio --runtime-dir DIR mcp [--http [PORT]] [--tools ...]`. Always call `host.describe` first and feature-detect on groups and methods, never on version numbers.

## What it can do today vs what Xross needs
See the gap table in `PARITY.md`. Capture of windows (macOS), system audio (macOS), camera/mic (Swift sources), OBS bridge (Swift) exist. Accessibility tree, background input, display capture, file recording, encoding and CrossFlow input in the host do not exist yet; they are the next work items, in that order.

## Not verified
Whether macOS attributes a spawned child's permission to the embedder or to the helper (design 19 test T1, must be run first); embedding in Xross itself (round 1 does not touch Xross); Windows and Linux hosts.
