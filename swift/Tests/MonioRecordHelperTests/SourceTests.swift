import XCTest
import AVFoundation
import CoreMedia
import CoreVideo
import MonioRecorder
import MonioRecordManifest
@testable import MonioRecordHelper

// R5 tests. Everything here is permission-free: SIMULATED sources (FakeSource feeding CMSampleBuffers made from
// CVPixelBuffer gradients) and an injected PermissionProbe. No ScreenCaptureKit stream is created.

final class PermissionRefusalTests: XCTestCase {
  func testScreenRecordingNotGrantedRefusesScreenStartAndStartsNothing() throws {
    var h = try Harness(source: .screen, probe: FakeProbe(screen: false, mic: .authorized)); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec())
    XCTAssertEqual(r["error"] as? String, "screenRecordingNotGranted", "\(r)")
    XCTAssertEqual(h.box.made, 0, "no source was created"); XCTAssertEqual(h.box.source.starts, 0)
    XCTAssertEqual(h.dirNames, [], "nothing written")
    XCTAssertEqual(h.core.currentState(), "idle")
  }

  func testScreenRecordingNotGrantedAlsoRefusesWindowAndSystemAudioOnly() throws {
    var h = try Harness(source: .window, probe: FakeProbe(screen: false, mic: .authorized)); defer { h.cleanup() }
    XCTAssertEqual(h.call("start", spec: h.spec(target: ["kind": "window", "id": 7]))["error"] as? String, "screenRecordingNotGranted")
    XCTAssertEqual(h.call("start", spec: h.spec(video: false, system: true, target: ["kind": "window", "id": 7]))["error"] as? String, "screenRecordingNotGranted")
    XCTAssertEqual(h.box.made, 0); XCTAssertEqual(h.dirNames, [])
  }

  func testMicrophoneNotGrantedInEveryNonAuthorizedStatus() throws {
    for st in [MicStatus.notDetermined, .denied, .restricted] {
      var h = try Harness(source: .screen, probe: FakeProbe(screen: true, mic: st)); defer { h.cleanup() }
      let r = h.call("start", spec: h.spec(mic: true))
      XCTAssertEqual(r["error"] as? String, "microphoneNotGranted", "\(st) \(r)")
      XCTAssertEqual(h.box.made, 0, "\(st)"); XCTAssertEqual(h.dirNames, [], "\(st)")
    }
  }

  func testMicOnlyNeedsOnlyTheMicrophoneGrantNotScreenRecording() throws {
    let box = FactoryBox()
    box.source.script = { sink in for i in 0..<10 { sink.mic(makeAudioSB(frames: 480, rate: 48_000, channels: 1, pts: hostNowNs())); _ = i; usleep(10_000) } }
    var h = try Harness(source: .screen, probe: FakeProbe(screen: false, mic: .authorized), box: box); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec(video: false, mic: true, target: nil))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertFalse(box.plans[0].needsScreenRecording)
    _ = h.call("stop")
  }

  func testSyntheticSourceNeverConsultsThePermissionProbe() throws {
    var h = try Harness(source: .synthetic, probe: FakeProbe(screen: false, mic: .denied)); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec(mic: false, target: nil))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(h.probe.calls.count, 0)
    _ = h.call("stop")
  }

  func testSpecErrorsComeBeforeAnyPermissionRead() throws {
    var h = try Harness(source: .screen, probe: FakeProbe(screen: false, mic: .denied)); defer { h.cleanup() }
    XCTAssertEqual(h.call("start", spec: h.spec(target: nil))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start", spec: h.spec(target: ["kind": "window", "id": 3]))["error"] as? String, "badRequest", "window target on a screen helper")
    XCTAssertEqual(h.call("start", spec: h.spec(target: ["kind": "display", "id": -1]))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start", spec: h.spec(target: ["kind": "display", "id": 1 << 40]))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start", spec: h.spec(target: ["kind": "tab", "id": 1]))["error"] as? String, "badRequest")
    XCTAssertEqual(h.call("start", spec: h.spec(extra: ["pixelScale": -2.0]))["error"] as? String, "badRequest")
    XCTAssertEqual(h.probe.calls.count, 0, "no permission state is read for a malformed start")
    XCTAssertEqual(h.dirNames, [])
  }

  func testNothingStartsWithoutAStartCommand() throws {
    var h = try Harness(source: .screen); defer { h.cleanup() }
    _ = h.call("state"); _ = h.call("pause"); _ = h.call("stop")
    XCTAssertEqual(h.box.made, 0); XCTAssertEqual(h.probe.calls.count, 0); XCTAssertEqual(h.dirNames, [])
    XCTAssertFalse(h.core.hasStarted)
    h.core.shutdown(reason: "hostExit")
    XCTAssertEqual(h.box.made, 0, "shutdown never starts anything")
  }

  func testHelperSourcesNeverCallARequestOrTccApi() throws {
    // Static guard: the names of the request-permission APIs must not appear in the helper's sources.
    let dir = URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
      .appendingPathComponent("Sources/MonioRecordHelper")
    let forbidden = ["CGRequest" + "ScreenCaptureAccess", "request" + "Access(", "tcc" + "util", "TCC" + ".db", "AXIsProcessTrustedWithOptions"]
    var scanned = 0
    for f in try FileManager.default.contentsOfDirectory(atPath: dir.path) where f.hasSuffix(".swift") {
      let text = try String(contentsOf: dir.appendingPathComponent(f), encoding: .utf8)
      scanned += 1
      for w in forbidden { XCTAssertFalse(text.contains(w), "\(f) mentions \(w)") }
    }
    XCTAssertGreaterThanOrEqual(scanned, 5)
  }

  func testSystemProbeReadsStatusWithoutPrompting() {
    // Read-only calls (CGPreflight, authorizationStatus); values depend on the machine, so only "returns" is asserted.
    let p = SystemPermissionProbe()
    _ = p.screenRecordingGranted(); _ = p.microphoneStatus()
  }
}

