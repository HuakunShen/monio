// Protocol 0.2 through HostHandle against a REAL monio-host child (SIMULATED provider: --synthetic).
// Needs MONIO_HOST_BIN=<path to monio-host>; without it these tests are skipped with a message.
import Foundation
import XCTest
import MonioHostClient
@testable import MonioHostHandle

private func v02Bin() throws -> URL {
  guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
    FileHandle.standardError.write(Data("!!! MONIO_HOST_BIN is unset: protocol 0.2 handle tests are SKIPPED.\n".utf8))
    throw XCTSkip("MONIO_HOST_BIN unset")
  }
  return URL(fileURLWithPath: p)
}

private func v02Root(_ name: String) throws -> URL {
  let base = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TMPDIR"] ?? "/Users/hk/.xross-tmp")
  let dir = base.appendingPathComponent("hv2-\(getpid())-\(name)")
  try? FileManager.default.removeItem(at: dir)
  try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
  return dir
}

private func v02Options(_ bin: URL, _ root: URL) -> HostOptions {
  HostOptions(
    hostBinary: bin,
    runtimeDir: root.appendingPathComponent("rt"),
    extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"])
}

private func assertHostRestarted(_ e: Error, file: StaticString = #filePath, line: UInt = #line) {
  let err = e as? MonioHostError
  XCTAssertEqual(err?.code, "stopped", file: file, line: line)
  XCTAssertEqual(err?.reason, "hostRestarted", file: file, line: line)
  XCTAssertEqual(err?.isHostRestarted, true, file: file, line: line)
}

final class HostHandleV02Tests: XCTestCase {
  func testHostIdIsStableWithinOneHostAndChangesAfterRestart() throws {
    let bin = try v02Bin()
    let root = try v02Root("h1")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    let c1 = try h.connect(label: "v02-1")
    let c2 = try h.connect(label: "v02-2")
    XCTAssertEqual(c1.hostId.count, 16)
    XCTAssertEqual(c1.hostId, c2.hostId)
    let before = c1.hostId
    _ = try h.restart()
    let c3 = try h.connect(label: "v02-3")
    XCTAssertNotEqual(c3.hostId, before, "a restarted host is a new process with a new hostId")
    c1.close(); c2.close(); c3.close()
    try h.stop()
  }

  func testOldClientAfterRestartFailsWithTypedHostRestarted() throws {
    let bin = try v02Bin()
    let root = try v02Root("h2")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    let old = try h.connect(label: "v02-old")
    _ = try old.call("host.describe")
    _ = try h.restart()
    XCTAssertThrowsError(try old.call("host.describe")) { e in assertHostRestarted(e) }
    XCTAssertThrowsError(try old.openSession()) { e in assertHostRestarted(e) }
    old.close()
    try h.stop()
  }

  func testSessionFromBeforeRestartIsRefusedByNewHost() throws {
    let bin = try v02Bin()
    let root = try v02Root("h3")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    let old = try h.connect(label: "v02-s1")
    let s1 = try old.openSession()
    old.close()
    _ = try h.restart()
    let fresh = try h.connect(label: "v02-s2")
    XCTAssertThrowsError(try fresh.call("session.stop", ["session": s1])) { e in assertHostRestarted(e) }
    fresh.close()
    try h.stop()
  }

  func testConnectPinnedToOldHostIdAfterRestartIsHostRestarted() throws {
    let bin = try v02Bin()
    let root = try v02Root("h4")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    let old = try h.connect(label: "v02-p1")
    let pinned = old.hostId
    old.close()
    _ = try h.restart()
    XCTAssertThrowsError(try h.connect(label: "v02-p2", expectedHostId: pinned)) { e in
      assertHostRestarted(e)
    }
    let fresh = try h.connect(label: "v02-p3", expectedHostId: try h.connect(label: "v02-p4").hostId)
    XCTAssertNotEqual(fresh.hostId, pinned)
    fresh.close()
    try h.stop()
  }

  func testOpenedSessionIsScopedToItsHostId() throws {
    let bin = try v02Bin()
    let root = try v02Root("h5")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    let c = try h.connect(label: "v02-scope")
    let s = try c.openSession()
    XCTAssertTrue(s.hasPrefix(c.hostId + "."), "session \(s) must carry the host id \(c.hostId)")
    XCTAssertEqual(c.hostVersion, "0.2")
    c.close()
    try h.stop()
  }

  func testEveryRestartMintsADistinctHostId() throws {
    let bin = try v02Bin()
    let root = try v02Root("h6")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(v02Options(bin, root))
    var ids: [String] = []
    for _ in 0..<3 {
      let c = try h.connect(label: "v02-gen")
      ids.append(c.hostId)
      c.close()
      _ = try h.restart()
    }
    XCTAssertEqual(Set(ids).count, 3, "ids were \(ids)")
    try h.stop()
  }
}
