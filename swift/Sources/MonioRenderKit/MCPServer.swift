// MCP over stdio: JSON-RPC 2.0, one message per line. Requests are handled one at a time. Tool failures are results
// with `isError` and a typed code; protocol failures are JSON-RPC errors. Argument sets are closed.
import Foundation

public struct MCPServer: Sendable {
  static let protocolVersions = ["2025-06-18", "2025-03-26", "2024-11-05"]
  static let maxLineBytes = 10 << 20

  let service: RenderService
  public init(service: RenderService) { self.service = service }

  public func serveStandardIO() async {
    while let line = readLine(strippingNewline: true) {
      if let reply = await handle(line: line) {
        FileHandle.standardOutput.write(Data((reply + "\n").utf8))
      }
    }
  }

  /// The reply line for one input line, or nil when none is due (a notification or a blank line).
  public func handle(line: String) async -> String? {
    if line.allSatisfy(\.isWhitespace) { return nil }
    guard line.utf8.count <= Self.maxLineBytes else { return error(NSNull(), -32600, "message too large") }
    guard let parsed = try? JSONSerialization.jsonObject(with: Data(line.utf8), options: [.fragmentsAllowed]) else {
      return error(NSNull(), -32700, "parse error")
    }
    guard let msg = parsed as? [String: Any], msg["jsonrpc"] as? String == "2.0", let method = msg["method"] as? String else {
      return error(NSNull(), -32600, "invalid request")
    }
    // A message without an id is a notification and is never answered (nor acted on).
    guard let id = msg["id"] else { return nil }
    guard id is String || id is NSNumber else { return error(NSNull(), -32600, "invalid id") }
    let params = msg["params"] as? [String: Any] ?? [:]
    switch method {
    case "initialize":
      let asked = params["protocolVersion"] as? String ?? ""
      return result(id, [
        "protocolVersion": Self.protocolVersions.contains(asked) ? asked : Self.protocolVersions[0],
        "capabilities": ["tools": [String: Any]()],
        "serverInfo": ["name": "monio-render", "version": "1"],
      ])
    case "ping": return result(id, [:])
    case "tools/list": return result(id, ["tools": Self.tools.map(\.json)])
    case "tools/call":
      guard let name = params["name"] as? String, let tool = Self.tools.first(where: { $0.name == name }) else {
        return error(id, -32602, "unknown tool")
      }
      guard let args = (params["arguments"] ?? [String: Any]()) as? [String: Any] else { return error(id, -32602, "arguments must be an object") }
      return result(id, await call(tool, args))
    default: return error(id, -32601, "method not found")
    }
  }

  private func result(_ id: Any, _ value: [String: Any]) -> String { encodeJSON(["jsonrpc": "2.0", "id": id, "result": value]) }
  private func error(_ id: Any, _ code: Int, _ message: String) -> String {
    encodeJSON(["jsonrpc": "2.0", "id": id, "error": ["code": code, "message": message]])
  }

  // MARK: - tools

  enum Kind: String { case string, number, integer, boolean, object }

  struct Param {
    var name: String
    var kind: Kind
    var required: Bool
    var description: String
  }

  struct Tool {
    var name: String
    var description: String
    var params: [Param]

    var json: [String: Any] {
      [
        "name": name, "description": description,
        "inputSchema": [
          "type": "object", "additionalProperties": false,
          "required": params.filter(\.required).map(\.name),
          "properties": Dictionary(uniqueKeysWithValues: params.map { ($0.name, ["type": $0.kind.rawValue, "description": $0.description]) }),
        ] as [String: Any],
      ]
    }
  }

  private static let recording = Param(name: "recording", kind: .string, required: true, description: "the .rec folder, relative to the server root")
  private static let project = Param(name: "project", kind: .string, required: false, description: "edit project .json; default <recording name>.edit.json beside the recording")
  private static let at = Param(name: "at", kind: .number, required: true, description: "output time in seconds (after trim, cut and speed)")
  private static func out(_ what: String) -> Param { Param(name: "out", kind: .string, required: true, description: what) }