final class ScreenWindowSourceTests: XCTestCase {
  func testPlanReachesTheFactoryWithSpecFields() throws {
    let box = FactoryBox()
    box.source.script = { sink in let b = hostNowNs(); for i in 0..<6 { sink.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_000_000)); usleep(33_000) } }
    var h = try Harness(source: .window, box: box); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec(target: ["kind": "window", "id": 4242], extra: ["fps": 24, "pixelScale": 2, "showsCursor": false]))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    let p = box.plans[0]
    XCTAssertEqual(p.targetKind, .window); XCTAssertEqual(p.targetId, 4242)
    XCTAssertEqual(p.fps, 24); XCTAssertEqual(p.pixelScale, 2); XCTAssertFalse(p.showsCursor)
    _ = h.call("stop")
  }

  func testPlanDefaultsAndClamps() throws {
    let a = try RecordHelperCore.parsePlan(["target": ["kind": "display", "id": 9]], source: .screen, video: true, system: false, mic: false)
    XCTAssertEqual(a.fps, 30); XCTAssertEqual(a.pixelScale, 1); XCTAssertTrue(a.showsCursor)
    let b = try RecordHelperCore.parsePlan(["target": ["kind": "display", "id": 9], "fps": 500, "pixelScale": 100], source: .screen, video: true, system: false, mic: false)
    XCTAssertEqual(b.fps, 60); XCTAssertEqual(b.pixelScale, 4)
    XCTAssertEqual(SCKFrameSource.evenPixels(101.4, scale: 1), 100); XCTAssertEqual(SCKFrameSource.evenPixels(0, scale: 1), 2)
    XCTAssertEqual(SCKFrameSource.evenPixels(100_000, scale: 4), 8192)
  }

  func testScreenSourceRecordsPixelBuffersIntoReadableMp4() throws {
    try retryingWriterFlake("simulated screen 1.2 s") {
      let box = FactoryBox()
      box.source.script = { sink in let b = hostNowNs(); for i in 0..<36 { sink.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_333_333, width: 320, height: 180)); usleep(33_000) } }
      var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
      XCTAssertEqual(h.call("start", spec: h.spec())["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: 1.25)
      let r = h.call("stop")
      guard r["state"] as? String == "done" else { return false }
      let mp4 = h.dir.appendingPathComponent("rec00001.rec/video.mp4")
      let info = mediaInfo(mp4)
      XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 0)
      XCTAssertEqual(info.duration, 1.2, accuracy: 0.15)
      let m = try readManifest(h.dir.appendingPathComponent("rec00001.rec"))
      XCTAssertEqual(m.tracks.first?.width, 320); XCTAssertEqual(m.tracks.first?.height, 180)
      XCTAssertEqual(h.dirNames, ["rec00001.rec"])
      return true
    }
  }

  func testVideoPlusSystemAudioWritesTwoTracks() throws {
    try retryingWriterFlake("simulated video + system audio") {
      let box = FactoryBox()
      box.source.script = { sink in
        let b = hostNowNs()
        for i in 0..<30 {
          let t = b + UInt64(i) * 33_333_333
          sink.video(makeVideoFrame(i, pts: t))
          sink.systemAudio(makeAudioSB(frames: 1600, rate: 48_000, channels: 2, planar: true, pts: t))
          usleep(33_000)
        }
      }
      var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
      XCTAssertEqual(h.call("start", spec: h.spec(system: true))["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: 1.1)
      guard h.call("stop")["state"] as? String == "done" else { return false }
      let info = mediaInfo(h.dir.appendingPathComponent("rec00001.rec/video.mp4"))
      XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 1)
      XCTAssertTrue(box.plans[0].systemAudio)
      return true
    }
  }

  func testSourceStartFailureIsTypedAndLeavesNothing() throws {
    let box = FactoryBox()
    box.source.startError = HelperError(code: "targetNotFound", msg: "no window with id 99")
    var h = try Harness(source: .window, box: box); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec(target: ["kind": "window", "id": 99]))
    XCTAssertEqual(r["error"] as? String, "targetNotFound", "\(r)")
    XCTAssertEqual(h.dirNames, [], "the partial directory is removed")
    XCTAssertEqual(box.source.stops, 1)
  }

  func testNoFirstFrameFailsClosedAndSecondStartIsWrongState() throws {
    let box = FactoryBox()
    box.source.script = { sink in sink.ended("display disconnected") }   // ends before any frame
    var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec())
    XCTAssertEqual(r["error"] as? String, "sourceFailed", "\(r)")
    XCTAssertEqual(h.dirNames, [])
    XCTAssertEqual(h.call("start", spec: h.spec(id: "rec00002"))["error"] as? String, "wrongState")
    XCTAssertEqual(box.made, 1)
  }

  func testStreamEndedAfterFramesFinalizesCompleteWithReasonSourceEnded() throws {
    try retryingWriterFlake("simulated stream end") {
      let box = FactoryBox()
      box.source.script = { sink in
        let b = hostNowNs()
        for i in 0..<20 { sink.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_000_000)); usleep(33_000) }
        sink.ended("SCStreamError -3815 (display disconnected)")
      }
      var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
      XCTAssertEqual(h.call("start", spec: h.spec())["state"] as? String, "recording")
      guard let t = h.lines.terminal() else { XCTFail("no terminal event"); return true }
      guard t["state"] as? String == "done" else { return false }
      XCTAssertEqual(t["reason"] as? String, "sourceEnded")
      XCTAssertEqual(h.dirNames, ["rec00001.rec"], "kept as a complete recording, not deleted")
      let m = try readManifest(h.dir.appendingPathComponent("rec00001.rec"))
      XCTAssertEqual(m.completeness, .complete); XCTAssertEqual(m.reason, "sourceEnded")
      XCTAssertTrue(mediaInfo(h.dir.appendingPathComponent("rec00001.rec/video.mp4")).readable)
      XCTAssertEqual(h.call("stop")["state"] as? String, "done", "stop after the source ended is idempotent")
      return true
    }
  }

  func testLateFirstFrameIsMappedByCaptureTimestamp() throws {
    // The first frame reaches the helper 150 ms after it was captured (writer init and queueing); its successors arrive in a burst.
    // With the PTS mapping the timeline is 10 frames * 33 ms; stamped on arrival it would be ~50 ms.
    try retryingWriterFlake("late first frame") {
      let box = FactoryBox()
      box.source.script = { sink in
        let b = hostNowNs()
        usleep(150_000)
        for i in 0..<10 { sink.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_000_000)); usleep(3_000) }
      }
      var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
      XCTAssertEqual(h.call("start", spec: h.spec())["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: 0.3)
      guard h.call("stop")["state"] as? String == "done" else { return false }
      let m = try readManifest(h.dir.appendingPathComponent("rec00001.rec"))
      XCTAssertGreaterThan(m.durationSec, 0.3, "timeline follows capture timestamps, got \(m.durationSec)")
      XCTAssertEqual(m.durationSec, 9 * 0.033 + 1.0 / 30, accuracy: 0.03)
      return true
    }
  }
}

