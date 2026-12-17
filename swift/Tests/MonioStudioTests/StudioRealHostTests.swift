import Darwin
import XCTest

@testable import MonioStudio

/// REAL host process and REAL record helper, with SYNTHETIC frames. Skipped unless the binaries are named:
///   MONIO_HOST_BIN=<monio-host built with --features record>  MONIO_RECORD_HELPER=<monio-record-helper>
@MainActor
final class RealHostRecordFlowTests: XCTestCase {
  func testStudioDrivesTheRealHostAndHelperThroughAWholeRecording() async throws {
    let env = ProcessInfo.processInfo.environment
    guard let hostBin = env["MONIO_HOST_BIN"], FileManager.default.isExecutableFile(atPath: hostBin),
      let helper = env["MONIO_RECORD_HELPER"], FileManager.default.isExecutableFile(atPath: helper)
    else { throw XCTSkip("MONIO_HOST_BIN and MONIO_RECORD_HELPER not set") }

    let root = makeTempDir("j2-real")
    defer { try? FileManager.default.removeItem(at: root) }
    var lastError = ""
    for attempt in 1...3 {  // the R3 fragmented-writer flake can fail a recording that crosses 1 s; the helper README documents the retry
      let paths = StudioPaths(root: root.appendingPathComponent("S\(attempt)"))
      let model = HostStatusModel(runtimeDir: "", synthetic: true, paths: paths, factory: RealStudioHostFactory(), environment: env)
      model.grants.set("screen.read", on: true)
      model.grants.set("screen.record", on: true)
      XCTAssertEqual(model.state, .notChecked, "nothing starts by itself")
      await model.start()
      guard case .running(let summary) = model.state else { return XCTFail("host did not start: \(model.state)") }
      let pid = model.pid
      XCTAssertEqual(summary.group("record")?.state, "available", "record group: \(String(describing: summary.group("record")))")
      XCTAssertEqual(summary.group("record")?.simulated, true, "helper-synthetic reports simulated")
      XCTAssertEqual(model.generation, 1)
      XCTAssertFalse(model.hostId.isEmpty)

      let controller = RecordController()
      controller.clientProvider = { [weak model] in model?.client }
      await controller.refreshTargets()
      XCTAssertFalse(controller.targets.isEmpty, "synthetic host lists windows; refusal: \(String(describing: controller.refusal))")
      await controller.start()
      XCTAssertEqual(controller.phase, .recording, "refusal: \(String(describing: controller.refusal))")
      try await Task.sleep(nanoseconds: 300_000_000)
      await controller.pause()
      XCTAssertEqual(controller.phase, .paused)
      await controller.resume()
      try await Task.sleep(nanoseconds: 300_000_000)
      await controller.stop()
      let summaryOpt = controller.summary

      model.stop()
      // No leaked host: the pid is gone (reaped by the handle).
      var gone = false
      for _ in 0..<50 { if kill(pid, 0) != 0 && errno == ESRCH { gone = true; break }; try await Task.sleep(nanoseconds: 100_000_000) }
      XCTAssertTrue(gone, "monio-host pid \(pid) is still alive after stop")
      XCTAssertFalse(FileManager.default.fileExists(atPath: paths.runtimeRoot.path), "socket directory removed")

      guard controller.phase == .finished, let done = summaryOpt, done.complete else {
        lastError = "attempt \(attempt): phase \(controller.phase), refusal \(String(describing: controller.refusal)), summary \(String(describing: summaryOpt))"
        continue
      }
      XCTAssertTrue(done.path.hasSuffix(".rec"))
      XCTAssertTrue(FileManager.default.fileExists(atPath: done.path + "/manifest.json"))
      XCTAssertTrue(done.trackLines.contains { $0.hasPrefix("video") }, "tracks: \(done.trackLines)")
      XCTAssertGreaterThan(done.durationSec, 0.2)
      XCTAssertTrue(done.path.hasPrefix(paths.recordingsDir.path), "recording is in Studio's own recordings folder")
      // The edit model opens the REAL recording.
      let edit = EditModel()
      XCTAssertTrue(edit.open(recFolder: URL(fileURLWithPath: done.path)))
      XCTAssertEqual(edit.summary?.recordingId, done.recordingId)
      return
    }
    XCTFail("no complete recording in 3 attempts: \(lastError)")
  }
}