  static let tools: [Tool] = [
    Tool(name: "inspect", description: "Summary of a recording: duration, tracks, pointer sample count and clicks (time and normalized position).", params: [recording]),
    Tool(name: "init", description: "Create an empty edit project for a recording.", params: [
      recording, project, Param(name: "overwrite", kind: .boolean, required: false, description: "replace an existing edit project"),
    ]),
    Tool(name: "get_project", description: "The edit project (monio.edit v1); an empty one when none is saved yet.", params: [recording, project]),
    Tool(name: "set_project", description: """
      Replace the whole edit project. It is validated first and written only if valid. Start from get_project. \
      ops: {kind:"trim",in,out} {kind:"cut",start,end} {kind:"speed",start,end,factor:0.25..8} {kind:"crop",x,y,w,h} \
      {kind:"cursor",visible,style:"auto"|"arrow"|"hand"|"dot",scale:0.25..8,clickEffect,smoothing:0..1} \
      {kind:"zoomRegion",start,end,scale:1..16,cx,cy,source:"manual"|"auto",id,follow} \
      {kind:"annotation",shape:"rect"|"arrow"|"text",start,end,x,y,w,h,x2,y2,text,color:{r,g,b,a},lineWidth,filled} \
      {kind:"audio",track,gain,muted}. render: {width,height,fps,background:{r,g,b,a},padding,cornerRadius,\
      shadow:{radius,offsetY,opacity},gradient:{colors:[{r,g,b,a},...],angle},backgroundImage}. backgroundImage is an \
      image path relative to the folder of the project and wins over gradient, which wins over background. All of r,g,b,a and of radius,offsetY,opacity are required. Times are source seconds; positions are 0..1 from the top-left.
      """, params: [recording, project, Param(name: "edit", kind: .object, required: true, description: "the complete monio.edit document")]),
    Tool(name: "validate", description: "Check the edit project against the recording; returns warnings and the output duration.", params: [recording, project]),
    Tool(name: "autozoom", description: "Replace the automatic zoom regions with ones built from the clicks. Manual regions stay.", params: [
      recording, project, Param(name: "scale", kind: .number, required: false, description: "zoom level 1...16, default 1.9"),
    ]),
    Tool(name: "preview_frame", description: "Return the frame the export would write at a time, as an image.", params: [
      recording, project, at, Param(name: "maxDimension", kind: .integer, required: false, description: "longest side in pixels, default 1280"),
    ]),
    Tool(name: "frame", description: "Write that frame to a .png file.", params: [
      recording, project, at, out(".png path under the root"),
      Param(name: "maxDimension", kind: .integer, required: false, description: "longest side in pixels, default the output size"),
    ]),
    Tool(name: "export", description: "Export the edited video to .mp4 or .mov. Returns when the export has finished.", params: [
      recording, project, out(".mp4 or .mov path under the root"),
      Param(name: "overwrite", kind: .boolean, required: false, description: "replace an existing video at that path"),
    ]),
  ]

  private func check(_ tool: Tool, _ args: [String: Any]) throws {
    for key in args.keys.sorted() where !tool.params.contains(where: { $0.name == key }) {
      throw Failure(.badArgument, "unknown argument \(key)")
    }
    for p in tool.params {
      guard let v = args[p.name] else {
        if p.required { throw Failure(.badArgument, "missing argument \(p.name)") }
        continue
      }
      // JSONSerialization gives NSNumber for both numbers and booleans; keep them apart.
      let isBool = (v as? NSNumber).map { CFGetTypeID($0) == CFBooleanGetTypeID() } ?? false
      let ok: Bool
      switch p.kind {
      case .string: ok = v is String
      case .boolean: ok = isBool
      case .number: ok = !isBool && v is NSNumber
      case .integer: ok = !isBool && (v as? NSNumber).map { $0.doubleValue == $0.doubleValue.rounded() && abs($0.doubleValue) < 1e9 } == true
      case .object: ok = v is [String: Any]
      }
      if !ok { throw Failure(.badArgument, "argument \(p.name) must be of type \(p.kind.rawValue)") }
    }
  }

  private func call(_ tool: Tool, _ args: [String: Any]) async -> [String: Any] {
    do {
      try check(tool, args)
      let rec = args["recording"] as? String ?? ""
      let project = args["project"] as? String
      let out = args["out"] as? String ?? ""
      let at = (args["at"] as? NSNumber)?.doubleValue ?? 0
      let maxDimension = (args["maxDimension"] as? NSNumber)?.intValue
      let overwrite = args["overwrite"] as? Bool ?? false
      let value: [String: Any]
      switch tool.name {
      case "inspect": value = try service.inspect(recording: rec)
      case "init": value = try service.initProject(recording: rec, project: project, overwrite: overwrite)
      case "get_project": value = try service.getProject(recording: rec, project: project)
      case "set_project":
        let data = try JSONSerialization.data(withJSONObject: args["edit"] ?? [:])
        value = try service.setProject(recording: rec, project: project, data: data)
      case "validate": value = try service.validate(recording: rec, project: project)
      case "autozoom": value = try service.autozoom(recording: rec, project: project, scale: (args["scale"] as? NSNumber)?.doubleValue)
      case "preview_frame":
        let f = try await service.framePNG(recording: rec, project: project, at: at, maxDimension: maxDimension ?? 1280)
        return ["content": [
          ["type": "image", "data": f.png.base64EncodedString(), "mimeType": "image/png"],
          ["type": "text", "text": encodeJSON(f.info)],
        ], "isError": false]
      case "frame": value = try await service.frame(recording: rec, project: project, at: at, out: out, maxDimension: maxDimension)
      case "export": value = try await service.export(recording: rec, project: project, out: out, overwrite: overwrite)
      default: throw Failure(.internalError, "no handler")
      }
      return ["content": [["type": "text", "text": encodeJSON(value)]], "isError": false]
    } catch {
      return ["content": [["type": "text", "text": encodeJSON(["error": Failure.from(error).json])]], "isError": true]
    }
  }
}
