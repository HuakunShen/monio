import XCTest
@testable import MonioEditorCore
import MonioRecordManifest

final class CodecTests: XCTestCase {
  static func golden() -> EditProject {
    EditProject(recordingId: "rec1", recordingPath: "takes/rec1.rec", ops: [
      .trim(inSec: 1, outSec: 9),
      .cut(start: 2, end: 3),
      .speed(start: 4, end: 6, factor: 2),
      .crop(NormRect(x: 0.1, y: 0.1, w: 0.5, h: 0.5)),
      .zoomPan([ZoomKeyframe(time: 1, scale: 1), ZoomKeyframe(time: 3, scale: 2.5, cx: 0.25, cy: 0.75, easing: .easeInOut)]),
      .annotation(Annotation(shape: .rect, start: 1, end: 2, x: 0.1, y: 0.1, w: 0.2, h: 0.2, color: RGBA(r: 1, g: 0, b: 0), filled: true)),
      .annotation(Annotation(shape: .arrow, start: 2, end: 3, x: 0.1, y: 0.1, x2: 0.5, y2: 0.5)),
      .annotation(Annotation(shape: .text, start: 3, end: 4, x: 0.3, y: 0.3, h: 0.05, text: "hello")),
      .audio(track: "mic", gain: 0.5, muted: false),
      .audio(track: "system-audio", gain: 1, muted: true),
    ], render: RenderSettings(width: 1280, height: 720, fps: 30, background: RGBA(r: 0.1, g: 0.1, b: 0.2), padding: 24, cornerRadius: 12,
                              shadow: ShadowSettings(radius: 16, offsetY: 6, opacity: 0.4)))
  }

  func testRoundTrip() throws {
    let p = Self.golden()
    XCTAssertEqual(try EditProjectCodec.decode(EditProjectCodec.encode(p)), p)
  }

  func testGoldenFixtureMatchesEncoding() throws {
    let data = try EditProjectCodec.encode(Self.golden())
    if ProcessInfo.processInfo.environment["MONIO_UPDATE_GOLDEN"] == "1" {
      try data.write(to: swiftRoot.appendingPathComponent("Tests/MonioEditorCoreTests/Fixtures/golden.edit.json"))
    }
    XCTAssertEqual(String(decoding: data, as: UTF8.self), String(decoding: try fixture("golden.edit.json"), as: UTF8.self))
  }

  func testGoldenFixtureDecodesToGolden() throws {
    XCTAssertEqual(try EditProjectCodec.decode(fixture("golden.edit.json")), Self.golden())
  }

  func testEncodingIsDeterministic() throws {
    XCTAssertEqual(try EditProjectCodec.encode(Self.golden()), try EditProjectCodec.encode(Self.golden()))
  }

  func testTolerantFixtureIgnoresUnknownKeysAndKeepsUnknownOps() throws {
    let p = try EditProjectCodec.decode(fixture("tolerant.edit.json"))
    XCTAssertEqual(p.recordingId, "rec9")
    XCTAssertEqual(p.ops.count, 4)
    XCTAssertEqual(p.ops[0], .trim(inSec: 0.5, outSec: 5))
    guard case .unknown(let k, let raw) = p.ops[1] else { return XCTFail("expected unknown") }
    XCTAssertEqual(k, "wipe")
    XCTAssertEqual(raw, .object(["kind": .string("wipe"), "direction": .string("left"), "nested": .object(["a": .array([.number(1), .number(2)])])]))
    guard case .unknown(let k2, _) = p.ops[2] else { return XCTFail("a malformed known op is preserved, not dropped") }
    XCTAssertEqual(k2, "speed")
    XCTAssertEqual(p.ops[3], .audio(track: "mic", gain: 1, muted: false), "missing optional fields default")
    XCTAssertEqual(p.render, RenderSettings(), "missing render block defaults")
  }

  func testUnknownOpsSurviveSaveAndLoad() throws {
    let p = try EditProjectCodec.decode(fixture("tolerant.edit.json"))
    let again = try EditProjectCodec.decode(EditProjectCodec.encode(p))
    XCTAssertEqual(again.ops, p.ops)
  }

  func testNewerVersionRefused() throws {
    XCTAssertThrowsError(try EditProjectCodec.decode(fixture("v2.edit.json"))) { XCTAssertEqual($0 as? EditProjectError, .unsupportedVersion(2)) }
  }

  func testOtherDocumentsRefused() throws {
    for s in ["{}", "[]", "not json", #"{"schema":"monio.recording","version":1}"#] {
      XCTAssertThrowsError(try EditProjectCodec.decode(Data(s.utf8)), s) { XCTAssertEqual($0 as? EditProjectError, .notAnEditProject) }
    }
  }

  func testSaveAndLoadFile() throws {
    let dir = FileManager.default.temporaryDirectory.appendingPathComponent("editcore-\(UUID().uuidString)")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: dir) }
    let url = dir.appendingPathComponent("edit.json")
    try EditProjectCodec.save(Self.golden(), to: url)
    XCTAssertEqual(try EditProjectCodec.load(from: url), Self.golden())
  }

  func testEveryOpKindEncodesItsKind() throws {
    let kinds = Self.golden().ops.map(\.kindName)
    XCTAssertEqual(Set(kinds), ["trim", "cut", "speed", "crop", "zoomPan", "annotation", "audio"])
    let json = String(decoding: try EditProjectCodec.encode(Self.golden()), as: UTF8.self)
    for k in Set(kinds) { XCTAssertTrue(json.contains("\"kind\" : \"\(k)\""), k) }
  }

  func testExportSettingsAreSeparateFromProject() throws {
    let json = String(decoding: try EditProjectCodec.encode(Self.golden()), as: UTF8.self)
    for k in ["destination", "bitrate", "container", "codec"] { XCTAssertFalse(json.contains(k), "export settings do not belong in edit.json: \(k)") }
    let e = ExportSettings(destination: URL(fileURLWithPath: "/tmp/x.mp4"), container: .mov, codec: .hevc, bitrate: 4_000_000)
    XCTAssertEqual(try JSONDecoder().decode(ExportSettings.self, from: JSONEncoder().encode(e)), e)
    let c = CaptureSettings(fps: 60, maxWidth: 2560, systemAudio: true, microphone: true)
    XCTAssertEqual(try JSONDecoder().decode(CaptureSettings.self, from: JSONEncoder().encode(c)), c)
  }

  func testRenderSettingsDecorationFlag() {
    XCTAssertFalse(RenderSettings().hasDecoration)
    XCTAssertTrue(RenderSettings(padding: 1).hasDecoration)
    XCTAssertTrue(RenderSettings(cornerRadius: 4).hasDecoration)
    XCTAssertTrue(RenderSettings(shadow: ShadowSettings(radius: 5, opacity: 0.5)).hasDecoration)
  }
}
