// G11 batch.run Swift client wrapper against a REAL monio-host child (SIMULATED provider via --synthetic).
// Needs MONIO_HOST_BIN=/path/to/monio-host (default build without the `record` feature); skipped when unset.
import XCTest
import Foundation
@testable import MonioHostClient

final class HostBatchTests: XCTestCase {
  private var procs: [Process] = []
  private var dirs: [String] = []

  override func tearDown() {
    for p in procs where p.isRunning { p.terminate(); p.waitUntilExit() }
    for d in dirs { try? FileManager.default.removeItem(atPath: d) }
    procs = []; dirs = []
    super.tearDown()
  }

  private func hostBinary() throws -> String {
    guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset: real-host batch tests are SKIPPED")
    }
    return p
  }

  /// Short unique dir under the Mac data volume (the unix socket path is limited to 104 bytes).
  private func newDir(_ name: String) -> String {
    let base = ProcessInfo.processInfo.environment["TMPDIR"] ?? "/Users/hk/.xross-tmp"
    let d = base + "/mhcb-\(name)-\(getpid())"
    try? FileManager.default.removeItem(atPath: d)
    dirs.append(d)
    return d
  }

  /// Starts a real `monio-host --synthetic` child on `dir` with `screen.read` only (no `audio.system`).
  private func startHost(_ dir: String) throws {
    let bin = try hostBinary()
    let p = Process()
    p.executableURL = URL(fileURLWithPath: bin)
    p.arguments = ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read"]
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    try p.run()
    procs.append(p)
    for _ in 0..<200 {
      if FileManager.default.fileExists(atPath: dir + "/host.sock"),
         FileManager.default.fileExists(atPath: dir + "/host.token") {
        return
      }
      Thread.sleep(forTimeInterval: 0.05)
    }
    XCTFail("host did not start in \(dir)")
  }

  func testBatchAllStepsSucceedInOrder() throws {
    let dir = newDir("ok")
    try startHost(dir)
    let c = try MonioHostClient.connect(runtimeDir: dir, name: "swift-batch-ok")
    defer { c.close() }
    _ = try c.openSession()
    let targets = try c.targets()
    XCTAssertFalse(targets.isEmpty)

    let res = try c.batch([
      HostBatchStep(method: "targets.list"),
      HostBatchStep(method: "permissions.check"),
      HostBatchStep(method: "targets.pick", params: ["target": targets[0].target]),
    ])
    XCTAssertTrue(res.stopOnError)
    XCTAssertNil(res.stoppedAt)
    XCTAssertEqual(res.steps.count, 3)
    XCTAssertTrue(res.steps.allSatisfy(\.isOk))
    let firstObj = try XCTUnwrap(res.steps[0].value as? [String: Any])
    let listed = try XCTUnwrap(firstObj["targets"] as? [[String: Any]])
    XCTAssertEqual(listed.first?["target"] as? String, targets[0].target)
  }

  func testBatchStopOnErrorAndSingleCallParity() throws {
    let dir = newDir("parity")
    try startHost(dir)
    let c = try MonioHostClient.connect(runtimeDir: dir, name: "swift-batch-parity")
    defer { c.close() }
    _ = try c.openSession()

    var aloneRecord: MonioHostError?
    XCTAssertThrowsError(try c.call("record.start")) { aloneRecord = $0 as? MonioHostError }
    let expRecord = try XCTUnwrap(aloneRecord)

    var aloneAudio: MonioHostError?
    XCTAssertThrowsError(try c.call("audio.subscribe")) { aloneAudio = $0 as? MonioHostError }
    let expAudio = try XCTUnwrap(aloneAudio)

    let r1 = try c.batch([
      HostBatchStep(method: "targets.list"),
      HostBatchStep(method: "record.start"),
      HostBatchStep(method: "permissions.check"),
    ])
    XCTAssertTrue(r1.stopOnError)
    XCTAssertEqual(r1.stoppedAt, 1)
    XCTAssertEqual(r1.steps.count, 2, "step after failure must not run")
    XCTAssertTrue(r1.steps[0].isOk)
    let err1 = try XCTUnwrap(r1.steps[1].hostError)
    XCTAssertEqual(err1.code, "unsupported")
    XCTAssertEqual(err1.reason, "notCompiledIn")
    XCTAssertEqual(err1.code, expRecord.code)
    XCTAssertEqual(err1.reason, expRecord.reason)
    XCTAssertEqual(err1.stage, expRecord.stage)

    let r2 = try c.batch([
      HostBatchStep(method: "targets.list"),
      HostBatchStep(method: "audio.subscribe"),
      HostBatchStep(method: "permissions.check"),
    ])
    XCTAssertEqual(r2.stoppedAt, 1)
    XCTAssertEqual(r2.steps.count, 2)
    let err2 = try XCTUnwrap(r2.steps[1].hostError)
    XCTAssertEqual(err2.code, "notAuthorized")
    XCTAssertEqual(err2.code, expAudio.code)
    XCTAssertEqual(err2.reason, expAudio.reason)
    XCTAssertEqual(err2.stage, expAudio.stage)
  }

  func testBatchContinueWhenStopOnErrorIsFalse() throws {
    let dir = newDir("cont")
    try startHost(dir)
    let c = try MonioHostClient.connect(runtimeDir: dir, name: "swift-batch-cont")
    defer { c.close() }
    _ = try c.openSession()

    let res = try c.batch([
      HostBatchStep(method: "targets.list"),
      HostBatchStep(method: "audio.subscribe"),
      HostBatchStep(method: "permissions.check"),
    ], stopOnError: false)
    XCTAssertFalse(res.stopOnError)
    XCTAssertNil(res.stoppedAt)
    XCTAssertEqual(res.steps.count, 3)
    XCTAssertTrue(res.steps[0].isOk)
    XCTAssertEqual(res.steps[1].hostError?.code, "notAuthorized")
    XCTAssertTrue(res.steps[2].isOk)
  }

  func testBatchLimitsNestedAndNotBatchable() throws {
    let dir = newDir("refusal")
    try startHost(dir)
    let c = try MonioHostClient.connect(runtimeDir: dir, name: "swift-batch-refusal")
    defer { c.close() }
    _ = try c.openSession()

    XCTAssertThrowsError(try c.batch([
      HostBatchStep(method: "targets.list"),
      HostBatchStep(method: "targets.list"),
    ], maxSteps: 1)) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.code, "resourceLimit")
      XCTAssertEqual(err?.reason, "tooManySteps")
    }

    let res = try c.batch([
      HostBatchStep(method: "batch.run", params: ["steps": [["method": "targets.list", "params": [String: Any]()]]]),
      HostBatchStep(method: "session.stop"),
      HostBatchStep(method: "targets.list"),
    ], stopOnError: false)
    XCTAssertNil(res.stoppedAt)
    XCTAssertEqual(res.steps.count, 3)
    XCTAssertEqual(res.steps[0].hostError?.code, "badRequest")
    XCTAssertEqual(res.steps[0].hostError?.reason, "nestedBatch")
    XCTAssertEqual(res.steps[1].hostError?.code, "badRequest")
    XCTAssertEqual(res.steps[1].hostError?.reason, "notBatchable")
    XCTAssertTrue(res.steps[2].isOk, "session must remain open")
  }

  func testBatchOnInvalidatedClientThrowsHostRestarted() throws {
    let dir = newDir("restart")
    try startHost(dir)
    let c = try MonioHostClient.connect(runtimeDir: dir, name: "swift-batch-restart")
    defer { c.close() }
    _ = try c.openSession()
    c.invalidateForRestart()
    XCTAssertThrowsError(try c.batch([HostBatchStep(method: "targets.list")])) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.isHostRestarted, true)
    }
  }
}
