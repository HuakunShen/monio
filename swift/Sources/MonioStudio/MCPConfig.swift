// Command lines and config JSON for connecting an MCP client to `monio mcp` (native/README.md, "MCP").
//   stdio: monio --runtime-dir DIR mcp [--tools a,b]
//   http:  monio --runtime-dir DIR mcp --http PORT   (POST http://127.0.0.1:PORT/mcp, bearer token printed once on stderr)
// Pure string building; nothing here starts a process.

import Foundation

struct MCPConfig: Equatable {
  var binary = "monio"
  var runtimeDir: String
  var httpPort = 8765
  var tools: [String] = []

  static let tokenPlaceholder = "<token printed on stderr when the server starts>"

  var effectiveDir: String { runtimeDir.isEmpty ? "<RUNTIME_DIR>" : runtimeDir }

  var stdioArgs: [String] {
    var args = ["--runtime-dir", effectiveDir, "mcp"]
    if !tools.isEmpty { args += ["--tools", tools.joined(separator: ",")] }
    return args
  }

  var httpArgs: [String] {
    var args = ["--runtime-dir", effectiveDir, "mcp", "--http", String(httpPort)]
    if !tools.isEmpty { args += ["--tools", tools.joined(separator: ",")] }
    return args
  }

  var httpURL: String { "http://127.0.0.1:\(httpPort)/mcp" }

  static func shellQuote(_ text: String) -> String {
    let safe = Set("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789_./:=,-")
    if !text.isEmpty, text.allSatisfy({ safe.contains($0) }) { return text }
    return "'" + text.replacingOccurrences(of: "'", with: "'\\''") + "'"
  }

  private func line(_ parts: [String]) -> String { parts.map(Self.shellQuote).joined(separator: " ") }

  /// The command a client runs: `monio --runtime-dir DIR mcp`.
  var stdioCommandLine: String { line([binary] + stdioArgs) }
  var httpCommandLine: String { line([binary] + httpArgs) }

  var claudeCodeStdio: String { "claude mcp add monio -- " + stdioCommandLine }

  var claudeCodeHTTP: String {
    "claude mcp add --transport http monio \(httpURL) --header "
      + Self.shellQuote("Authorization: Bearer \(Self.tokenPlaceholder)")
  }

  private static func pretty(_ object: [String: Any]) -> String {
    let data = (try? JSONSerialization.data(
      withJSONObject: object, options: [.prettyPrinted, .sortedKeys, .withoutEscapingSlashes])) ?? Data("{}".utf8)
    return String(decoding: data, as: UTF8.self)
  }

  /// `mcpServers` JSON for Claude Code (`.mcp.json`), Cursor (`~/.cursor/mcp.json`) and similar clients.
  var stdioJSON: String {
    Self.pretty(["mcpServers": ["monio": ["command": binary, "args": stdioArgs] as [String: Any]]])
  }

  var httpJSON: String {
    Self.pretty([
      "mcpServers": [
        "monio": [
          "url": httpURL,
          "headers": ["Authorization": "Bearer \(Self.tokenPlaceholder)"],
        ] as [String: Any]
      ]
    ])
  }
}

/// The tools `monio mcp --tools` can name (native/capabilities.toml `mcp_tools`). Input hook and input inject have NO
/// MCP tools by design: they are embedder-only RPC, so they are not here and never will be offered by this page.
struct MCPToolInfo: Equatable, Identifiable {
  let name: String
  let group: String
  let note: String
  var id: String { name }
}

enum MCPToolCatalog {
  static let all: [MCPToolInfo] = [
    MCPToolInfo(name: "monio_describe", group: "core", note: "what this host can do"),
    MCPToolInfo(name: "monio_list_targets", group: "screen", note: "windows that may be read"),
    MCPToolInfo(name: "monio_read_frame", group: "screen", note: "one frame of an approved window"),
    MCPToolInfo(name: "monio_list_windows", group: "window", note: "window list"),
    MCPToolInfo(name: "monio_manage_window", group: "window", note: "focus, set frame, launch or kill app; off unless named"),
    MCPToolInfo(name: "monio_get_window_state", group: "ui-tree", note: "accessibility snapshot"),
    MCPToolInfo(name: "monio_click", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_type_text", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_press_key", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_scroll", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_drag", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_set_value", group: "input-control", note: "acts in one approved window"),
    MCPToolInfo(name: "monio_record_start", group: "record", note: "starts a recording; off unless named"),
    MCPToolInfo(name: "monio_record_stop", group: "record", note: "stops it"),
    MCPToolInfo(name: "monio_record_state", group: "record", note: "reads its state"),
    MCPToolInfo(name: "monio_trajectory_start", group: "trajectory", note: "starts an audit folder; off unless named"),
    MCPToolInfo(name: "monio_trajectory_stop", group: "trajectory", note: "stops it"),
    MCPToolInfo(name: "monio_trajectory_state", group: "trajectory", note: "reads its state"),
    MCPToolInfo(name: "monio_list_displays", group: "display", note: "displays"),
    MCPToolInfo(name: "monio_screenshot_display", group: "display", note: "one display screenshot; needs approval"),
    MCPToolInfo(name: "monio_zoom", group: "display", note: "zoom into a display pixel region; off unless named"),
    MCPToolInfo(name: "monio_batch", group: "batch", note: "runs several RPC calls in order; off unless named"),
    MCPToolInfo(name: "monio_run_script", group: "batch", note: "runs a bounded control-flow script (call/if/repeat); off unless named"),
    MCPToolInfo(name: "monio_list_menus", group: "menu", note: "lists application menu bar items; off unless named"),
    MCPToolInfo(name: "monio_invoke_menu", group: "menu", note: "invokes a menu bar item by path; off unless named"),
    MCPToolInfo(name: "monio_scroll_capture", group: "scroll-capture", note: "captures and stitches a scrolling window; off unless named"),
    MCPToolInfo(name: "monio_cursor_move", group: "cursor", note: "moves the agent cursor overlay; off unless named"),
    MCPToolInfo(name: "monio_cursor_click", group: "cursor", note: "animates a click on the agent cursor overlay; off unless named"),
    MCPToolInfo(name: "monio_cursor_hide", group: "cursor", note: "hides the agent cursor overlay; off unless named"),
  ]

  static let hookAndInjectNote =
    "Input hook and input inject are never MCP tools. They exist only as host RPC for the embedding app, behind an owner policy and an indicator."
}
