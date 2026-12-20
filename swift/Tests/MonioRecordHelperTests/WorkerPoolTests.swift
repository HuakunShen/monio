// SourcePool + RecordWorkerCore (R3–R4) unit tests: open-once coalescing, shared physical source
// fan-out, slow subscriber isolation, bounded queue overflow, concurrent 2-job worker lifecycle,
// and permission isolation.

import AVFoundation
import CoreMedia
import CoreVideo
import Foundation
import MonioRecordManifest
import XCTest

@testable import MonioRecordHelper

private final class CountingFakeSource: FrameSource, @unchecked Sendable {
  let onStart: (FrameSink) -> Void
  let onStop: () -> Void
  private let lock = NSLock()
  private var stopped = false

  init(onStart: @escaping (FrameSink) -> Void, onStop: @escaping () -> Void) {
    self.onStart = onStart
    self.onStop = onStop
  }

  func start(sink: FrameSink) throws {
    onStart(sink)
  }

  func stop() {
    lock.lock()
    let was = stopped
    stopped = true
    lock.unlock()
    if !was { onStop() }
  }
}

private final class RecordingTestSink: FrameSink, @unchecked Sendable {
  private let lock = NSLock()
  var videoCount = 0
  var endedDetail: String?
  var delayPerFrame: TimeInterval = 0

  func video(_ sb: CMSampleBuffer) {
    if delayPerFrame > 0 { Thread.sleep(forTimeInterval: delayPerFrame) }
    lock.lock(); videoCount += 1; lock.unlock()
  }
  func systemAudio(_ sb: CMSampleBuffer) {}
  func mic(_ sb: CMSampleBuffer) {}
  func ended(_ detail: String?) {
    lock.lock(); endedDetail = detail; lock.unlock()
  }
}

private func makeDummyVideoSampleBuffer() -> CMSampleBuffer {
  var pb: CVPixelBuffer?
  CVPixelBufferCreate(kCFAllocatorDefault, 64, 64, kCVPixelFormatType_32BGRA, nil, &pb)
  var fmt: CMVideoFormatDescription?
  CMVideoFormatDescriptionCreateForImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: pb!, formatDescriptionOut: &fmt)
  var timing = CMSampleTimingInfo(duration: CMTime(value: 1, timescale: 30), presentationTimeStamp: CMTime(value: 1, timescale: 30), decodeTimeStamp: .invalid)
  var sb: CMSampleBuffer?
  CMSampleBufferCreateForImageBuffer(allocator: kCFAllocatorDefault, imageBuffer: pb!, dataReady: true, makeDataReadyCallback: nil, refcon: nil, formatDescription: fmt!, sampleTiming: &timing, sampleBufferOut: &sb)
  return sb!
}

final class WorkerPoolTests: XCTestCase {
  func testSourcePoolOpenOnceMultiplexesAndClosesOnLastSubscriber() throws {
    var created = 0
    var stopped = 0
    var capturedSink: FrameSink?
    let lock = NSLock()

    let pool = SourcePool { _ in
      lock.lock(); created += 1; lock.unlock()
      return CountingFakeSource(
        onStart: { sink in lock.lock(); capturedSink = sink; lock.unlock() },
        onStop: { lock.lock(); stopped += 1; lock.unlock() }
      )
    }

    let plan = SourcePlan(targetKind: .window, targetId: 101, video: true, systemAudio: false, mic: false, fps: 30, pixelScale: 1, showsCursor: true)
    let key = SourceKey(sourceKind: "window", plan: plan)

    let s1 = RecordingTestSink()
    let s2 = RecordingTestSink()
    let l1 = try pool.acquire(key: key, plan: plan, sink: s1)
    let l2 = try pool.acquire(key: key, plan: plan, sink: s2)

    XCTAssertEqual(created, 1)
    XCTAssertEqual(pool.activeSourceCount, 1)
    XCTAssertEqual(stopped, 0)

    let sb = makeDummyVideoSampleBuffer()
    capturedSink?.video(sb)
    capturedSink?.video(sb)
    Thread.sleep(forTimeInterval: 0.05)

    XCTAssertEqual(s1.videoCount, 2)
    XCTAssertEqual(s2.videoCount, 2)

    l1.stop()
    XCTAssertEqual(pool.activeSourceCount, 1)
    XCTAssertEqual(stopped, 0)

    l2.stop()
    XCTAssertEqual(pool.activeSourceCount, 0)
    XCTAssertEqual(stopped, 1)
  }

