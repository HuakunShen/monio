import XCTest
import AVFoundation
import MonioRecordManifest
@testable import MonioRecordHelper

final class RecordingTests: XCTestCase {
  private func names(_ d: URL) -> [String] { ((try? FileManager.default.contentsOfDirectory(atPath: d.path)) ?? []).sorted() }
  private func manifest(_ rec: URL) throws -> RecordManifest { try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json"))) }

  func testSyntheticSourceRecordsTwoSecondsIntoValidMp4WithVideoAndAudio() throws {
    try retryingWriterFlake("2 s audio+video") {
      let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
      let h = try HelperProc(dir: d)
      let t0 = Date()
      let st = h.call("start", startSpec(d, system: true))
      XCTAssertEqual(st["state"] as? String, "recording", "\(st)")
      Thread.sleep(forTimeInterval: max(0, 2.0 - Date().timeIntervalSince(t0)))
      let r = h.call("stop")
      defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
      guard r["state"] as? String == "done" else { return false }
      let rec = d.appendingPathComponent("aaaa1111.rec")
      XCTAssertEqual(r["dir"] as? String, rec.path)
      let info = mediaInfo(rec.appendingPathComponent("video.mp4"))
      XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 1)
      XCTAssertEqual(info.duration, 2.0, accuracy: 0.15, "mp4 duration \(info.duration)")
      let m = try manifest(rec)
      XCTAssertEqual(m.durationSec, info.duration, accuracy: 0.15)
      XCTAssertEqual(m.tracks.count, 2)
      XCTAssertEqual(names(d), ["aaaa1111.rec"], "no partial left, nothing else created")
      return true
    }
  }

  func testVideoOnlyRecordsTwoSecondsExactly() throws {
    try retryingWriterFlake("2 s video only") {
      let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
      let h = try HelperProc(dir: d)
      defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
      let t0 = Date()
      XCTAssertEqual(h.call("start", startSpec(d))["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: max(0, 2.0 - Date().timeIntervalSince(t0)))
      guard h.call("stop")["state"] as? String == "done" else { return false }
      let info = mediaInfo(d.appendingPathComponent("aaaa1111.rec/video.mp4"))
      XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 0)
      XCTAssertEqual(info.duration, 2.0, accuracy: 0.15, "mp4 duration \(info.duration)")
      return true
    }
  }

  func testPauseResumeIsGaplessAndPausedTimeIsNotRecorded() throws {
    try retryingWriterFlake("pause video only") {
      let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
      let h = try HelperProc(dir: d)
      defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
      XCTAssertEqual(h.call("start", startSpec(d))["ok"] as? Bool, true)
      Thread.sleep(forTimeInterval: 1.0)
      XCTAssertEqual(h.call("pause")["state"] as? String, "paused")
      XCTAssertEqual(h.call("pause")["error"] as? String, "wrongState", "pause twice")
      Thread.sleep(forTimeInterval: 0.8)
      XCTAssertEqual(h.call("resume")["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: 1.0)
      let r = h.call("stop")
      guard r["state"] as? String == "done" else { return false }
      let rec = d.appendingPathComponent("aaaa1111.rec")
      let m = try manifest(rec)
      XCTAssertEqual(m.pausedSec, 0.8, accuracy: 0.15)
      XCTAssertEqual(m.pauses.count, 1)
      let info = mediaInfo(rec.appendingPathComponent("video.mp4"))
      // 2.0 s of recording plus the first-frame writer start (about 0.1 to 0.2 s, inside the timeline); the 0.8 s pause is absent.
      XCTAssertEqual(info.duration, 2.0, accuracy: 0.4, "media time excludes the pause: \(info.duration)")
      XCTAssertLessThan(info.duration, 2.6)
      XCTAssertEqual(info.duration, m.durationSec, accuracy: 0.15)
      return true
    }
  }

  func testPauseResumeWithAudioSkipsPausedChunksInBothTracks() throws {
    try retryingWriterFlake("pause with audio") {
      let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
      let h = try HelperProc(dir: d)
      defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
      XCTAssertEqual(h.call("start", startSpec(d, system: true))["ok"] as? Bool, true)
      Thread.sleep(forTimeInterval: 0.8)
      XCTAssertEqual(h.call("pause")["state"] as? String, "paused")
      Thread.sleep(forTimeInterval: 0.6)
      XCTAssertEqual(h.call("resume")["state"] as? String, "recording")
      Thread.sleep(forTimeInterval: 0.8)
      guard h.call("stop")["state"] as? String == "done" else { return false }
      let rec = d.appendingPathComponent("aaaa1111.rec")
      let info = mediaInfo(rec.appendingPathComponent("video.mp4"))
      XCTAssertEqual(info.video, 1); XCTAssertEqual(info.audio, 1)
      XCTAssertEqual(info.duration, try manifest(rec).durationSec, accuracy: 0.2, "no silence written for the pause")
      XCTAssertEqual(info.duration, 1.6, accuracy: 0.3)
      return true
    }
  }

  func testStdinCloseFinalizesAPlayableFileAndExits() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(d))["ok"] as? Bool, true)
    Thread.sleep(forTimeInterval: 0.8)
    h.closeStdin()  // the host died
    XCTAssertEqual(h.waitExit(), 0, "the helper exits by itself after finalizing")
    XCTAssertEqual(names(d), ["aaaa1111.rec"])
    let rec = d.appendingPathComponent("aaaa1111.rec")
    let info = mediaInfo(rec.appendingPathComponent("video.mp4"))
    XCTAssertTrue(info.readable); XCTAssertEqual(info.video, 1)
    XCTAssertEqual(info.duration, 0.8, accuracy: 0.3)
    XCTAssertEqual(try manifest(rec).reason, "hostExit")
  }