final class MicOnlyTests: XCTestCase {
  func testMicOnlyMovesToRecordingOnFirstAudioAndWritesMicM4a() throws {
    try retryingWriterFlake("simulated mic only") {
      let box = FactoryBox()
      box.source.script = { sink in paced(count: 60, intervalNs: 20_000_000, stop: { box.source.isStopped }) { _, due in sink.mic(makeAudioSB(frames: 960, rate: 48_000, channels: 1, pts: due)) } }
      var h = try Harness(source: .screen, box: box); defer { h.cleanup() }
      let r = h.call("start", spec: h.spec(video: false, mic: true, target: nil))
      XCTAssertEqual(r["state"] as? String, "recording", "the session leaves `starting` on the first audio: \(r)")
      Thread.sleep(forTimeInterval: 1.0)
      guard h.call("stop")["state"] as? String == "done" else { return false }
      let rec = h.dir.appendingPathComponent("rec00001.rec")
      XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: rec.path).sorted(), ["manifest.json", "mic.m4a"])
      let info = mediaInfo(rec.appendingPathComponent("mic.m4a"))
      XCTAssertTrue(info.readable); XCTAssertEqual(info.audio, 1)
      let m = try readManifest(rec)
      XCTAssertEqual(m.tracks.map(\.id), ["mic"])
      XCTAssertEqual(m.durationSec, info.duration, accuracy: 0.15)
      XCTAssertGreaterThan(m.durationSec, 0.8)
      return true
    }
  }

  func testSyntheticMicOnlyIsAcceptedNow() throws {
    var h = try Harness(source: .synthetic); defer { h.cleanup() }
    let r = h.call("start", spec: h.spec(video: false, mic: true, target: nil))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(h.call("stop")["state"] as? String, "done")
  }
}

final class IngestTests: XCTestCase {
  private func makeSession(now: @escaping @Sendable () -> UInt64 = { hostNowNs() }, system: Bool = false, mic: Bool = false) throws -> (RecordSession, URL) {
    let d = try makeRecDir()
    let s = RecordSession(directory: d, recordingId: "ing00001", options: RecordOptions(video: true, fps: 30, systemAudioSampleRate: system ? 48_000 : nil, micSampleRate: mic ? 48_000 : nil), now: now)
    try s.start()
    return (s, d)
  }

  func testStridePaddedBGRAFramesAreWrittenAndReadable() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let b = hostNowNs()
    var stride = 0
    for i in 0..<12 {
      let pb = makePixelBuffer(width: 100, height: 60, index: i, rowAlignment: 256)
      stride = CVPixelBufferGetBytesPerRow(pb)
      ing.video(makeVideoSB(pb, pts: ns(b + UInt64(i) * 33_000_000))); usleep(20_000)
    }
    XCTAssertGreaterThan(stride, 100 * 4, "the buffer really has row padding (\(stride) bytes per row)")
    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    XCTAssertEqual(ing.counters.videoOffered, 12)
    let info = mediaInfo(d.appendingPathComponent("ing00001.rec/video.mp4"))
    XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1)
    XCTAssertEqual(r.manifest?.tracks.first?.width, 100); XCTAssertEqual(r.manifest?.tracks.first?.height, 60)
  }

  func testNonBGRAFramesAreSkippedAndCountedNotCrashed() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let yuv = makePixelBuffer(width: 64, height: 64, index: 0, format: kCVPixelFormatType_420YpCbCr8BiPlanarVideoRange)
    ing.video(makeVideoSB(yuv, pts: ns(hostNowNs())))
    XCTAssertEqual(ing.counters.videoSkippedFormat, 1); XCTAssertEqual(ing.counters.videoOffered, 0)
    XCTAssertEqual(s.state, .starting, "a skipped frame is not a first sample")
    _ = s.stop()
  }

  func testFramesOfAnotherSizeAreDroppedAndCounted() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let b = hostNowNs()
    ing.video(makeVideoFrame(0, pts: b, width: 160, height: 90))
    ing.video(makeVideoFrame(1, pts: b + 33_000_000, width: 200, height: 120))   // window resized
    ing.video(makeVideoFrame(2, pts: b + 66_000_000, width: 160, height: 90))
    XCTAssertEqual(ing.counters.videoSkippedSize, 1); XCTAssertEqual(ing.counters.videoOffered, 2)
    _ = s.stop()
  }

  func testOddSizedFramesAreWritten() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let b = hostNowNs()
    for i in 0..<10 { ing.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_000_000, width: 101, height: 59)); usleep(15_000) }
    let r = s.stop()
    XCTAssertEqual(r.state, .done, "odd dimensions must not break the writer")
    XCTAssertEqual(r.manifest?.tracks.first?.width, 100); XCTAssertEqual(r.manifest?.tracks.first?.height, 58)
  }

  func testPauseIsGaplessUnderCaptureTimestamps() throws {
    try retryingWriterFlake("pause gapless") {
      let c0 = hostNowNs()
      let clk = AtomicNs(c0)
      let (s, d) = try makeSession(now: { clk.value }); defer { try? FileManager.default.removeItem(at: d) }
      let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
      for i in 0..<10 { ing.video(makeVideoFrame(i, pts: c0 + UInt64(i) * 33_000_000)); usleep(15_000) }
      clk.value = c0 + 330_000_000; s.pause()
      // frames captured while paused are not recorded
      for i in 0..<5 { ing.video(makeVideoFrame(50 + i, pts: c0 + 400_000_000 + UInt64(i) * 33_000_000)); usleep(5_000) }
      clk.value = c0 + 830_000_000; s.resume()
      for i in 0..<10 { ing.video(makeVideoFrame(10 + i, pts: c0 + 830_000_000 + UInt64(i) * 33_000_000)); usleep(15_000) }
      let r = s.stop()
      guard r.state == .done, let m = r.manifest else { return false }
      XCTAssertEqual(m.pausedSec, 0.5, accuracy: 0.01)
      XCTAssertEqual(m.durationSec, 20 * 0.033 + 0.0003 + 0.0, accuracy: 0.05, "20 frames, the 0.5 s pause removed: \(m.durationSec)")
      XCTAssertEqual(m.pauses.count, 1)
      XCTAssertEqual(m.tracks.first?.framesWritten, 20, "the 5 frames offered while paused were not written")
      return true
    }
  }

  func testBackpressureDropsAreCountedAndNeverBlock() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let b = hostNowNs()
    ing.video(makeVideoFrame(0, pts: b))
    s.movieWriter?.videoReadyOverride = { false }
    let t0 = Date()
    for i in 1..<30 { ing.video(makeVideoFrame(i, pts: b + UInt64(i) * 33_000_000)) }
    XCTAssertLessThan(Date().timeIntervalSince(t0), 2.0, "dropping never waits for the writer")
    XCTAssertEqual(s.droppedVideo, 29)
    _ = s.stop()
  }

  func testIdleFramesFromScreenCaptureKitAreNotWritten() throws {
    let (s, d) = try makeSession(); defer { try? FileManager.default.removeItem(at: d) }
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in })
    let sb = makeVideoFrame(0, pts: hostNowNs())
    let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: true)! as NSArray
    (arr[0] as! NSMutableDictionary)["SCStreamUpdateFrameStatus"] = 1   // SCFrameStatus.idle
    ing.video(sb)
    XCTAssertEqual(ing.counters.videoSkippedNotComplete, 1); XCTAssertEqual(ing.counters.videoOffered, 0)
    _ = s.stop()
  }

  func testEndedFiresOnce() {
    let n = CallCounter()
    let s = RecordSession(directory: URL(fileURLWithPath: "/nonexistent"), recordingId: "x")
    let ing = SampleIngest(session: s, video: true, systemAudio: false, mic: false, onEnded: { _ in n.bump() })
    ing.ended("a"); ing.ended("b")
    XCTAssertEqual(n.count, 1)
  }
}