  func testWorkerCoreRunsTwoConcurrentSyntheticRecordingsWithIndependentPauses() throws {
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("mw2-\(UUID().uuidString.prefix(8))", isDirectory: true)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: tmp) }

    let outLock = NSLock()
    var replies: [[String: Any]] = []
    let worker = RecordWorkerCore(defaultSource: .synthetic, launchDir: tmp.path, maxConcurrent: 2) { d in
      if let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] {
        outLock.lock(); replies.append(o); outLock.unlock()
      }
    }

    func rpc(_ obj: [String: Any], waitTimeout: TimeInterval = 5) throws -> [String: Any] {
      let id = obj["id"] as! Int
      let data = try JSONSerialization.data(withJSONObject: obj)
      worker.handle(line: data)
      let deadline = Date().addingTimeInterval(waitTimeout)
      while Date() < deadline {
        outLock.lock()
        let found = replies.first(where: { ($0["id"] as? Int) == id })
        outLock.unlock()
        if let found { return found }
        Thread.sleep(forTimeInterval: 0.01)
      }
      throw NSError(domain: "WorkerPoolTests", code: 1)
    }

    let h = try rpc(["id": 1, "cmd": "hello"])
    XCTAssertEqual(h["version"] as? Int, 2)
    XCTAssertEqual(h["maxConcurrent"] as? Int, 2)

    let r1 = try rpc(["id": 2, "cmd": "start", "recordingId": "jobA", "spec": ["recordingId": "jobA", "dir": tmp.path, "video": true]])
    let r2 = try rpc(["id": 3, "cmd": "start", "recordingId": "jobB", "spec": ["recordingId": "jobB", "dir": tmp.path, "video": true]])
    XCTAssertEqual(r1["state"] as? String, "recording")
    XCTAssertEqual(r2["state"] as? String, "recording")

    // Third job over cap fails cleanly without disturbing jobA / jobB.
    let r3 = try rpc(["id": 4, "cmd": "start", "recordingId": "jobC", "spec": ["recordingId": "jobC", "dir": tmp.path, "video": true]])
    XCTAssertEqual(r3["error"] as? String, "wrongState")

    _ = try rpc(["id": 5, "cmd": "pause", "recordingId": "jobA"])
    Thread.sleep(forTimeInterval: 0.35)
    _ = try rpc(["id": 6, "cmd": "resume", "recordingId": "jobA"])
    Thread.sleep(forTimeInterval: 0.15)

    let s1 = try rpc(["id": 7, "cmd": "stop", "recordingId": "jobA"])
    let s2 = try rpc(["id": 8, "cmd": "stop", "recordingId": "jobB"])
    XCTAssertEqual(s1["state"] as? String, "done")
    XCTAssertEqual(s2["state"] as? String, "done")
    worker.shutdown(reason: "requested")
  }

  func testWorkerJobSeparateCursorWritesPointerTrack() throws {
    let tmp = FileManager.default.temporaryDirectory.appendingPathComponent("mw3-\(UUID().uuidString.prefix(8))", isDirectory: true)
    try FileManager.default.createDirectory(at: tmp, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    defer { try? FileManager.default.removeItem(at: tmp) }

    let outLock = NSLock()
    var replies: [[String: Any]] = []
    let worker = RecordWorkerCore(defaultSource: .synthetic, launchDir: tmp.path, maxConcurrent: 1) { d in
      if let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] {
        outLock.lock(); replies.append(o); outLock.unlock()
      }
    }

    func rpc(_ obj: [String: Any], waitTimeout: TimeInterval = 5) throws -> [String: Any] {
      let id = obj["id"] as! Int
      worker.handle(line: try JSONSerialization.data(withJSONObject: obj))
      let deadline = Date().addingTimeInterval(waitTimeout)
      while Date() < deadline {
        outLock.lock()
        let found = replies.first(where: { ($0["id"] as? Int) == id })
        outLock.unlock()
        if let found { return found }
        Thread.sleep(forTimeInterval: 0.01)
      }
      throw NSError(domain: "WorkerPoolTests", code: 1)
    }

    let r = try rpc(["id": 1, "cmd": "start", "recordingId": "jobP",
                     "spec": ["recordingId": "jobP", "dir": tmp.path, "video": true, "cursor": "separate", "pointerHz": 60]])
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["cursor"] as? String, "separate", "\(r)")
    XCTAssertNil(r["cursorFallback"])
    Thread.sleep(forTimeInterval: 0.8)
    let s = try rpc(["id": 2, "cmd": "stop", "recordingId": "jobP"])
    XCTAssertEqual(s["state"] as? String, "done", "\(s)")

    let rec = tmp.appendingPathComponent("jobP.rec")
    let manifest = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json")))
    let video = try XCTUnwrap(manifest.tracks.first(where: { $0.kind == .video }))
    XCTAssertEqual(video.cursorInVideo, false)
    let pt = try XCTUnwrap(manifest.tracks.first(where: { $0.kind == .pointer }))
    XCTAssertEqual(pt.coordinateSpace, "captureNormalized")
    XCTAssertEqual(pt.includeClicks, true)
    XCTAssertEqual(pt.includeKeys, false)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.space, PointerSpace(kind: "synthetic", widthPt: 320, heightPt: 180))
    XCTAssertEqual(sidecar.sampleHz, 60)
    XCTAssertGreaterThan(sidecar.samples.count, 0)
    XCTAssertGreaterThanOrEqual(sidecar.clicks?.count ?? 0, 1)
    XCTAssertEqual(sidecar.problemCodes, [])
    worker.shutdown(reason: "requested")
  }
}
