import AVFoundation
import CoreGraphics
import Foundation
import XCTest
@testable import MonioRecorder
import MonioEditorCore
import MonioEditorRender
import MonioRecordManifest

/// OWNER-RUN ONLY: records a real ScreenCaptureKit screen + system audio take with pause/resume
/// and exports an edited MP4 through `MonioEditorRender.Exporter`.
final class RealClipExportTests: XCTestCase {
  private func findRecordHelper() -> URL? {
    if let env = ProcessInfo.processInfo.environment["MONIO_RECORD_HELPER"], !env.isEmpty {
      let url = URL(fileURLWithPath: env)
      return FileManager.default.isExecutableFile(atPath: url.path) ? url : nil
    }
    let testBundleDir = Bundle(for: Self.self).bundleURL.deletingLastPathComponent()
    let sibling = testBundleDir.appendingPathComponent("monio-record-helper")
    if FileManager.default.isExecutableFile(atPath: sibling.path) {
      return sibling
    }
    return nil
  }

  private func sendLine(_ handle: FileHandle, _ payload: [String: Any]) throws {
    var d = try JSONSerialization.data(withJSONObject: payload)
    d.append(0x0A)
    handle.write(d)
  }

  private func readJsonLine(_ stdoutPipe: Pipe, id: Int, buffer: inout Data, timeout: TimeInterval = 10) throws -> [String: Any] {
    let deadline = Date().addingTimeInterval(timeout)
    let fd = stdoutPipe.fileHandleForReading.fileDescriptor
    while true {
      while let nl = buffer.firstIndex(of: 0x0A) {
        let line = buffer.prefix(upTo: nl)
        buffer.removeSubrange(...nl)
        if let obj = try? JSONSerialization.jsonObject(with: line) as? [String: Any],
          obj["id"] as? Int == id
        {
          return obj
        }
      }
      if Date() >= deadline { break }
      var pfd = pollfd(fd: fd, events: Int16(POLLIN), revents: 0)
      let ready = poll(&pfd, 1, 100)
      if ready > 0 {
        let chunk = stdoutPipe.fileHandleForReading.availableData
        if chunk.isEmpty { break }
        buffer.append(chunk)
      }
    }
    throw NSError(domain: "RealClipExportTests", code: 1, userInfo: [NSLocalizedDescriptionKey: "timed out reading monio-record-helper reply"])
  }