final class TimestampMapperTests: XCTestCase {
  func testHostClockTimestampIsUsedAsIsNoMatterWhenItArrives() {
    let now = AtomicNs(5_000_000_000)
    let m = TimestampMapper(now: { now.value })
    now.value = 5_150_000_000                         // the frame arrives 150 ms late
    XCTAssertEqual(m.hostNs(pts: ns(5_000_000_000)), 5_000_000_000)
    now.value = 5_160_000_000
    XCTAssertEqual(m.hostNs(pts: ns(5_033_000_000)), 5_033_000_000)
  }

  func testForeignClockUsesOneSharedOffset() {
    let now = AtomicNs(1_000_000_000_000)
    let m = TimestampMapper(now: { now.value })
    let a = m.hostNs(pts: ns(2_000_000))              // zero-based clock
    XCTAssertEqual(a, 1_000_000_000_000)
    now.value += 777_000_000                          // arrival time must not matter any more
    XCTAssertEqual(m.hostNs(pts: ns(35_000_000)), 1_000_000_000_000 + 33_000_000)
  }

  func testInvalidTimestampFallsBackToArrivalTime() {
    let m = TimestampMapper(now: { 42 })
    XCTAssertEqual(m.hostNs(pts: .invalid), 42); XCTAssertEqual(m.hostNs(pts: .indefinite), 42)
  }
}

final class AudioConversionTests: XCTestCase {
  func testPlanarFloatStereoIsInterleaved() throws {
    let sb = makeAudioSB(frames: 4, rate: 48_000, channels: 2, planar: true, pts: 0, value: { c, i in Float(c + 1) * 0.1 * Float(i + 1) })
    let c = try XCTUnwrap(AudioConversion.chunk(from: sb, rate: 48_000, channels: 2))
    XCTAssertEqual(c.frameCount, 4)
    XCTAssertEqual(c.samples[0], 0.1, accuracy: 1e-6); XCTAssertEqual(c.samples[1], 0.2, accuracy: 1e-6)
    XCTAssertEqual(c.samples[6], 0.4, accuracy: 1e-6); XCTAssertEqual(c.samples[7], 0.8, accuracy: 1e-6)
  }

  func testInterleavedStereoToMonoAverages() throws {
    let sb = makeAudioSB(frames: 3, rate: 48_000, channels: 2, pts: 0, value: { c, _ in c == 0 ? 0.2 : 0.6 })
    let c = try XCTUnwrap(AudioConversion.chunk(from: sb, rate: 48_000, channels: 1))
    XCTAssertEqual(c.samples, [0.4, 0.4, 0.4].map { $0 as Float }.map { $0 }, accuracy: 1e-6)
  }

  func testInt16MonoToStereoDuplicates() throws {
    let sb = makeAudioSB(frames: 2, rate: 48_000, channels: 1, int16: true, pts: 0, value: { _, i in i == 0 ? 0.5 : -0.25 })
    let c = try XCTUnwrap(AudioConversion.chunk(from: sb, rate: 48_000, channels: 2))
    XCTAssertEqual(c.samples, [0.5, 0.5, -0.25, -0.25], accuracy: 1e-3)
  }

  func testWrongRateIsRejected() {
    XCTAssertNil(AudioConversion.chunk(from: makeAudioSB(frames: 4, rate: 44_100, channels: 2, pts: 0), rate: 48_000, channels: 2))
  }
}

func XCTAssertEqual(_ a: [Float], _ b: [Float], accuracy: Float, file: StaticString = #filePath, line: UInt = #line) {
  XCTAssertEqual(a.count, b.count, file: file, line: line)
  for (x, y) in zip(a, b) { XCTAssertEqual(x, y, accuracy: accuracy, file: file, line: line) }
}

