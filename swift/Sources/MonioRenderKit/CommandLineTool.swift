// `monio-render`: one JSON object on stdout per command; exit 0 on success, 1 on failure, 2 on a usage error.
import Foundation

public enum CommandLineTool {
  public static let usage = """
    monio-render inspect  <rec>
    monio-render init     <rec> [--project edit.json] [--overwrite]
    monio-render validate <rec> [--project edit.json]
    monio-render autozoom <rec> [--project edit.json] [--scale 1.9]
    monio-render frame    <rec> --at SECONDS --out x.png [--project edit.json] [--max-dimension N]
    monio-render export   <rec> --out x.mp4 [--project edit.json] [--overwrite]
    monio-render mcp      --root ABS_DIR
    """

  private struct Spec {
    var options: Set<String>
    var required: Set<String> = []
    var flags: Set<String> = []
  }

  private static let commands: [String: Spec] = [
    "inspect": Spec(options: []),
    "init": Spec(options: ["--project"], flags: ["--overwrite"]),
    "validate": Spec(options: ["--project"]),
    "autozoom": Spec(options: ["--project", "--scale"]),
    "frame": Spec(options: ["--project", "--at", "--out", "--max-dimension"], required: ["--at", "--out"]),
    "export": Spec(options: ["--project", "--out"], required: ["--out"], flags: ["--overwrite"]),
  ]

  /// Runs one command and returns its exit status and the JSON it prints.
  public static func execute(_ args: [String], paths: PathPolicy = .unrestricted()) async -> (status: Int32, json: String) {
    do {
      var out = try await perform(args, paths: paths)
      out["ok"] = true
      return (0, encodeJSON(out))
    } catch {
      let f = Failure.from(error)
      return (f.code == .usage ? 2 : 1, encodeJSON(["ok": false, "error": f.json]))
    }
  }

  private static func perform(_ args: [String], paths: PathPolicy) async throws -> [String: Any] {
    guard let name = args.first, let spec = commands[name] else { throw Failure(.usage, usage) }
    var positional: [String] = [], values: [String: String] = [:], flags: Set<String> = []
    var rest = args.dropFirst()[...]
    while let a = rest.popFirst() {
      if spec.flags.contains(a) { flags.insert(a) } else if spec.options.contains(a) {
        guard let v = rest.popFirst(), values[a] == nil else { throw Failure(.usage, "\(a) needs one value") }
        values[a] = v
      } else if a.hasPrefix("--") {
        throw Failure(.usage, "unknown option \(a)\n\(usage)")
      } else {
        positional.append(a)
      }
    }
    guard positional.count == 1, spec.required.allSatisfy({ values[$0] != nil }) else { throw Failure(.usage, usage) }
    let rec = positional[0], project = values["--project"]
    func number(_ key: String) throws -> Double? {
      guard let s = values[key] else { return nil }
      guard let v = Double(s), v.isFinite else { throw Failure(.usage, "\(key) needs a number") }
      return v
    }
    let service = RenderService(paths: paths)
    switch name {
    case "inspect": return try service.inspect(recording: rec)
    case "init": return try service.initProject(recording: rec, project: project, overwrite: flags.contains("--overwrite"))
    case "validate": return try service.validate(recording: rec, project: project)
    case "autozoom": return try service.autozoom(recording: rec, project: project, scale: try number("--scale"))
    case "frame":
      var dimension: Int?
      if let s = values["--max-dimension"] {
        guard let v = Int(s) else { throw Failure(.usage, "--max-dimension needs an integer") }
        dimension = v
      }
      return try await service.frame(recording: rec, project: project, at: try number("--at") ?? 0, out: values["--out"]!, maxDimension: dimension)
    default:
      return try await service.export(recording: rec, project: project, out: values["--out"]!, overwrite: flags.contains("--overwrite"))
    }
  }

  public static func run(_ args: [String]) async -> Int32 {
    if args.first == "mcp" {
      do {
        guard args.count == 3, args[1] == "--root" else { throw Failure(.usage, usage) }
        let server = MCPServer(service: RenderService(paths: try PathPolicy.confined(to: args[2])))
        await server.serveStandardIO()
        return 0
      } catch {
        // stdout belongs to the protocol, so a start failure goes to stderr.
        let f = Failure.from(error)
        FileHandle.standardError.write(Data((encodeJSON(["ok": false, "error": f.json]) + "\n").utf8))
        return f.code == .usage ? 2 : 1
      }
    }
    let r = await execute(args)
    print(r.json)
    return r.status
  }
}

/// Compact, one line, stable key order.
func encodeJSON(_ object: [String: Any]) -> String {
  guard JSONSerialization.isValidJSONObject(object),
    let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys, .withoutEscapingSlashes])
  else { return #"{"ok":false,"error":{"code":"internalError","message":"unencodable result"}}"# }
  return String(decoding: data, as: UTF8.self)
}