  func testSigtermFinalizes() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(d))["ok"] as? Bool, true)
    Thread.sleep(forTimeInterval: 0.7)
    h.kill()  // SIGTERM
    XCTAssertEqual(h.waitExit(), 0)
    XCTAssertEqual(names(d), ["aaaa1111.rec"])
    XCTAssertTrue(mediaInfo(d.appendingPathComponent("aaaa1111.rec/video.mp4")).readable)
  }

  func testStopIsIdempotent() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(d))["ok"] as? Bool, true)
    Thread.sleep(forTimeInterval: 0.6)
    let a = h.call("stop"), b = h.call("stop")
    XCTAssertEqual(a["state"] as? String, "done")
    XCTAssertEqual(a["dir"] as? String, b["dir"] as? String)
    XCTAssertEqual(a["durationMs"] as? Int, b["durationMs"] as? Int)
    XCTAssertEqual(h.call("state")["state"] as? String, "done")
    XCTAssertEqual(h.call("pause")["error"] as? String, "wrongState", "no pause after stop")
    XCTAssertEqual(names(d), ["aaaa1111.rec"])
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testNoOutputWithoutStart() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    Thread.sleep(forTimeInterval: 0.7)
    XCTAssertEqual(h.call("state")["state"] as? String, "idle")
    XCTAssertEqual(names(d), [], "an idle helper creates nothing")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
    XCTAssertEqual(names(d), [], "and finalizing an idle helper creates nothing")
    // A helper started with a source but never told to start also writes nothing on SIGTERM.
    let h2 = try HelperProc(dir: d); Thread.sleep(forTimeInterval: 0.3); h2.kill()
    XCTAssertEqual(h2.waitExit(), 0); XCTAssertEqual(names(d), [])
  }

  func testMaxDurationEndsTheRecordingInsideTheHelper() throws {
    try retryingWriterFlake("maxDuration 1 s") {
      let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
      let h = try HelperProc(dir: d)
      defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
      XCTAssertEqual(h.call("start", startSpec(d, extra: ["maxDurationS": 1]))["ok"] as? Bool, true)
      guard let ev = h.wait("terminal", timeout: 6, where: { ($0["event"] as? String) == "state" && ["done", "failed"].contains($0["state"] as? String ?? "") }) else {
        XCTFail("helper-side limit must end the recording by itself"); return true
      }
      guard ev["state"] as? String == "done" else { return false }
      XCTAssertEqual(ev["reason"] as? String, "maxDuration")
      XCTAssertEqual(names(d), ["aaaa1111.rec"])
      XCTAssertEqual(h.call("stop")["state"] as? String, "done", "stop after a self-ended recording returns the same outcome")
      return true
    }
  }

  func testMaxBytesEndsTheRecording() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    XCTAssertEqual(h.call("start", startSpec(d, extra: ["maxBytes": 1_000]))["ok"] as? Bool, true)
    XCTAssertEqual(h.event(state: "done", timeout: 8)?["reason"] as? String, "maxBytes")
    h.closeStdin(); XCTAssertEqual(h.waitExit(), 0)
  }

  func testSyntheticSeparateCursorRecordingHasPointerTrackAndClicks() throws {
    let d = try makeRecDir(); defer { try? FileManager.default.removeItem(at: d) }
    let h = try HelperProc(dir: d)
    defer { h.closeStdin(); XCTAssertEqual(h.waitExit(), 0) }
    let st = h.call("start", startSpec(d, extra: ["cursor": "separate", "pointerHz": 60]))
    XCTAssertEqual(st["state"] as? String, "recording", "\(st)")
    XCTAssertEqual(st["cursor"] as? String, "separate", "\(st)")
    XCTAssertNil(st["cursorFallback"])
    Thread.sleep(forTimeInterval: 0.8)
    let r = h.call("stop")
    XCTAssertEqual(r["state"] as? String, "done", "\(r)")

    let rec = d.appendingPathComponent("aaaa1111.rec")
    let m = try manifest(rec)
    let video = try XCTUnwrap(m.tracks.first(where: { $0.kind == .video }))
    XCTAssertEqual(video.cursorInVideo, false)
    let pt = try XCTUnwrap(m.tracks.first(where: { $0.kind == .pointer }))
    XCTAssertEqual(pt.coordinateSpace, "captureNormalized")
    XCTAssertEqual(pt.includeClicks, true)
    XCTAssertEqual(pt.includeKeys, false)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.coordinateSpace, "captureNormalized")
    XCTAssertEqual(sidecar.space, PointerSpace(kind: "synthetic", widthPt: 320, heightPt: 180))
    XCTAssertEqual(sidecar.sampleHz, 60)
    XCTAssertFalse(sidecar.includeKeys)
    XCTAssertGreaterThan(sidecar.samples.count, 0)
    XCTAssertTrue(sidecar.samples.allSatisfy { $0.x >= 0 && $0.x <= 1 && $0.y >= 0 && $0.y <= 1 })
    XCTAssertTrue(sidecar.samples.allSatisfy { $0.kind == nil }, "synthetic cursor kind is nil")
    let clicks = try XCTUnwrap(sidecar.clicks)
    XCTAssertGreaterThanOrEqual(clicks.count, 1, "the synthetic probe clicks every 2 s, first at 0.5 s after its first read")
    XCTAssertEqual(clicks[0].button, "left")
    XCTAssertTrue(clicks[0].x >= 0 && clicks[0].x <= 1 && clicks[0].y >= 0 && clicks[0].y <= 1)
    XCTAssertEqual(sidecar.problemCodes, [])
  }
}