/// OWNER-RUN ONLY: a real ScreenCaptureKit capture. Skipped unless MONIO_REAL_SCK=1 AND Screen Recording is already granted
/// (CGPreflightScreenCaptureAccess, read-only). `swift test` leaves MONIO_REAL_SCK unset, so nothing here runs by default.
final class RealCaptureTests: XCTestCase {
  func testRealMainDisplayThreeSeconds() throws {
    try XCTSkipUnless(ProcessInfo.processInfo.environment["MONIO_REAL_SCK"] == "1", "MONIO_REAL_SCK=1 not set (owner-run only)")
    try XCTSkipUnless(SystemPermissionProbe().screenRecordingGranted(), "Screen Recording is not granted to this process; this test never asks for it")
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let ls = Lines()
    let core = RecordHelperCore(source: .screen, launchDir: d.path, send: { ls.add($0) })
    let spec: [String: Any] = ["recordingId": "real0001", "dir": d.path, "video": true, "systemAudio": false, "mic": false,
                               "target": ["kind": "display", "id": Int(CGMainDisplayID())], "fps": 30]
    core.handle(line: try JSONSerialization.data(withJSONObject: ["id": 1, "cmd": "start", "spec": spec]))
    XCTAssertEqual(ls.reply(1)?["state"] as? String, "recording", "\(String(describing: ls.reply(1)))")
    Thread.sleep(forTimeInterval: 3)
    core.handle(line: try JSONSerialization.data(withJSONObject: ["id": 2, "cmd": "stop"]))
    XCTAssertEqual(ls.reply(2)?["state"] as? String, "done", "\(String(describing: ls.reply(2)))")
    let info = mediaInfo(d.appendingPathComponent("real0001.rec/video.mp4"))
    XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1)
    XCTAssertEqual(info.duration, 3.0, accuracy: 0.5)
  }

  private func locateFixtureWindowBinary() throws -> URL {
    let dir = Bundle(for: Self.self).bundleURL.deletingLastPathComponent()
    let sibling = dir.appendingPathComponent("monio-fixture-window")
    if FileManager.default.isExecutableFile(atPath: sibling.path) { return sibling }
    let envPath = ProcessInfo.processInfo.environment["MONIO_FIXTURE_WINDOW"]
    if let envPath, FileManager.default.isExecutableFile(atPath: envPath) {
      return URL(fileURLWithPath: envPath)
    }
    throw XCTSkip("monio-fixture-window not built beside test bundle")
  }

  private func launchTwoFixtureWindows(animate: Bool = false) throws -> (Process, UInt32, UInt32) {
    let bin = try locateFixtureWindowBinary()
    let p = Process()
    p.executableURL = bin
    if animate { p.arguments = ["--animate"] }
    let pipe = Pipe()
    p.standardOutput = pipe
    p.standardError = FileHandle.nullDevice
    try p.run()
    let deadline = Date().addingTimeInterval(5)
    var buf = Data()
    while Date() < deadline {
      let chunk = pipe.fileHandleForReading.availableData
      if !chunk.isEmpty { buf.append(chunk) }
      if let s = String(data: buf, encoding: .utf8), s.contains("\n") {
        var a: UInt32?
        var b: UInt32?
        for tok in s.split(whereSeparator: { $0.isWhitespace }) {
          if tok.hasPrefix("A="), let v = UInt32(tok.dropFirst(2)) { a = v }
          if tok.hasPrefix("B="), let v = UInt32(tok.dropFirst(2)) { b = v }
        }
        if let a, let b {
          Thread.sleep(forTimeInterval: 0.2)
          return (p, a, b)
        }
      }
      usleep(20_000)
    }
    p.terminate()
    XCTFail("timed out reading A=/B= window IDs from monio-fixture-window")
    throw NSError(domain: "RealCaptureTests", code: 1)
  }

  private func waitReply(_ ls: Lines, id: Int, timeout: TimeInterval = 10) -> [String: Any]? {
    let deadline = Date().addingTimeInterval(timeout)
    while Date() < deadline {
      if let r = ls.reply(id) { return r }
      usleep(10_000)
    }
    return ls.reply(id)
  }

  func testRealDualWindowConcurrentWorkerRecordingsWithDistinctPauses() throws {
    try XCTSkipUnless(ProcessInfo.processInfo.environment["MONIO_REAL_SCK"] == "1", "MONIO_REAL_SCK=1 not set (owner-run only)")
    try XCTSkipUnless(SystemPermissionProbe().screenRecordingGranted(), "Screen Recording is not granted to this process; this test never asks for it")
    guard let helperExe = helperURL() else { throw XCTSkip("monio-record-helper not built next to the tests") }

    let (fixtureProc, winA, winB) = try launchTwoFixtureWindows(animate: true)
    defer { fixtureProc.terminate(); fixtureProc.waitUntilExit() }

    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let ls = Lines()
    let workerProc = Process()
    workerProc.executableURL = helperExe
    workerProc.arguments = ["--worker-v2", "--recordings-dir", d.path, "--source", "window"]
    let inPipe = Pipe(), outPipe = Pipe()
    workerProc.standardInput = inPipe
    workerProc.standardOutput = outPipe
    try workerProc.run()
    defer {
      try? inPipe.fileHandleForWriting.close()
      workerProc.waitUntilExit()
    }
    let outHandle = outPipe.fileHandleForReading
    Thread.detachNewThread {
      var buf = Data()
      while true {
        let chunk = outHandle.availableData
        if chunk.isEmpty { break }
        buf.append(chunk)
        while let nl = buf.firstIndex(of: 0x0A) {
          let line = Data(buf[..<nl])
          buf.removeSubrange(...nl)
          if !line.isEmpty { ls.add(line) }
        }
      }
    }

    func send(_ obj: [String: Any]) throws {
      var d = try JSONSerialization.data(withJSONObject: obj)
      d.append(0x0A)
      try inPipe.fileHandleForWriting.write(contentsOf: d)
    }

    try send(["id": 0, "cmd": "hello"])
    XCTAssertEqual(waitReply(ls, id: 0)?["version"] as? Int, 2)

    try send([
      "id": 1, "cmd": "start",
      "spec": ["recordingId": "winA", "dir": d.path, "source": "window", "video": true, "systemAudio": false, "mic": false,
               "target": ["kind": "window", "id": Int(winA)], "fps": 30],
    ])
    try send([
      "id": 2, "cmd": "start",
      "spec": ["recordingId": "winB", "dir": d.path, "source": "window", "video": true, "systemAudio": false, "mic": false,
               "target": ["kind": "window", "id": Int(winB)], "fps": 30],
    ])
    let r1 = waitReply(ls, id: 1)
    let r2 = waitReply(ls, id: 2)
    XCTAssertEqual(r1?["state"] as? String, "recording", "\(String(describing: r1))")
    XCTAssertEqual(r2?["state"] as? String, "recording", "\(String(describing: r2))")

    try send(["id": 9, "cmd": "pool.stats"])
    XCTAssertEqual(waitReply(ls, id: 9)?["activeSources"] as? Int, 2, "both real SCK window streams must run concurrently")

    Thread.sleep(forTimeInterval: 0.4)
    // Pause winA ~1.0s while winB stays active; pause winB ~0.25s independently.
    try send(["id": 3, "cmd": "pause", "recordingId": "winA"])
    XCTAssertEqual(waitReply(ls, id: 3)?["state"] as? String, "paused")
    Thread.sleep(forTimeInterval: 1.0)
    try send(["id": 4, "cmd": "resume", "recordingId": "winA"])
    XCTAssertEqual(waitReply(ls, id: 4)?["state"] as? String, "recording")

    try send(["id": 5, "cmd": "pause", "recordingId": "winB"])
    XCTAssertEqual(waitReply(ls, id: 5)?["state"] as? String, "paused")
    Thread.sleep(forTimeInterval: 0.25)
    try send(["id": 6, "cmd": "resume", "recordingId": "winB"])
    XCTAssertEqual(waitReply(ls, id: 6)?["state"] as? String, "recording")

    Thread.sleep(forTimeInterval: 0.3)

    try send(["id": 7, "cmd": "stop", "recordingId": "winA"])
    try send(["id": 8, "cmd": "stop", "recordingId": "winB"])
    let sA = waitReply(ls, id: 7, timeout: 15)
    let sB = waitReply(ls, id: 8, timeout: 15)
    XCTAssertEqual(sA?["state"] as? String, "done", "\(String(describing: sA))")
    XCTAssertEqual(sB?["state"] as? String, "done", "\(String(describing: sB))")

    let infoA = mediaInfo(d.appendingPathComponent("winA.rec/video.mp4"))
    let infoB = mediaInfo(d.appendingPathComponent("winB.rec/video.mp4"))
    XCTAssertTrue(infoA.readable); XCTAssertEqual(infoA.video, 1)
    XCTAssertTrue(infoB.readable); XCTAssertEqual(infoB.video, 1)
    XCTAssertGreaterThan(infoA.duration, 0)
    XCTAssertGreaterThan(infoB.duration, 0)

    let mA = try ManifestCodec.decode(Data(contentsOf: d.appendingPathComponent("winA.rec/manifest.json")))
    let mB = try ManifestCodec.decode(Data(contentsOf: d.appendingPathComponent("winB.rec/manifest.json")))
    XCTAssertGreaterThan(mA.pausedSec, mB.pausedSec + 0.35)

    try send(["id": 10, "cmd": "pool.stats"])
    XCTAssertEqual(waitReply(ls, id: 10)?["activeSources"] as? Int, 0)

    if FileManager.default.isExecutableFile(atPath: "/opt/homebrew/bin/ffprobe") {
      for sub in ["winA.rec/video.mp4", "winB.rec/video.mp4"] {
        let p = Process()
        p.executableURL = URL(fileURLWithPath: "/opt/homebrew/bin/ffprobe")
        p.arguments = ["-v", "error", "-show_entries", "stream=codec_name,width,height", "-of", "json", d.appendingPathComponent(sub).path]
        let out = Pipe()
        p.standardOutput = out
        try p.run()
        p.waitUntilExit()
        XCTAssertEqual(p.terminationStatus, 0, "ffprobe failed for \(sub)")
        let txt = String(data: out.fileHandleForReading.readDataToEndOfFile(), encoding: .utf8) ?? ""
        XCTAssertTrue(txt.contains("h264"), "expected h264 stream in \(sub): \(txt)")
      }
    }
  }

  func testRealDisplayExcludeWindowModeAndClockSanity() throws {
    try XCTSkipUnless(ProcessInfo.processInfo.environment["MONIO_REAL_SCK"] == "1", "MONIO_REAL_SCK=1 not set (owner-run only)")
    try XCTSkipUnless(SystemPermissionProbe().screenRecordingGranted(), "Screen Recording is not granted to this process; this test never asks for it")

    let (fixtureProc, winA, _) = try launchTwoFixtureWindows()
    defer { fixtureProc.terminate(); fixtureProc.waitUntilExit() }

    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let ls = Lines()
    let core = RecordHelperCore(source: .screen, launchDir: d.path, send: { ls.add($0) })
    let spec: [String: Any] = [
      "recordingId": "excl0001", "dir": d.path, "video": true, "systemAudio": false, "mic": false,
      "target": ["kind": "display", "id": Int(CGMainDisplayID())], "fps": 30,
      "excludedWindowIds": [Int(winA)], "annotationMode": "exclude",
    ]
    core.handle(line: try JSONSerialization.data(withJSONObject: ["id": 1, "cmd": "start", "spec": spec]))
    XCTAssertEqual(ls.reply(1)?["state"] as? String, "recording", "\(String(describing: ls.reply(1)))")
    Thread.sleep(forTimeInterval: 1.0)
    core.handle(line: try JSONSerialization.data(withJSONObject: ["id": 2, "cmd": "stop"]))
    XCTAssertEqual(ls.reply(2)?["state"] as? String, "done", "\(String(describing: ls.reply(2)))")
    let info = mediaInfo(d.appendingPathComponent("excl0001.rec/video.mp4"))
    XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1)
    XCTAssertGreaterThan(info.duration, 0.5)
  }
}

