import XCTest
@testable import MonioRecorder
import MonioRecordManifest

final class SessionTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  private func make(id: String = "rec1", options: RecordOptions = RecordOptions(systemAudioSampleRate: 48_000)) -> (RecordSession, FakeNow) {
    let now = FakeNow()
    return (RecordSession(directory: dir, recordingId: id, options: options, now: { now.value }), now)
  }

  func testPauseGivesRecordedTimeNotWallTime() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 1.0, system: 48_000)
    s.pause()
    now.advance(sec: 0.5)
    s.resume()
    drive(s, now: now, seconds: 1.0, system: 48_000, startIndex: 30)
    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let rec = try XCTUnwrap(r.recURL)
    let info = assetInfo(rec.appendingPathComponent("video.mp4"))
    XCTAssertEqual(info.duration, 2.0, accuracy: 0.15, "recorded time, not the 2.5 s of wall time")
    XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 1)
    let m = try XCTUnwrap(r.manifest)
    XCTAssertEqual(m.pausedSec, 0.5, accuracy: 0.01)
    XCTAssertEqual(m.pauses.count, 1)
    XCTAssertEqual(m.segments.count, 2)
  }

  func testAudioIsSkippedWhilePaused() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.5, system: 48_000)
    s.pause()
    XCTAssertFalse(s.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 99))))
    XCTAssertFalse(s.appendSystemAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 1600, startFrame: 0)))
    XCTAssertEqual(s.state, .paused)
    s.resume()
    _ = s.stop()
  }

  func testAtomicFinalizeLeavesNoRecUntilFinish() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.5)
    XCTAssertTrue(FileManager.default.fileExists(atPath: s.partialURL.path))
    XCTAssertFalse(FileManager.default.fileExists(atPath: s.recURL.path), "no .rec while recording")
    XCTAssertFalse(FileManager.default.fileExists(atPath: s.partialURL.appendingPathComponent("manifest.json").path), "manifest is written last")
    let r = s.stop()
    XCTAssertEqual(r.recURL, s.recURL)
    XCTAssertTrue(FileManager.default.fileExists(atPath: s.recURL.path))
    XCTAssertFalse(FileManager.default.fileExists(atPath: s.partialURL.path), "partial dir is gone after finalize")
    XCTAssertTrue(FileManager.default.fileExists(atPath: s.recURL.appendingPathComponent("manifest.json").path))
    XCTAssertFalse(FileManager.default.fileExists(atPath: s.recURL.appendingPathComponent("manifest.json.tmp").path))
  }

  func testManifestInRecMatchesAndIsComplete() throws {
    let (s, now) = make(options: RecordOptions(systemAudioSampleRate: 48_000, micSampleRate: 48_000))
    try s.start()
    drive(s, now: now, seconds: 1.0, system: 48_000, mic: 48_000)
    let r = s.stop()
    let data = try Data(contentsOf: try XCTUnwrap(r.recURL).appendingPathComponent("manifest.json"))
    let m = try ManifestCodec.decode(data)
    XCTAssertEqual(m, r.manifest)
    XCTAssertTrue(m.isComplete)
    XCTAssertEqual(m.tracks.map(\.id), ["video", "system-audio", "mic"])
    XCTAssertEqual(m.tracks[1].trackIndex, 1)
    XCTAssertEqual(m.tracks[2].file, "mic.m4a")
    XCTAssertEqual(m.durationSec, 1.0, accuracy: 0.1)
    XCTAssertEqual(assetInfo(r.recURL!.appendingPathComponent("mic.m4a")).audio, 1)
  }

  func testStopTwiceIsNoOp() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.5)
    let a = s.stop()
    let seq = s.eventSeq
    let b = s.stop()
    XCTAssertEqual(a.state, .done)
    XCTAssertEqual(b.recURL, a.recURL)
    XCTAssertEqual(s.eventSeq, seq, "a repeated stop adds no event")
    XCTAssertEqual(s.state, .done)
  }

  func testStateMachineEventsAreOrderedAndMonotonic() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.3)
    s.pause(); s.resume()
    _ = s.stop(reason: "maxDuration")
    XCTAssertEqual(s.events.map(\.state), [.starting, .recording, .paused, .recording, .finalizing, .done])
    XCTAssertEqual(s.events.map(\.seq), [1, 2, 3, 4, 5, 6])
    XCTAssertEqual(s.events[4].reason, "maxDuration")
  }

  func testEmptyRecordingFailsCleanlyWithNoFileLeft() throws {
    let (s, _) = make()
    try s.start()
    XCTAssertEqual(s.state, .starting)
    let r = s.stop()
    XCTAssertEqual(r.state, .failed)
    XCTAssertNil(r.recURL)
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: dir.path), [], "no .partial and no .rec left behind")
    XCTAssertEqual(s.state, .failed)
  }

  func testWrongStateTransitionsAreRejected() throws {
    let (s, _) = make()
    s.pause(); s.resume()
    XCTAssertEqual(s.state, .idle)
    XCTAssertEqual(s.stop().state, .idle)
    try s.start()
    XCTAssertThrowsError(try s.start()) { XCTAssertEqual($0 as? RecordSessionError, .wrongState(.starting)) }
    _ = s.stop()
  }

  func testFirstFrameMovesStartingToRecording() throws {
    let (s, now) = make()
    try s.start()
    XCTAssertEqual(s.state, .starting)
    drive(s, now: now, seconds: 0.1)
    XCTAssertEqual(s.state, .recording)
    _ = s.stop()
  }

  func testAudioOnlySessionWritesM4aFiles() throws {
    let (s, now) = make(options: RecordOptions(video: false, systemAudioSampleRate: 48_000, micSampleRate: 48_000))
    try s.start()
    drive(s, now: now, seconds: 1.0, system: 48_000, mic: 48_000, video: false)
    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let rec = try XCTUnwrap(r.recURL)
    XCTAssertEqual(assetInfo(rec.appendingPathComponent("system-audio.m4a")).duration, 1.0, accuracy: 0.15)
    XCTAssertEqual(assetInfo(rec.appendingPathComponent("mic.m4a")).duration, 1.0, accuracy: 0.15)
    XCTAssertFalse(FileManager.default.fileExists(atPath: rec.appendingPathComponent("video.mp4").path))
  }

  func testExistingRecIsNeverOverwritten() throws {
    let (s, now) = make()
    try FileManager.default.createDirectory(at: s.recURL, withIntermediateDirectories: true)
    try s.start()
    drive(s, now: now, seconds: 0.3)
    let r = s.stop()
    XCTAssertEqual(r.state, .failed)
    XCTAssertTrue(FileManager.default.fileExists(atPath: s.partialURL.path), "the footage is kept in .partial")
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: s.recURL.path), [])
  }

  func testDropCountsReachTheManifest() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.3)
    let ready = ManagedFlag(false)
    s.movieWriter?.videoReadyOverride = { ready.value }
    drive(s, now: now, seconds: 0.2, startIndex: 100)
    ready.value = true
    let r = s.stop()
    let m = try XCTUnwrap(r.manifest)
    XCTAssertEqual(m.droppedFrames, 6)
    XCTAssertEqual(m.tracks[0].framesDropped, 6)
    XCTAssertEqual(s.droppedVideo, 6)
  }

  func testPointerTrackIsOffByDefault() throws {
    let (s, now) = make()
    try s.start()
    drive(s, now: now, seconds: 0.3, system: 48_000)
    XCTAssertFalse(s.appendPointer(x: 10, y: 20, event: .move))
    let r = s.stop()
    let rec = try XCTUnwrap(r.recURL)
    XCTAssertFalse(FileManager.default.fileExists(atPath: rec.appendingPathComponent("pointer.json").path))
    XCTAssertFalse(r.manifest?.tracks.contains(where: { $0.kind == .pointer }) ?? true)
  }

  func testOptInPointerTrackWritesSidecarAndRespectsPause() throws {
    let opts = RecordOptions(
      systemAudioSampleRate: 48_000,
      pointerTrack: PointerTrackOptions(coordinateSpace: "display", includeClicks: true, includeKeys: false)
    )
    let (s, now) = make(options: opts)
    try s.start()
    drive(s, now: now, seconds: 0.5, system: 48_000)
    XCTAssertTrue(s.appendPointer(x: 100, y: 200, event: .move, displayId: "1"))
    now.advance(sec: 0.1)
    XCTAssertTrue(s.appendPointer(x: 105, y: 205, event: .down, button: "left", displayId: "1"))

    s.pause()
    now.advance(sec: 1.0)
    XCTAssertFalse(s.appendPointer(x: 500, y: 500, event: .move, displayId: "1"))
    s.resume()

    now.advance(sec: 0.1)
    XCTAssertTrue(s.appendPointer(x: 120, y: 220, event: .up, button: "left", displayId: "1"))
    drive(s, now: now, seconds: 0.5, system: 48_000, startIndex: 15)

    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let rec = try XCTUnwrap(r.recURL)
    let pointerURL = rec.appendingPathComponent("pointer.json")
    XCTAssertTrue(FileManager.default.fileExists(atPath: pointerURL.path))

    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: pointerURL))
    XCTAssertEqual(sidecar.coordinateSpace, "display")
    XCTAssertTrue(sidecar.includeClicks)
    XCTAssertFalse(sidecar.includeKeys)
    XCTAssertEqual(sidecar.samples.count, 3)
    XCTAssertEqual(sidecar.samples.map(\.event), [.move, .down, .up])
    // Sample 2 must reflect ~0.7s media time (0.5s + 0.1s + 0.1s), never the 1.0s pause
    let t2 = try XCTUnwrap(UInt64(sidecar.samples[2].tNs))
    XCTAssertEqual(Double(t2) / 1e9, 0.7, accuracy: 0.01)

    let m = try XCTUnwrap(r.manifest)
    let ptrTrack = try XCTUnwrap(m.tracks.first(where: { $0.kind == .pointer }))
    XCTAssertEqual(ptrTrack.file, "pointer.json")
    XCTAssertEqual(ptrTrack.sampleCount, 3)
    XCTAssertEqual(ptrTrack.coordinateSpace, "display")
    XCTAssertEqual(ptrTrack.includeClicks, true)
    XCTAssertEqual(ptrTrack.includeKeys, false)
  }

  func testDriftCorrectionIntegrationRecordsStatsInManifest() throws {
    let opts = RecordOptions(
      video: true,
      fps: 30,
      systemAudioSampleRate: 48_000,
      micSampleRate: 48_000,
      driftCorrection: true
    )
    let (s, now) = make(options: opts)
    try s.start()

    // Drive 2.0s: system audio runs on nominal clock (0 ppm), mic arrives +2000 ppm fast
    let frames = 60
    let videoStartNs = now.value
    for i in 0..<frames {
      let hostNs = videoStartNs + UInt64(Double(i) / 30.0 * 1e9)
      if let pb = SyntheticFrames.gradient(width: 320, height: 180, index: i) {
        XCTAssertTrue(s.appendVideo(pb, hostNs: hostNs))
      }
      XCTAssertTrue(s.appendSystemAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 1600, startFrame: i * 1600), hostNs: hostNs))
      let driftedMicHostNs = videoStartNs + UInt64((Double(i) / 30.0 / 1.002 * 1e9).rounded())
      XCTAssertTrue(s.appendMic(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 1600, startFrame: i * 1600), hostNs: driftedMicHostNs))
      now.advance(sec: 1.0 / 30.0)
    }

    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let m = try XCTUnwrap(r.manifest)
    let sysTrack = try XCTUnwrap(m.tracks.first(where: { $0.id == "system-audio" }))
    XCTAssertEqual(sysTrack.driftCorrectionApplied, false)
    XCTAssertEqual(sysTrack.driftCorrectedFrames, 0)

    let micTrack = try XCTUnwrap(m.tracks.first(where: { $0.id == "mic" }))
    XCTAssertEqual(micTrack.driftCorrectionApplied, true)
    XCTAssertGreaterThan(micTrack.driftCorrectedFrames ?? 0, 0)
    XCTAssertEqual(micTrack.driftPpm ?? 0, 2000.0, accuracy: 25.0)
    XCTAssertNotNil(micTrack.firstHostNs)
    XCTAssertNotNil(micTrack.lastHostNs)
    XCTAssertGreaterThan(micTrack.lastHostFrame ?? 0, 0)
  }

  func testPointerTrackExtendsDurationPastLastVideoFrame() throws {
    let opts = RecordOptions(pointerTrack: PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace))
    let (s, now) = make(options: opts)
    try s.start()
    let t0 = now.value
    drive(s, now: now, seconds: 0.1)   // 3 frames in 0.1 s
    XCTAssertEqual(s.pointerSampleCount, 0)
    // With a hidden cursor the pointer keeps moving after the last frame; the take is as long as the track.
    XCTAssertTrue(s.appendPointer(x: 0.1, y: 0.2, event: .move, hostNs: t0 + 3_000_000_000))
    XCTAssertTrue(s.appendPointer(x: 0.2, y: 0.3, event: .move, hostNs: t0 + 4_000_000_000))
    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let m = try XCTUnwrap(r.manifest)
    XCTAssertEqual(m.durationSec, 4.0, accuracy: 0.001)
    XCTAssertEqual(m.segments.count, 1)
    XCTAssertEqual(m.segments[0].mediaStartSec, 0)
    XCTAssertEqual(m.segments[0].mediaEndSec, 4.0, accuracy: 0.001)
    XCTAssertEqual(m.durationSec, m.segments[0].mediaEndSec, accuracy: 1e-9)
    XCTAssertEqual(m.tracks.first(where: { $0.kind == .video })?.framesWritten, 3)
  }

  func testVideoTrackCarriesCursorInVideo() throws {
    let (s, now) = make(options: RecordOptions(systemAudioSampleRate: 48_000, cursorInVideo: false))
    try s.start()
    drive(s, now: now, seconds: 0.3, system: 48_000)
    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let rec = try XCTUnwrap(r.recURL)
    let decoded = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json")))
    let video = try XCTUnwrap(decoded.tracks.first(where: { $0.kind == .video }))
    XCTAssertEqual(video.cursorInVideo, false)
    XCTAssertNil(decoded.tracks.first(where: { $0.kind == .pointer })?.cursorInVideo)

    // Default: the key is absent on the wire and decodes as nil (readers treat missing as true).
    let (s2, now2) = make(id: "rec2")
    try s2.start()
    drive(s2, now: now2, seconds: 0.3)
    let r2 = s2.stop()
    XCTAssertEqual(r2.state, .done)
    XCTAssertNil(try XCTUnwrap(r2.manifest).tracks[0].cursorInVideo)
    let raw = try String(contentsOf: try XCTUnwrap(r2.recURL).appendingPathComponent("manifest.json"), encoding: .utf8)
    XCTAssertFalse(raw.contains("cursorInVideo"), "embedded recordings keep today's manifest")
  }

  func testPointerClickBeforeFirstFrameOrWhilePausedIsDropped() throws {
    let space = PointerSpace(kind: "synthetic", widthPt: 320, heightPt: 180)
    let opts = RecordOptions(pointerTrack: PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace,
                                                               space: space, sampleHz: 120))
    let (s, now) = make(options: opts)
    try s.start()
    // Before the first frame there is no timeline yet.
    XCTAssertFalse(s.appendPointerClick(x: 0.5, y: 0.5, hostNs: now.value))
    XCTAssertEqual(s.pointerClickCount, 0)
    let t0 = now.value
    drive(s, now: now, seconds: 0.2)
    XCTAssertTrue(s.appendPointer(x: 0.5, y: 0.5, event: .move, visible: nil, kind: "iBeam"))
    XCTAssertTrue(s.appendPointerClick(x: 0.25, y: 0.5, hostNs: t0 + 300_000_000))
    XCTAssertEqual(s.pointerClickCount, 1)

    s.pause()
    XCTAssertFalse(s.appendPointerClick(x: 0.25, y: 0.5, hostNs: now.value), "a click while paused is dropped")
    now.advance(sec: 0.5)
    s.resume()
    XCTAssertTrue(s.appendPointerClick(x: 0.25, y: 0.5, hostNs: now.value))
    XCTAssertEqual(s.pointerClickCount, 2)

    let r = s.stop()
    XCTAssertEqual(r.state, .done)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: try XCTUnwrap(r.recURL).appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.space, space)
    XCTAssertEqual(sidecar.sampleHz, 120)
    XCTAssertEqual(sidecar.samples.first?.kind, "iBeam")
    let clickNs = (sidecar.clicks ?? []).compactMap { UInt64($0.tNs) }
    XCTAssertEqual(sidecar.clicks?.count, 2)
    XCTAssertEqual(clickNs.count, 2)
    XCTAssertEqual(Double(clickNs[0]) / 1e9, 0.2, accuracy: 1e-6, "the click after the resume maps to 0.2 s of media time")
    XCTAssertEqual(clickNs[1], 300_000_000)
    XCTAssertEqual(sidecar.clicks?.map(\.x), [0.25, 0.25])
    XCTAssertEqual(sidecar.clicks?.map(\.button), ["left", "left"])
  }
}

