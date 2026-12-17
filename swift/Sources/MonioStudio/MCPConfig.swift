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