// MARK: cursor mode (embedded / separate / both) and pointer track

private final class ClickingProbe: PointerProbe, @unchecked Sendable {
  private let lock = NSLock()
  private var px = 160.0, py = 90.0
  private var clickHost: UInt64?
  func move(to x: Double, _ y: Double) { lock.lock(); px = x; py = y; lock.unlock() }
  func click(at hostNs: UInt64) { lock.lock(); clickHost = hostNs; lock.unlock() }
  func read() -> PointerReading? {
    lock.lock(); let x = px, y = py, c = clickHost; lock.unlock()
    let now = hostNowNs()
    let age: Double? = c.flatMap { $0 <= now ? Double(now - $0) / 1e9 : nil }
    return PointerReading(x: x, y: y, leftDown: false, leftDownAgeSec: age)
  }
}

final class CursorModeTests: XCTestCase {
  private func makeCore(source: HelperSource = .screen, box: FactoryBox = FactoryBox(),
                        probe: FakeProbe = FakeProbe(screen: true, mic: .authorized),
                        pointerFactory: @escaping PointerProbeFactory)
    throws -> (core: RecordHelperCore, lines: Lines, dir: URL, box: FactoryBox) {
    let dir = try makeRecDir()
    let ls = Lines()
    let core = RecordHelperCore(source: source, launchDir: dir.path, probe: probe, factory: box.factory,
                                pointerFactory: pointerFactory, send: { ls.add($0) })
    return (core, ls, dir, box)
  }

  @discardableResult
  private func call(_ core: RecordHelperCore, _ ls: Lines, id: Int, _ cmd: String, spec: [String: Any]? = nil) -> [String: Any] {
    var o: [String: Any] = ["id": id, "cmd": cmd]
    if let spec { o["spec"] = spec }
    core.handle(line: try! JSONSerialization.data(withJSONObject: o))
    return ls.reply(id) ?? ["error": "noReply"]
  }

  private func spec(_ dir: URL, id: String = "rec00001", video: Bool = true, extra: [String: Any] = [:]) -> [String: Any] {
    var s: [String: Any] = ["recordingId": id, "dir": dir.path, "video": video, "systemAudio": false, "mic": false,
                            "target": ["kind": "display", "id": 1]]
    for (k, v) in extra { s[k] = v }
    return s
  }