  func testRealScreenCapturePauseResumeAndEditorExport() async throws {
    try XCTSkipUnless(
      ProcessInfo.processInfo.environment["MONIO_REAL_SCK"] == "1",
      "MONIO_REAL_SCK=1 not set (owner-run only)"
    )
    try XCTSkipUnless(
      CGPreflightScreenCaptureAccess(),
      "Screen Recording is not granted to this process; this test never asks for it"
    )
    let helperURL = try XCTUnwrap(findRecordHelper(), "monio-record-helper binary not found; set MONIO_RECORD_HELPER")

    let workDir = URL(fileURLWithPath: "/Users/hk/.xross-tmp/real-edit-\(UUID().uuidString.prefix(8))", isDirectory: true)
    try FileManager.default.createDirectory(at: workDir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: workDir.path)
    defer { try? FileManager.default.removeItem(at: workDir) }

    let proc = Process()
    proc.executableURL = helperURL
    proc.arguments = ["--source", "screen", "--recordings-dir", workDir.path]
    let stdinPipe = Pipe()
    let stdoutPipe = Pipe()
    proc.standardInput = stdinPipe
    proc.standardOutput = stdoutPipe
    proc.standardError = FileHandle.nullDevice
    try proc.run()
    defer {
      if proc.isRunning { proc.terminate(); proc.waitUntilExit() }
    }

    let playAudio: () -> Void = {
      let soundPath = "/System/Library/Sounds/Submarine.aiff"
      guard FileManager.default.fileExists(atPath: soundPath) else { return }
      let p = Process()
      p.executableURL = URL(fileURLWithPath: "/usr/bin/afplay")
      p.arguments = [soundPath]
      try? p.run()
    }

    let spec: [String: Any] = [
      "recordingId": "real_edit_01",
      "dir": workDir.path,
      "video": true,
      "systemAudio": true,
      "mic": false,
      "target": ["kind": "display", "id": Int(CGMainDisplayID())],
      "fps": 30,
    ]
    var readBuf = Data()
    try sendLine(stdinPipe.fileHandleForWriting, ["id": 1, "cmd": "start", "spec": spec])
    let r1 = try readJsonLine(stdoutPipe, id: 1, buffer: &readBuf)
    XCTAssertEqual(r1["state"] as? String, "recording", "\(r1)")

    playAudio()
    try await Task.sleep(nanoseconds: 3_500_000_000)

    try sendLine(stdinPipe.fileHandleForWriting, ["id": 2, "cmd": "pause"])
    let r2 = try readJsonLine(stdoutPipe, id: 2, buffer: &readBuf)
    XCTAssertEqual(r2["state"] as? String, "paused", "\(r2)")

    try await Task.sleep(nanoseconds: 1_500_000_000)

    try sendLine(stdinPipe.fileHandleForWriting, ["id": 3, "cmd": "resume"])
    let r3 = try readJsonLine(stdoutPipe, id: 3, buffer: &readBuf)
    XCTAssertEqual(r3["state"] as? String, "recording", "\(r3)")

    playAudio()
    try await Task.sleep(nanoseconds: 3_500_000_000)

    try sendLine(stdinPipe.fileHandleForWriting, ["id": 4, "cmd": "stop"])
    let r4 = try readJsonLine(stdoutPipe, id: 4, buffer: &readBuf)
    XCTAssertEqual(r4["state"] as? String, "done", "\(r4)")
    try? stdinPipe.fileHandleForWriting.close()
    proc.waitUntilExit()

    let recFolder = workDir.appendingPathComponent("real_edit_01.rec", isDirectory: true)
    let manifestData = try Data(contentsOf: recFolder.appendingPathComponent("manifest.json"))
    let manifest = try ManifestCodec.decode(manifestData)
    XCTAssertTrue(manifest.complete, "recorded manifest should be complete")
    XCTAssertGreaterThanOrEqual(manifest.pausedSec, 1.0, "paused time should reflect the 1.5s pause")
    XCTAssertGreaterThanOrEqual(manifest.durationSec, 5.5, "recorded duration should span ~7s minus pause")

    let ops: [EditOp] = [
      .trim(inSec: 0.5, outSec: 5.0),
      .cut(start: 2.0, end: 2.8),
      .zoomPan([
        ZoomKeyframe(time: 0, scale: 1),
        ZoomKeyframe(time: 1.5, scale: 1.6, cx: 0.5, cy: 0.5, easing: .easeInOut),
      ]),
      .annotation(Annotation(shape: .rect, start: 0.5, end: 2.0, x: 0.1, y: 0.1, w: 0.25, h: 0.2, color: RGBA(r: 0, g: 0.7, b: 1), filled: false)),
    ]
    let project = EditProject(
      recordingId: manifest.recordingId,
      recordingPath: recFolder.lastPathComponent,
      ops: ops,
      render: RenderSettings()
    )
    let outURL = workDir.appendingPathComponent("exported.mp4")
    let exported = try await Exporter.export(
      recFolder: recFolder,
      project: project,
      settings: ExportSettings(destination: outURL, container: .mp4, codec: .h264)
    )
    XCTAssertEqual(exported.path, outURL.path)

    let asset = AVURLAsset(url: exported)
    let (playable, readable) = try await (asset.load(.isPlayable), asset.load(.isReadable))
    XCTAssertTrue(playable && readable)

    let info = try await inspect(exported)
    XCTAssertEqual(info.video, 1)
    XCTAssertEqual(info.codec, "avc1")
    XCTAssertGreaterThanOrEqual(info.audio, 1)
    let expectedDuration = project.resolvedDuration(sourceDuration: manifest.durationSec)
    XCTAssertEqual(info.duration, expectedDuration, accuracy: 0.45)

    let partials = try FileManager.default.contentsOfDirectory(atPath: workDir.path).filter { $0.hasSuffix(".partial") }
    XCTAssertEqual(partials, [])
  }
}
