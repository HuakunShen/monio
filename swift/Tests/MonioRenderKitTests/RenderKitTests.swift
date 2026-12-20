import Foundation
import MonioEditorCore
import MonioRecordManifest
import XCTest

@testable import MonioRecorder
@testable import MonioRenderKit

/// Synthetic take with a separate cursor: 2 s of gradient frames, a pointer line and two clicks.
private enum Fixture {
  private final class Clock: @unchecked Sendable { var ns: UInt64 = 5_000_000_000 }

  static func makeRec(in dir: URL, id: String = "take", seconds: Int = 2) throws -> URL {
    let clock = Clock()
    let t0 = clock.ns
    let pointer = PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                      space: PointerSpace(kind: "display", widthPt: 400, heightPt: 225), sampleHz: 120)
    let s = RecordSession(directory: dir, recordingId: id, options: RecordOptions(fps: 30, pointerTrack: pointer, cursorInVideo: false),
                          now: { clock.ns })
    try s.start()
    for i in 0..<(30 * seconds) {
      if let pb = SyntheticFrames.gradient(width: 320, height: 180, index: i) { s.appendVideo(pb, hostNs: t0 + UInt64(i) * 33_333_333) }
    }
    for k in 0...(120 * seconds) {
      s.appendPointer(x: 0.2 + 0.6 * Double(k) / Double(120 * seconds), y: 0.5, event: .move, visible: true, kind: nil, hostNs: t0 + UInt64(k) * 8_333_333)
    }
    for t in [0.5, 0.9] { s.appendPointerClick(x: 0.3, y: 0.5, button: "left", hostNs: t0 + UInt64(t * 1e9)) }
    let r = s.stop()
    guard let url = r.recURL, r.state == .done else { throw NSError(domain: "fixture", code: 1) }
    return url
  }
}

final class RenderKitTests: XCTestCase {
  /// `base/root` is served; `base/outside` is not.
  private var base: URL!
  private var root: URL!
  private var outside: URL!
  private let fm = FileManager.default

  override func setUpWithError() throws {
    base = URL(fileURLWithPath: try PathPolicy.realPath(NSTemporaryDirectory() + "render-\(UUID().uuidString.prefix(8))", base: "/"))
    root = base.appendingPathComponent("root")
    outside = base.appendingPathComponent("outside")
    try fm.createDirectory(at: root, withIntermediateDirectories: true)
    try fm.createDirectory(at: outside, withIntermediateDirectories: true)
  }

  override func tearDown() { try? fm.removeItem(at: base) }

  private func server() throws -> MCPServer { MCPServer(service: RenderService(paths: try .confined(to: root.path))) }

  private func rpc(_ method: String, _ params: [String: Any] = [:]) async throws -> [String: Any] {
    let data = try JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": 1, "method": method, "params": params])
    let reply = try await server().handle(line: String(decoding: data, as: UTF8.self))
    return try parse(XCTUnwrap(reply))
  }

  private func parse(_ s: String) throws -> [String: Any] {
    try XCTUnwrap(try JSONSerialization.jsonObject(with: Data(s.utf8)) as? [String: Any])
  }

  /// (isError, decoded JSON of the last text content, all content)
  private func tool(_ name: String, _ args: [String: Any]) async throws -> (Bool, [String: Any], [[String: Any]]) {
    let reply = try await rpc("tools/call", ["name": name, "arguments": args])
    let result = try XCTUnwrap(reply["result"] as? [String: Any], "\(reply)")
    let content = try XCTUnwrap(result["content"] as? [[String: Any]])
    let text = try XCTUnwrap(content.last?["text"] as? String)
    return (result["isError"] as? Bool ?? false, try parse(text), content)
  }

  private func failureCode(_ name: String, _ args: [String: Any], file: StaticString = #filePath, line: UInt = #line) async throws -> String {
    let (isError, body, _) = try await tool(name, args)
    XCTAssertTrue(isError, "\(body)", file: file, line: line)
    return (body["error"] as? [String: Any])?["code"] as? String ?? ""
  }

