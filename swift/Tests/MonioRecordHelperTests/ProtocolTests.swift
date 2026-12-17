import XCTest
import Foundation
@testable import MonioRecordHelper

final class ProtocolTests: XCTestCase {
  func testGarbageLineIsRefusedAndHelperKeepsServing() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    h.writeRaw(Data("this is not json\n".utf8))
    let e = h.wait { ($0["error"] as? String) == "badRequest" }
    XCTAssertNotNil(e, "garbage must be answered with badRequest")
    XCTAssertEqual(h.call("state")["state"] as? String, "idle")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testOversizedLineIsDroppedWithoutDesync() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    h.writeRaw(Data(String(repeating: "x", count: 200_000).utf8) + Data("\n".utf8))
    XCTAssertNotNil(h.wait { ($0["error"] as? String) == "lineTooLong" })
    XCTAssertEqual(h.call("state")["state"] as? String, "idle", "the next command after an oversized line still works")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testUnknownCommandAndMissingCmd() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("explode")["error"] as? String, "unknownCommand")
    h.writeRaw(Data("{\"id\":99}\n".utf8))
    XCTAssertEqual(h.reply(99)?["error"] as? String, "badRequest")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testStartTwiceIsWrongState() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    let a = h.call("start", startSpec(d))
    XCTAssertEqual(a["ok"] as? Bool, true, "\(a)")
    let b = h.call("start", startSpec(d, id: "bbbb2222"))
    XCTAssertEqual(b["error"] as? String, "wrongState", "\(b)")
    XCTAssertFalse(FileManager.default.fileExists(atPath: d.appendingPathComponent("bbbb2222.partial").path))
    _ = h.call("stop")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testStopBeforeStartIsWrongStateAndPauseResumeToo() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    for c in ["stop", "pause", "resume"] { XCTAssertEqual(h.call(c)["error"] as? String, "wrongState", c) }
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testScreenAndWindowSourcesAreRefusedUntilR5() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    for src in ["screen", "window"] {
      let h = try HelperProc(dir: d, source: src)
      XCTAssertEqual(h.call("start", startSpec(d))["error"] as? String, "unsupportedSource", src)
      h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
    }
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: d.path), [], "a refused source writes nothing")
  }

  func testMicOnlyAndEmptySpecsAreRefused() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(d, video: false, system: false, extra: ["mic": true]))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start", startSpec(d, video: false, system: false))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start")["error"] as? String, "badRequest")
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: d.path), [])
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testLineSplitterUnit() {
    var s = LineSplitter(maxLine: 8)
    XCTAssertEqual(s.feed(Data("ab\ncd".utf8)), [.line(Data("ab".utf8))])
    XCTAssertEqual(s.feed(Data("e\n".utf8)), [.line(Data("cde".utf8))])
    XCTAssertEqual(s.feed(Data("123456789ABC\nok\n".utf8)), [.tooLong, .line(Data("ok".utf8))])
    XCTAssertEqual(s.feed(Data("\n".utf8)), [.line(Data())])
  }
}

final class PathValidationTests: XCTestCase {
  func testRefusals() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let fm = FileManager.default
    func code(_ dir: String, launch: String?, id: String = "okid") -> String? {
      do { _ = try PathCheck.validate(dir: dir, launchDir: launch, id: id); return nil } catch let e as HelperError { return e.code } catch { return "other" }
    }
    XCTAssertNil(code(d.path, launch: d.path), "the plain case passes")
    XCTAssertNil(code(d.path + "/", launch: d.path), "a trailing slash is the same directory")
    XCTAssertEqual(code("relative/dir", launch: "relative/dir"), "pathRefused")
    XCTAssertEqual(code(d.path + "/../x", launch: d.path + "/../x"), "pathRefused", "..")
    XCTAssertEqual(code(d.path + "/sub/..", launch: d.path), "pathRefused", "trailing ..")
    XCTAssertEqual(code(d.path, launch: nil), "pathRefused", "no launch dir")
    let other = try makeRecDir(); defer { try? fm.removeItem(at: other) }
    XCTAssertEqual(code(other.path, launch: d.path), "pathRefused", "not the launch dir")
    for bad in ["", "../x", "a/b", ".", "..", "a b", String(repeating: "a", count: 65), "é"] {
      XCTAssertEqual(code(d.path, launch: d.path, id: bad), "pathRefused", "id \(bad.debugDescription)")
    }
    let link = d.deletingLastPathComponent().appendingPathComponent("rec-r4-link-\(UUID().uuidString.prefix(6))")
    try fm.createSymbolicLink(at: link, withDestinationURL: d); defer { try? fm.removeItem(at: link) }
    XCTAssertEqual(code(link.path, launch: link.path), "pathRefused", "symlinked recordings dir")
    let open = try makeRecDir(); defer { try? fm.removeItem(at: open) }
    try fm.setAttributes([.posixPermissions: 0o755], ofItemAtPath: open.path)
    XCTAssertEqual(code(open.path, launch: open.path), "pathRefused", "group/other accessible")
    try fm.createDirectory(at: d.appendingPathComponent("taken.partial"), withIntermediateDirectories: false)
    XCTAssertEqual(code(d.path, launch: d.path, id: "taken"), "pathRefused", "existing partial is never reused")
    try fm.createDirectory(at: d.appendingPathComponent("done1.rec"), withIntermediateDirectories: false)
    XCTAssertEqual(code(d.path, launch: d.path, id: "done1"), "pathRefused", "existing rec is never replaced")
    XCTAssertEqual(code(d.appendingPathComponent("missing").path, launch: d.appendingPathComponent("missing").path), "pathRefused")
  }

  func testProcessRefusesForeignDirAndCreatesNothing() throws {
    let d = try makeRecDir(), other = try makeRecDir()
    defer { try? FileManager.default.removeItem(at: d); try? FileManager.default.removeItem(at: other) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(other))["error"] as? String, "pathRefused")
    XCTAssertEqual(h.call("start", startSpec(d, id: "../evil"))["error"] as? String, "pathRefused")
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: other.path), [])
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: d.path), [])
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }
}