  private func scriptFrames(_ box: FactoryBox, count: Int = 90) {
    box.source.script = { sink in
      paced(count: count, intervalNs: 33_000_000, stop: { box.source.isStopped }) { i, due in
        sink.video(makeVideoFrame(i, pts: due, width: 160, height: 90))
      }
    }
  }

  func testParsePlanCursorModes() throws {
    func plan(_ extra: [String: Any] = [:], video: Bool = true) throws -> SourcePlan {
      var spec: [String: Any] = ["target": ["kind": "display", "id": 9]]
      for (k, v) in extra { spec[k] = v }
      return try RecordHelperCore.parsePlan(spec, source: .screen, video: video, system: false, mic: false)
    }
    let def = try plan()
    XCTAssertEqual(def.cursorMode, .embedded)
    XCTAssertTrue(def.showsCursor)
    XCTAssertFalse(def.wantsPointerTrack)
    XCTAssertEqual(def.pointerHz, 120)

    let sep = try plan(["cursor": "separate"])
    XCTAssertEqual(sep.cursorMode, .separate)
    XCTAssertFalse(sep.showsCursor)
    XCTAssertTrue(sep.wantsPointerTrack)

    let both = try plan(["cursor": "both"])
    XCTAssertEqual(both.cursorMode, .both)
    XCTAssertTrue(both.showsCursor)
    XCTAssertTrue(both.wantsPointerTrack)

    let emb = try plan(["cursor": "embedded"])
    XCTAssertEqual(emb.cursorMode, .embedded)
    XCTAssertTrue(emb.showsCursor)
    XCTAssertFalse(emb.wantsPointerTrack)

    let legacy = try plan(["showsCursor": false])
    XCTAssertEqual(legacy.cursorMode, .embedded)
    XCTAssertFalse(legacy.showsCursor)
    XCTAssertFalse(legacy.wantsPointerTrack)

    XCTAssertEqual(try plan(["cursor": "separate", "pointerHz": 5]).pointerHz, 30)
    XCTAssertEqual(try plan(["cursor": "separate", "pointerHz": 500]).pointerHz, 125)
    XCTAssertEqual(try plan(["cursor": "separate", "pointerHz": 60]).pointerHz, 60)

    XCTAssertNoThrow(try plan(["cursor": "embedded"], video: false), "embedded audio-only is allowed")
    XCTAssertNoThrow(try plan(video: false), "default embedded audio-only is allowed")
    for spec in [["cursor": "separate"], ["cursor": "both"]] {
      XCTAssertThrowsError(try plan(spec, video: false)) { e in
        XCTAssertEqual((e as? HelperError)?.code, "badRequest")
      }
    }
    XCTAssertThrowsError(try plan(["cursor": "hidden"])) { e in
      XCTAssertEqual((e as? HelperError)?.code, "badRequest")
      XCTAssertEqual((e as? HelperError)?.msg, "cursor must be embedded, separate, or both")
    }
    XCTAssertThrowsError(try plan(["cursor": 3])) { e in
      XCTAssertEqual((e as? HelperError)?.code, "badRequest")
      XCTAssertEqual((e as? HelperError)?.msg, "cursor must be embedded, separate, or both")
    }
    for cursor in ["embedded", "separate", "both"] {
      XCTAssertThrowsError(try plan(["cursor": cursor, "showsCursor": true])) { e in
        XCTAssertEqual((e as? HelperError)?.code, "badRequest", "cursor together with showsCursor (\(cursor))")
      }
    }
  }

  func testSeparateCursorStartsStreamWithoutCursorAndWritesPointerTrack() throws {
    let box = FactoryBox(); scriptFrames(box)
    let probe = ClickingProbe()
    let geometry = FakeGeometryProbe(CGRect(x: 0, y: 0, width: 320, height: 180))
    let kind = FakeKindProbe("iBeam")
    let made = CallCounter()
    let factory: PointerProbeFactory = { _, _ in
      made.bump()
      return PointerProbes(pointer: probe, geometry: geometry, kind: kind)
    }
    let h = try makeCore(box: box, pointerFactory: factory); defer { try? FileManager.default.removeItem(at: h.dir) }
    let r = call(h.core, h.lines, id: 1, "start", spec: spec(h.dir, extra: ["cursor": "separate", "pointerHz": 60]))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["cursor"] as? String, "separate", "\(r)")
    XCTAssertNil(r["cursorFallback"])
    XCTAssertEqual(made.count, 1)
    XCTAssertEqual(box.plans[0].cursorMode, .separate)
    XCTAssertFalse(box.plans[0].showsCursor, "the stream is configured without the embedded cursor")
    XCTAssertEqual(box.plans[0].pointerHz, 60)

    Thread.sleep(forTimeInterval: 0.4)
    probe.click(at: hostNowNs())
    Thread.sleep(forTimeInterval: 0.1)
    probe.move(to: 240, 90)
    Thread.sleep(forTimeInterval: 0.25)
    let stopped = call(h.core, h.lines, id: 2, "stop")
    XCTAssertEqual(stopped["state"] as? String, "done", "\(stopped)")