final class WriterFailureTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  func testWriterFailureKeepsPartialWithReasonInManifest() throws {
    let now = FakeNow()
    let s = RecordSession(directory: dir, recordingId: "wf1", options: RecordOptions(), now: { now.value })
    try s.start()
    drive(s, now: now, seconds: 1.5)
    s.movieWriter?.failFinishForTesting = true
    let r = s.stop()
    XCTAssertEqual(r.state, .failed)
    XCTAssertNil(r.recURL)
    XCTAssertFalse(FileManager.default.fileExists(atPath: s.recURL.path), "never a .rec for a failed writer")
    XCTAssertTrue(FileManager.default.fileExists(atPath: s.partialURL.appendingPathComponent("video.mp4").path), "footage kept")
    let m = try ManifestCodec.decode(Data(contentsOf: s.partialURL.appendingPathComponent("manifest.json")))
    XCTAssertEqual(m.completeness, .recoveredPartial)
    XCTAssertEqual(m.state, .failed)
    XCTAssertTrue(m.reason?.hasPrefix("writerFailed") ?? false)
    XCTAssertGreaterThan(m.tracks.first?.framesWritten ?? 0, 0)
    XCTAssertTrue(assetInfo(s.partialURL.appendingPathComponent("video.mp4")).readable)
  }

  func testFragmentedWriterWithAudioFinishesRepeatedly() throws {
    // A short in-process guard for the -16341 cause (B-frame reordering); the real rate is measured by the kill probe loop.
    for n in 0..<3 {
      let now = FakeNow()
      let s = RecordSession(directory: dir, recordingId: "rep\(n)", options: RecordOptions(systemAudioSampleRate: 48_000), now: { now.value })
      try s.start()
      drive(s, now: now, seconds: 2.5, system: 48_000)
      XCTAssertEqual(s.stop().state, .done)
    }
  }
}