  private func edit(ops: [[String: Any]] = [], recordingPath: String = "take.rec", extra: [String: Any] = [:]) -> [String: Any] {
    var d: [String: Any] = ["schema": "monio.edit", "version": 1, "recordingId": "take", "recordingPath": recordingPath, "ops": ops]
    for (k, v) in extra { d[k] = v }
    return d
  }

  // MARK: protocol

  func testProtocolBasics() async throws {
    let s = try server()
    let parseError = await s.handle(line: "{nope")
    XCTAssertEqual((try parse(XCTUnwrap(parseError))["error"] as? [String: Any])?["code"] as? Int, -32700)
    for bad in ["[]", "5", #"{"id":1,"method":"ping"}"#, #"{"jsonrpc":"2.0","id":{},"method":"ping"}"#] {
      let reply = await s.handle(line: bad)
      XCTAssertEqual((try parse(XCTUnwrap(reply))["error"] as? [String: Any])?["code"] as? Int, -32600, bad)
    }
    let notification = await s.handle(line: #"{"jsonrpc":"2.0","method":"notifications/initialized"}"#)
    XCTAssertNil(notification)
    let initialized = try await rpc("initialize", ["protocolVersion": "2025-03-26"])
    XCTAssertEqual((initialized["result"] as? [String: Any])?["protocolVersion"] as? String, "2025-03-26")
    let list = try await rpc("tools/list")
    let tools = try XCTUnwrap((list["result"] as? [String: Any])?["tools"] as? [[String: Any]])
    XCTAssertEqual(Set(tools.compactMap { $0["name"] as? String }),
                   ["inspect", "init", "get_project", "set_project", "validate", "autozoom", "preview_frame", "frame", "export"])
    let unknown = try await rpc("tools/call", ["name": "shell"])
    XCTAssertEqual((unknown["error"] as? [String: Any])?["code"] as? Int, -32602)
    let method = try await rpc("resources/list")
    XCTAssertEqual((method["error"] as? [String: Any])?["code"] as? Int, -32601)
  }

  func testClosedAndTypedArguments() async throws {
    let cases: [(String, [String: Any])] = [
      ("inspect", [:]), ("inspect", ["recording": 4]), ("inspect", ["recording": "take.rec", "extra": 1]),
      ("init", ["recording": "take.rec", "overwrite": 1]), ("preview_frame", ["recording": "take.rec", "at": true]),
      ("preview_frame", ["recording": "take.rec", "at": 0, "maxDimension": 100.5]),
    ]
    for (name, args) in cases {
      let code = try await failureCode(name, args)
      XCTAssertEqual(code, "badArgument", "\(name) \(args)")
    }
  }

  // MARK: workflow

  func testAgentWorkflow() async throws {
    _ = try Fixture.makeRec(in: root)
    let (e1, info, _) = try await tool("inspect", ["recording": "take.rec"])
    XCTAssertFalse(e1, "\(info)")
    XCTAssertEqual((info["pointer"] as? [String: Any])?["clickCount"] as? Int, 2)

    let (e2, zoom, _) = try await tool("autozoom", ["recording": "take.rec", "scale": 2])
    XCTAssertFalse(e2, "\(zoom)")
    XCTAssertEqual(zoom["added"] as? Int, 1)

    let (_, got, _) = try await tool("get_project", ["recording": "take.rec"])
    var doc = try XCTUnwrap(got["edit"] as? [String: Any])
    var ops = try XCTUnwrap(doc["ops"] as? [[String: Any]])
    ops.append(["kind": "cursor", "style": "arrow", "scale": 3])
    doc["ops"] = ops
    doc["render"] = ["width": 640, "height": 360, "padding": 20, "cornerRadius": 8, "background": ["r": 0.1, "g": 0.2, "b": 0.4, "a": 1]]
    let (e3, set, _) = try await tool("set_project", ["recording": "take.rec", "edit": doc])
    XCTAssertFalse(e3, "\(set)")
    XCTAssertEqual((set["warnings"] as? [Any])?.count, 0, "\(set)")

    let (e4, meta, content) = try await tool("preview_frame", ["recording": "take.rec", "at": 0.6, "maxDimension": 320])
    XCTAssertFalse(e4, "\(meta)")
    XCTAssertEqual(content.first?["type"] as? String, "image")
    let png = try XCTUnwrap(Data(base64Encoded: XCTUnwrap(content.first?["data"] as? String)))
    XCTAssertEqual(Array(png.prefix(4)), [0x89, 0x50, 0x4E, 0x47])
    XCTAssertEqual(meta["width"] as? Int, 320)

    let (e5, v, _) = try await tool("validate", ["recording": "take.rec"])
    XCTAssertFalse(e5, "\(v)")
    for _ in 0..<2 {  // a frame may replace a PNG
      let (e6, f, _) = try await tool("frame", ["recording": "take.rec", "at": 1, "out": "shot.png"])
      XCTAssertFalse(e6, "\(f)")
    }
    let (e7, x, _) = try await tool("export", ["recording": "take.rec", "out": "out.mp4"])
    XCTAssertFalse(e7, "\(x)")
    XCTAssertGreaterThan(x["bytes"] as? Int ?? 0, 1000)
    let again = try await failureCode("export", ["recording": "take.rec", "out": "out.mp4"])
    XCTAssertEqual(again, "destinationExists")
    let (e8, y, _) = try await tool("export", ["recording": "take.rec", "out": "out.mp4", "overwrite": true])
    XCTAssertFalse(e8, "\(y)")
    XCTAssertEqual(try fm.contentsOfDirectory(atPath: root.path).sorted(), ["out.mp4", "shot.png", "take.edit.json", "take.rec"])
  }

  func testAutozoomKeepsManualRegions() async throws {
    _ = try Fixture.makeRec(in: root)
    let manual: [String: Any] = ["kind": "zoomRegion", "id": "mine", "start": 1.5, "end": 2.0, "scale": 3, "cx": 0.5, "cy": 0.5]
    _ = try await tool("set_project", ["recording": "take.rec", "edit": edit(ops: [manual])])
    for _ in 0..<2 {
      let (_, z, _) = try await tool("autozoom", ["recording": "take.rec"])
      let regions = try XCTUnwrap(z["zoomRegions"] as? [[String: Any]])
      XCTAssertTrue(regions.contains { $0["id"] as? String == "mine" }, "\(regions)")
      XCTAssertLessThanOrEqual(regions.count, 2)
    }
  }

  // MARK: confinement

  func testPathsOutsideTheRootAreRefused() async throws {
    _ = try Fixture.makeRec(in: root)
    let foreign = try Fixture.makeRec(in: outside)
    try fm.createSymbolicLink(at: root.appendingPathComponent("link.rec"), withDestinationURL: foreign)
    try fm.createSymbolicLink(at: root.appendingPathComponent("away"), withDestinationURL: outside)
    try fm.createSymbolicLink(at: root.appendingPathComponent("dangling.mp4"), withDestinationURL: outside.appendingPathComponent("new.mp4"))
    for path in ["../outside/take.rec", foreign.path, "link.rec", "away/take.rec", "away/../outside/take.rec", "take.rec/../../outside/take.rec"] {
      let code = try await failureCode("inspect", ["recording": path])
      XCTAssertEqual(code, "pathOutsideRoot", path)
    }
    for out in ["../outside/o.mp4", outside.path + "/o.mp4", "away/o.mp4", "dangling.mp4"] {
      let code = try await failureCode("export", ["recording": "take.rec", "out": out])
      XCTAssertEqual(code, "pathOutsideRoot", out)
      let png = try await failureCode("frame", ["recording": "take.rec", "at": 0, "out": out])
      XCTAssertEqual(png, "pathOutsideRoot", out)
    }
    for project in ["../outside/e.json", "away/e.json"] {
      let code = try await failureCode("init", ["recording": "take.rec", "project": project])
      XCTAssertEqual(code, "pathOutsideRoot", project)
    }
    XCTAssertEqual(try fm.contentsOfDirectory(atPath: outside.path), ["take.rec"])
  }

  func testLinkedAndEscapingRecordingFilesAreRefused() async throws {
    let rec = try Fixture.makeRec(in: root)
    let video = rec.appendingPathComponent("video.mp4")
    let moved = outside.appendingPathComponent("video.mp4")
    try fm.moveItem(at: video, to: moved)
    try fm.createSymbolicLink(at: video, withDestinationURL: moved)
    let linked = try await failureCode("inspect", ["recording": "take.rec"])
    XCTAssertEqual(linked, "pathOutsideRoot")
    try fm.removeItem(at: video)
    try fm.moveItem(at: moved, to: video)
    let manifestURL = rec.appendingPathComponent("manifest.json")
    var manifest = try ManifestCodec.decode(Data(contentsOf: manifestURL))
    manifest.tracks[0].file = "../../outside/video.mp4"
    try ManifestCodec.encode(manifest).write(to: manifestURL)
    let escaping = try await failureCode("preview_frame", ["recording": "take.rec", "at": 0])
    XCTAssertEqual(escaping, "notARecording")
  }

  func testRecordingPathInTheProjectIsConfined() async throws {
    let rec = try Fixture.makeRec(in: root)
    _ = try Fixture.makeRec(in: outside)
    try fm.createSymbolicLink(at: root.appendingPathComponent("away"), withDestinationURL: outside)
    for (path, expected) in [("../outside/take.rec", "badRecordingPath"), (rec.path, "badRecordingPath"),
                             ("away/take.rec", "pathOutsideRoot"), ("other.rec", "badRecordingPath")] {
      let code = try await failureCode("set_project", ["recording": "take.rec", "edit": edit(recordingPath: path)])
      XCTAssertEqual(code, expected, path)
      XCTAssertFalse(fm.fileExists(atPath: root.appendingPathComponent("take.edit.json").path))
      // The same holds for a file somebody else wrote.
      try JSONSerialization.data(withJSONObject: edit(recordingPath: path)).write(to: root.appendingPathComponent("bad.json"))
      let read = try await failureCode("export", ["recording": "take.rec", "project": "bad.json", "out": "o.mp4"])
      XCTAssertEqual(read, expected, path)
    }
  }

  func testWrongDestinationsAreRefused() async throws {
    let rec = try Fixture.makeRec(in: root)
    let manifest = try Data(contentsOf: rec.appendingPathComponent("manifest.json"))
    for name in ["notes.json", "fake.mp4", "fake.png"] { try Data("{}".utf8).write(to: root.appendingPathComponent(name)) }
    var code = try await failureCode("init", ["recording": "take.rec", "project": "notes.json", "overwrite": true])
    XCTAssertEqual(code, "wrongFileType")
    code = try await failureCode("set_project", ["recording": "take.rec", "project": "notes.json", "edit": edit()])
    XCTAssertEqual(code, "wrongFileType")
    code = try await failureCode("export", ["recording": "take.rec", "out": "fake.mp4", "overwrite": true])
    XCTAssertEqual(code, "wrongFileType")
    code = try await failureCode("frame", ["recording": "take.rec", "at": 0, "out": "fake.png"])
    XCTAssertEqual(code, "wrongFileType")
    code = try await failureCode("export", ["recording": "take.rec", "out": "take.rec", "overwrite": true])
    XCTAssertEqual(code, "wrongFileType")
    code = try await failureCode("export", ["recording": "take.rec", "out": "take.rec/video.mp4", "overwrite": true])
    XCTAssertEqual(code, "insideRecording")
    code = try await failureCode("init", ["recording": "take.rec", "project": "take.rec/manifest.json", "overwrite": true])
    XCTAssertEqual(code, "badRecordingPath")
    XCTAssertEqual(try Data(contentsOf: rec.appendingPathComponent("manifest.json")), manifest)
    XCTAssertEqual(try Data(contentsOf: root.appendingPathComponent("fake.mp4")), Data("{}".utf8))
  }

  func testInvalidProjectsAreNotWritten() async throws {
    _ = try Fixture.makeRec(in: root)
    let bad: [[String: Any]] = [
      edit(ops: [["kind": "speed", "start": 0, "end": 1, "factor": 100]]),
      edit(ops: [["kind": "cursor", "scale": "big"]]),
      edit(extra: ["render": ["width": 100_000, "height": 10]]),
      edit(extra: ["render": ["padding": 1e300]]),
    ]
    for doc in bad {
      let code = try await failureCode("set_project", ["recording": "take.rec", "edit": doc])
      XCTAssertEqual(code, "invalidProject", "\(doc)")
    }
    let notAProject = try await failureCode("set_project", ["recording": "take.rec", "edit": ["schema": "x"]])
    XCTAssertEqual(notAProject, "notAProject")
    XCTAssertFalse(fm.fileExists(atPath: root.appendingPathComponent("take.edit.json").path))
    let (isError, ok, _) = try await tool("set_project", ["recording": "take.rec", "edit": edit(ops: [["kind": "cursor", "sacle": 2]])])
    XCTAssertFalse(isError)
    XCTAssertEqual((ok["warnings"] as? [[String: Any]])?.first?["code"] as? String, "ignoredField")
  }

  /// The documented example is a real, accepted project (without the audio op, as the README says for a silent take).
  func testReadmeExampleIsAccepted() async throws {
    _ = try Fixture.makeRec(in: root, seconds: 10)
    let readme = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
      .appendingPathComponent("Sources/MonioRenderKit/README.md")
    let block = try XCTUnwrap(try String(contentsOf: readme, encoding: .utf8).components(separatedBy: "```json\n").dropFirst().first)
    var doc = try parse(XCTUnwrap(block.components(separatedBy: "```").first))
    doc["ops"] = try XCTUnwrap(doc["ops"] as? [[String: Any]]).filter { $0["kind"] as? String != "audio" }
    let (isError, body, _) = try await tool("set_project", ["recording": "take.rec", "edit": doc])
    XCTAssertFalse(isError, "\(body)")
    XCTAssertEqual((body["warnings"] as? [Any])?.count, 0, "\(body)")
    let (failed, frame, _) = try await tool("preview_frame", ["recording": "take.rec", "at": 3.0, "maxDimension": 640])
    XCTAssertFalse(failed, "\(frame)")
  }

  // MARK: command line

  func testCommandLine() async throws {
    let rec = try Fixture.makeRec(in: root)
    func run(_ args: [String]) async throws -> (Int32, [String: Any]) {
      let r = await CommandLineTool.execute(args, paths: .unrestricted(base: root.path))
      return (r.status, try parse(r.json))
    }
    var (status, out) = try await run(["init", rec.path])
    XCTAssertEqual(status, 0, "\(out)")
    XCTAssertEqual((out["edit"] as? [String: Any])?["recordingPath"] as? String, "take.rec")
    (status, out) = try await run(["autozoom", "take.rec", "--scale", "2.5"])
    XCTAssertEqual(status, 0, "\(out)")
    (status, out) = try await run(["validate", "take.rec"])
    XCTAssertEqual(out["valid"] as? Bool, true, "\(out)")
    (status, out) = try await run(["frame", "take.rec", "--at", "0.5", "--out", "f.png"])
    XCTAssertEqual(status, 0, "\(out)")
    for args in [[], ["nope"], ["inspect"], ["inspect", "take.rec", "--what"], ["export", "take.rec"], ["frame", "take.rec", "--at", "x", "--out", "f.png"]] {
      (status, out) = try await run(args)
      XCTAssertEqual(status, 2, "\(args)")
      XCTAssertEqual((out["error"] as? [String: Any])?["code"] as? String, "usage")
    }
    (status, out) = try await run(["inspect", "missing.rec"])
    XCTAssertEqual(status, 1)
    XCTAssertEqual((out["error"] as? [String: Any])?["code"] as? String, "notFound")
  }
}