    let rec = h.dir.appendingPathComponent("rec00001.rec")
    let m = try readManifest(rec)
    let video = try XCTUnwrap(m.tracks.first(where: { $0.kind == .video }))
    XCTAssertEqual(video.cursorInVideo, false)
    let pt = try XCTUnwrap(m.tracks.first(where: { $0.kind == .pointer }))
    XCTAssertEqual(pt.coordinateSpace, PointerTrackSidecar.normalizedSpace)
    XCTAssertEqual(pt.includeClicks, true)
    XCTAssertEqual(pt.includeKeys, false)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.coordinateSpace, "captureNormalized")
    XCTAssertEqual(sidecar.space, PointerSpace(kind: "display", widthPt: 320, heightPt: 180))
    XCTAssertEqual(sidecar.sampleHz, 60)
    XCTAssertEqual(sidecar.clicks?.count, 1)
    let click = try XCTUnwrap(sidecar.clicks?.first)
    XCTAssertEqual(click.x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(click.y, 0.5, accuracy: 1e-9)
    XCTAssertEqual(click.button, "left")
    XCTAssertGreaterThan(sidecar.samples.count, 2)
    XCTAssertEqual(sidecar.samples.first?.kind, "iBeam")
    XCTAssertEqual(sidecar.samples.last?.x, 0.75)
    XCTAssertEqual(sidecar.problemCodes, [])
  }

  func testBothModeKeepsCursorAndWritesPointerTrack() throws {
    let box = FactoryBox(); scriptFrames(box, count: 45)
    let pointer = FakePointerProbe(PointerReading(x: 160, y: 90, leftDown: false, leftDownAgeSec: nil))
    let geometry = FakeGeometryProbe(CGRect(x: 0, y: 0, width: 320, height: 180))
    let kind = FakeKindProbe(nil)
    let factory: PointerProbeFactory = { _, _ in PointerProbes(pointer: pointer, geometry: geometry, kind: kind) }
    let h = try makeCore(box: box, pointerFactory: factory); defer { try? FileManager.default.removeItem(at: h.dir) }
    let r = call(h.core, h.lines, id: 1, "start", spec: spec(h.dir, extra: ["cursor": "both"]))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["cursor"] as? String, "both", "\(r)")
    XCTAssertNil(r["cursorFallback"])
    XCTAssertEqual(box.plans[0].cursorMode, .both)
    XCTAssertTrue(box.plans[0].showsCursor, "the embedded cursor stays in the stream")
    Thread.sleep(forTimeInterval: 0.45)
    XCTAssertEqual(call(h.core, h.lines, id: 2, "stop")["state"] as? String, "done")

    let rec = h.dir.appendingPathComponent("rec00001.rec")
    let m = try readManifest(rec)
    let video = try XCTUnwrap(m.tracks.first(where: { $0.kind == .video }))
    XCTAssertEqual(video.cursorInVideo, true)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.coordinateSpace, "captureNormalized")
    XCTAssertEqual(sidecar.space, PointerSpace(kind: "display", widthPt: 320, heightPt: 180))
    XCTAssertEqual(sidecar.sampleHz, 120)
    XCTAssertEqual(sidecar.samples.first?.x ?? -1, 0.5, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples.first?.y ?? -1, 0.5, accuracy: 1e-9)
    XCTAssertEqual(sidecar.problemCodes, [])
  }

  func testPointerUnavailableFallsBackToEmbedded() throws {
    var p = SourcePlan(targetKind: .display, targetId: 1, video: true, systemAudio: false, mic: false,
                       fps: 30, pixelScale: 1, showsCursor: false, cursorMode: .separate)
    let nilReading = RecordHelperCore.resolveCursor(&p, source: .screen, factory: { _, _ in
      PointerProbes(pointer: FakePointerProbe(nil), geometry: FakeGeometryProbe(CGRect(x: 0, y: 0, width: 10, height: 10)), kind: FakeKindProbe(nil))
    })
    XCTAssertNil(nilReading.probes)
    XCTAssertNil(nilReading.space)
    XCTAssertEqual(nilReading.fallback, "pointerUnavailable")
    XCTAssertEqual(p.cursorMode, .embedded)
    XCTAssertTrue(p.showsCursor)

    // Factory failure: the stream is configured with the cursor embedded (no track was written).
    let box = FactoryBox(); scriptFrames(box, count: 30)
    let h = try makeCore(box: box, pointerFactory: { _, _ in nil }); defer { try? FileManager.default.removeItem(at: h.dir) }
    let r = call(h.core, h.lines, id: 1, "start", spec: spec(h.dir, extra: ["cursor": "separate"]))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["cursor"] as? String, "embedded", "\(r)")
    XCTAssertEqual(r["cursorFallback"] as? String, "pointerUnavailable", "\(r)")
    XCTAssertEqual(box.plans[0].cursorMode, .embedded)
    XCTAssertTrue(box.plans[0].showsCursor)
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(call(h.core, h.lines, id: 2, "stop")["state"] as? String, "done")
    let rec = h.dir.appendingPathComponent("rec00001.rec")
    let m = try readManifest(rec)
    XCTAssertNil(try XCTUnwrap(m.tracks.first(where: { $0.kind == .video })).cursorInVideo)
    XCTAssertNil(m.tracks.first(where: { $0.kind == .pointer }))
    XCTAssertFalse(FileManager.default.fileExists(atPath: rec.appendingPathComponent("pointer.json").path))

    // Geometry unavailable: same fallback before the stream is configured.
    let box2 = FactoryBox(); scriptFrames(box2, count: 30)
    let pointer = FakePointerProbe(PointerReading(x: 160, y: 90, leftDown: false, leftDownAgeSec: nil))
    let geometry = FakeGeometryProbe(nil)
    let kind = FakeKindProbe(nil)
    let h2 = try makeCore(box: box2, pointerFactory: { _, _ in PointerProbes(pointer: pointer, geometry: geometry, kind: kind) })
    defer { try? FileManager.default.removeItem(at: h2.dir) }
    let r2 = call(h2.core, h2.lines, id: 1, "start", spec: spec(h2.dir, id: "rec00002", extra: ["cursor": "both"]))
    XCTAssertEqual(r2["state"] as? String, "recording", "\(r2)")
    XCTAssertEqual(r2["cursor"] as? String, "embedded", "\(r2)")
    XCTAssertEqual(r2["cursorFallback"] as? String, "pointerUnavailable", "\(r2)")
    XCTAssertEqual(box2.plans[0].cursorMode, .embedded)
    XCTAssertTrue(box2.plans[0].showsCursor)
    XCTAssertEqual(call(h2.core, h2.lines, id: 2, "stop")["state"] as? String, "done")
  }

  func testEmbeddedDefaultIsUnchanged() throws {
    let box = FactoryBox(); scriptFrames(box, count: 30)
    let h = try makeCore(box: box, pointerFactory: { _, _ in
      XCTFail("embedded must not touch the pointer probes")
      return nil
    }); defer { try? FileManager.default.removeItem(at: h.dir) }
    let r = call(h.core, h.lines, id: 1, "start", spec: spec(h.dir))
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["cursor"] as? String, "embedded", "\(r)")
    XCTAssertNil(r["cursorFallback"])
    XCTAssertEqual(box.plans[0].cursorMode, .embedded)
    XCTAssertTrue(box.plans[0].showsCursor)
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertEqual(call(h.core, h.lines, id: 2, "stop")["state"] as? String, "done")

    let rec = h.dir.appendingPathComponent("rec00001.rec")
    let m = try readManifest(rec)
    XCTAssertNil(try XCTUnwrap(m.tracks.first(where: { $0.kind == .video })).cursorInVideo)
    XCTAssertNil(m.tracks.first(where: { $0.kind == .pointer }))
    let names = try FileManager.default.contentsOfDirectory(atPath: rec.path).sorted()
    XCTAssertEqual(names, ["manifest.json", "video.mp4"])
    let raw = try String(contentsOf: rec.appendingPathComponent("manifest.json"), encoding: .utf8)
    XCTAssertFalse(raw.contains("cursorInVideo"), "embedded recordings keep today's manifest")
  }
}
