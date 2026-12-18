import XCTest
@testable import MonioRecorder

/// Real SIGKILL of a subprocess that records synthetic frames; asserts the outcomes documented in FRAGMENT-RESULTS.md.
final class KillRecoveryTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  /// Runs the probe for `seconds` of wall time, then SIGKILLs it. Returns the leftover file.
  private func recordAndKill(mode: String, ext: String, seconds: Double) throws -> URL {
    let probe = try XCTUnwrap(killProbeURL(), "kill probe binary not found next to the test bundle")
    let out = dir.appendingPathComponent("leftover.\(ext)")
    let p = Process()
    p.executableURL = probe
    p.arguments = [mode, out.path]
    let pipe = Pipe(); p.standardOutput = pipe
    try p.run()
    Thread.sleep(forTimeInterval: seconds)
    kill(p.processIdentifier, SIGKILL)
    p.waitUntilExit()
    XCTAssertEqual(p.terminationReason, .uncaughtSignal)
    XCTAssertEqual(p.terminationStatus, SIGKILL)
    return out
  }

  func testFragmentedMp4SurvivesSigkill() throws {
    let f = try recordAndKill(mode: "mp4-frag", ext: "mp4", seconds: 6)
    let i = assetInfo(f)
    XCTAssertTrue(i.readable)
    XCTAssertEqual(i.video, 1); XCTAssertEqual(i.audio, 1)
    XCTAssertGreaterThan(i.duration, 1.0)
    XCTAssertLessThan(i.duration, 6.0, "never longer than what was recorded")
  }

  func testDefaultMp4IsUnreadableAfterSigkill() throws {
    let f = try recordAndKill(mode: "mp4-default", ext: "mp4", seconds: 3)
    XCTAssertTrue(FileManager.default.fileExists(atPath: f.path))
    XCTAssertFalse(assetInfo(f).readable, "documented: no moov atom, so a non-fragmented mp4 is lost")
  }

  func testFragmentedM4aSurvivesSigkill() throws {
    let f = try recordAndKill(mode: "m4a-frag", ext: "m4a", seconds: 4)
    let i = assetInfo(f)
    XCTAssertTrue(i.readable)
    XCTAssertEqual(i.audio, 1)
    XCTAssertGreaterThan(i.duration, 1.0)
  }

  func testDefaultM4aIsUnreadableAfterSigkill() throws {
    let f = try recordAndKill(mode: "m4a-default", ext: "m4a", seconds: 3)
    XCTAssertFalse(assetInfo(f).readable)
  }

  func testCafSurvivesSigkill() throws {
    let f = try recordAndKill(mode: "caf", ext: "caf", seconds: 4)
    let i = assetInfo(f)
    XCTAssertTrue(i.readable)
    XCTAssertGreaterThan(i.duration, 1.5)
  }
}

/// Measurement, off by default: `MONIO_FLAKE_RUNS=60 swift test --filter FlakeLoopTests` (about 3.5 s per run).
/// `MONIO_REORDER=1` reintroduces the -16341 cause (B-frame reordering) as the negative control.
final class FlakeLoopTests: XCTestCase {
  func testFragmentedRealTimeRunsNeverFailAtFinish() throws {
    guard let n = ProcessInfo.processInfo.environment["MONIO_FLAKE_RUNS"].flatMap(Int.init) else { throw XCTSkip("set MONIO_FLAKE_RUNS=<n> to measure") }
    let probe = try XCTUnwrap(killProbeURL())
    let dir = try makeTempDir(); defer { try? FileManager.default.removeItem(at: dir) }
    var failures = 0
    for i in 0..<n {
      let p = Process(); p.executableURL = probe; p.arguments = ["rt-frag", dir.appendingPathComponent("r\(i).mp4").path, "3"]
      let pipe = Pipe(); p.standardOutput = pipe; try p.run(); p.waitUntilExit()
      let out = String(decoding: pipe.fileHandleForReading.readDataToEndOfFile(), as: UTF8.self)
      if !out.contains("finished /") { failures += 1; print("flake run \(i): \(out.prefix(200))") }
    }
    print("FLAKE RATE: \(failures) / \(n)")
    XCTAssertEqual(failures, 0)
  }
}
