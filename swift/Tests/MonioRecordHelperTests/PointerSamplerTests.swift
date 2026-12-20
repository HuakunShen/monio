import CoreGraphics
import CoreVideo
import Foundation
import MonioRecorder
import MonioRecordManifest
import XCTest
@testable import MonioRecordHelper

// PointerSampler tests: fake probes, a RecordSession with a fake clock and synthetic frames. No system pointer, display or
// cursor API is touched. `tick(hostNs:)` is driven directly, so no timer is involved either.

final class SamplerClock: @unchecked Sendable {
  private let l = NSLock()
  private var v: UInt64
  init(_ v: UInt64) { self.v = v }
  var value: UInt64 {
    get { l.lock(); defer { l.unlock() }; return v }
    set { l.lock(); v = newValue; l.unlock() }
  }
}

final class FakePointerProbe: PointerProbe, @unchecked Sendable {
  private let l = NSLock()
  private var reading: PointerReading?
  init(_ reading: PointerReading? = nil) { self.reading = reading }
  func set(_ r: PointerReading?) { l.lock(); reading = r; l.unlock() }
  func read() -> PointerReading? { l.lock(); defer { l.unlock() }; return reading }
}

final class FakeGeometryProbe: CaptureGeometryProbe, @unchecked Sendable {
  private let l = NSLock()
  private var r: CGRect?
  private var _calls = 0
  init(_ rect: CGRect? = nil) { r = rect }
  func set(_ rect: CGRect?) { l.lock(); r = rect; l.unlock() }
  var calls: Int { l.lock(); defer { l.unlock() }; return _calls }
  func rect() -> CGRect? { l.lock(); _calls += 1; defer { l.unlock() }; return r }
}

final class FakeKindProbe: CursorKindProbe, @unchecked Sendable {
  private let l = NSLock()
  private var k: String?
  init(_ k: String? = nil) { self.k = k }
  func set(_ kind: String?) { l.lock(); k = kind; l.unlock() }
  func currentKind() -> String? { l.lock(); defer { l.unlock() }; return k }
}

private struct SamplerRig {
  let dir: URL
  let clock: SamplerClock
  let session: RecordSession
  let pointer: FakePointerProbe
  let geometry: FakeGeometryProbe
  let kind: FakeKindProbe
  let sampler: PointerSampler
  let t0: UInt64
}

private func makeRig(hz: Int = 120, rect: CGRect = CGRect(x: 100, y: 50, width: 200, height: 100)) throws -> SamplerRig {
  let dir = try makeRecDir("ps")
  let clock = SamplerClock(10_000_000_000)
  let options = RecordOptions(
    video: true,
    fps: 30,
    pointerTrack: PointerTrackOptions(coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, includeKeys: false,
                                      space: PointerSpace(kind: "display", widthPt: Double(rect.width), heightPt: Double(rect.height)),
                                      sampleHz: Double(hz))
  )
  let session = RecordSession(directory: dir, recordingId: "ps000001", options: options, now: { clock.value })
  try session.start()
  let t0 = clock.value
  let frame = try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 0))
  XCTAssertTrue(session.appendVideo(frame, hostNs: t0))
  XCTAssertEqual(session.state, .recording)
  let pointer = FakePointerProbe()
  let geometry = FakeGeometryProbe(rect)
  let kind = FakeKindProbe()
  let probes = PointerProbes(pointer: pointer, geometry: geometry, kind: kind)
  let sampler = PointerSampler(session: session, probes: probes, hz: hz, now: { clock.value })
  return SamplerRig(dir: dir, clock: clock, session: session, pointer: pointer, geometry: geometry, kind: kind, sampler: sampler, t0: t0)
}

private func inside(_ x: Double = 200, _ y: Double = 100, down: Bool = false, age: Double? = nil) -> PointerReading {
  PointerReading(x: x, y: y, leftDown: down, leftDownAgeSec: age)
}

private func finish(_ rig: SamplerRig, stopSampler: Bool = false) throws -> (RecordManifest, PointerTrackSidecar, String) {
  if stopSampler { rig.sampler.stop() }
  let r = rig.session.stop()
  XCTAssertEqual(r.state, .done)
  let rec = try XCTUnwrap(r.recURL)
  let manifest = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json")))
  let url = rec.appendingPathComponent("pointer.json")
  let sidecar = try PointerTrackCodec.decode(Data(contentsOf: url))
  let raw = try String(contentsOf: url, encoding: .utf8)
  return (manifest, sidecar, raw)
}

final class PointerSamplerTests: XCTestCase {
  func testNormalizeMapsRectToUnitSquareAndClampsOutside() {
    let rect = CGRect(x: 100, y: 50, width: 200, height: 100)
    let center = PointerSampler.normalize(x: 200, y: 100, in: rect)
    XCTAssertEqual(center.x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(center.y, 0.5, accuracy: 1e-9)
    XCTAssertTrue(center.inside)

    let topLeft = PointerSampler.normalize(x: 100, y: 50, in: rect)
    XCTAssertEqual(topLeft.x, 0, accuracy: 1e-9)
    XCTAssertEqual(topLeft.y, 0, accuracy: 1e-9)
    XCTAssertTrue(topLeft.inside)

    let bottomRight = PointerSampler.normalize(x: 300, y: 150, in: rect)
    XCTAssertEqual(bottomRight.x, 1, accuracy: 1e-9)
    XCTAssertEqual(bottomRight.y, 1, accuracy: 1e-9)
    XCTAssertTrue(bottomRight.inside)

    let left = PointerSampler.normalize(x: 50, y: 100, in: rect)
    XCTAssertEqual(left.x, 0, accuracy: 1e-9, "outside is clamped to 0...1")
    XCTAssertEqual(left.y, 0.5, accuracy: 1e-9)
    XCTAssertFalse(left.inside)

    let over = PointerSampler.normalize(x: 400, y: 200, in: rect)
    XCTAssertEqual(over.x, 1, accuracy: 1e-9)
    XCTAssertEqual(over.y, 1, accuracy: 1e-9)
    XCTAssertFalse(over.inside)

    let quarter = PointerSampler.normalize(x: 150, y: 75, in: rect)
    XCTAssertEqual(quarter.x, 0.25, accuracy: 1e-9, "origin is top-left")
    XCTAssertEqual(quarter.y, 0.25, accuracy: 1e-9)
    XCTAssertTrue(quarter.inside)

    let empty = PointerSampler.normalize(x: 150, y: 75, in: CGRect.zero)
    XCTAssertFalse(empty.inside)
    let nan = PointerSampler.normalize(x: .nan, y: 75, in: rect)
    XCTAssertFalse(nan.inside)
  }

  func testMoveDownDragUpSequence() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.pointer.set(inside(220, 100))
    rig.sampler.tick(hostNs: t + 10_000_000)
    rig.pointer.set(inside(220, 100, down: true))
    rig.sampler.tick(hostNs: t + 20_000_000)
    rig.pointer.set(inside(240, 100, down: true))
    rig.sampler.tick(hostNs: t + 30_000_000)
    rig.pointer.set(inside(240, 100, down: false))
    rig.sampler.tick(hostNs: t + 40_000_000)

    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.samples.map(\.event), [.move, .move, .down, .drag, .up])
    XCTAssertEqual(sidecar.samples.map(\.button), [nil, nil, "left", "left", "left"])
    XCTAssertEqual(sidecar.samples[0].x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples[1].x, 0.6, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples[2].x, 0.6, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples[3].x, 0.7, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples[4].x, 0.7, accuracy: 1e-9)
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "10000000", "20000000", "30000000", "40000000"])
    XCTAssertEqual(sidecar.problemCodes, [])
    XCTAssertEqual(rig.sampler.counters.ticks, 5)
    XCTAssertEqual(rig.sampler.counters.written, 5)
    XCTAssertEqual(rig.sampler.counters.skippedIdle, 0)
  }

  func testIdleTicksAreSkippedAndHeldSampleIsFlushedBeforeTheNextChange() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.sampler.tick(hostNs: t + 10_000_000)
    rig.sampler.tick(hostNs: t + 20_000_000)
    rig.pointer.set(inside(220, 100))
    rig.sampler.tick(hostNs: t + 30_000_000)
    rig.sampler.tick(hostNs: t + 40_000_000)

    XCTAssertEqual(rig.sampler.counters.skippedIdle, 3)
    XCTAssertEqual(rig.sampler.counters.written, 3)
    let (_, sidecar, _) = try finish(rig)
    // The last skipped reading (at +20 ms) is written just before the move at +30 ms, so an idle gap cannot drift.
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "20000000", "30000000"])
    XCTAssertEqual(sidecar.samples.map(\.x), [0.5, 0.5, 0.6])
    XCTAssertEqual(sidecar.samples.map(\.event), [.move, .move, .move])
  }

  func testLeavingTheTargetWritesOneInvisibleSampleThenNothing() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.sampler.tick(hostNs: t + 10_000_000)
    rig.pointer.set(PointerReading(x: 400, y: 100, leftDown: false, leftDownAgeSec: nil))
    rig.sampler.tick(hostNs: t + 20_000_000)
    rig.pointer.set(PointerReading(x: 500, y: 120, leftDown: false, leftDownAgeSec: nil))
    rig.sampler.tick(hostNs: t + 30_000_000)
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t + 40_000_000)

    XCTAssertEqual(rig.sampler.counters.written, 4)
    XCTAssertEqual(rig.sampler.counters.ticks, 5)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.samples.count, 4)
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "10000000", "20000000", "40000000"])
    let away = sidecar.samples[2]
    XCTAssertEqual(away.event, .move)
    XCTAssertEqual(away.visible, false)
    XCTAssertEqual(away.x, 1.0, accuracy: 1e-9, "outside position is clamped")
    XCTAssertEqual(away.y, 0.5, accuracy: 1e-9)
    XCTAssertNil(sidecar.samples[3].visible)
    XCTAssertEqual(sidecar.samples[3].x, 0.5, accuracy: 1e-9)
  }

  func testWindowMoveKeepsNormalizedPositionStable() throws {
    let rig = try makeRig(rect: CGRect(x: 100, y: 50, width: 200, height: 100))
    defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    XCTAssertEqual(rig.geometry.calls, 1)

    // Window and pointer move together: after the cache expires the rect is re-read and the normalized point is unchanged.
    rig.geometry.set(CGRect(x: 300, y: 150, width: 200, height: 100))
    rig.pointer.set(inside(400, 200))
    rig.sampler.tick(hostNs: t + 25_000_000)
    XCTAssertEqual(rig.geometry.calls, 2)
    XCTAssertEqual(rig.sampler.counters.written, 1)
    XCTAssertEqual(rig.sampler.counters.skippedIdle, 1)

    // Inside the 20 ms cache window the previous rect is still used.
    rig.geometry.set(CGRect(x: 0, y: 0, width: 200, height: 100))
    rig.sampler.tick(hostNs: t + 30_000_000)
    XCTAssertEqual(rig.geometry.calls, 2, "geometry cache holds for 20 ms")
    XCTAssertEqual(rig.sampler.counters.written, 1)
    XCTAssertEqual(rig.sampler.counters.skippedIdle, 2)

    // After the cache expires again the new rect applies: (400, 200) is now outside it.
    rig.sampler.tick(hostNs: t + 51_000_000)
    XCTAssertEqual(rig.geometry.calls, 3)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.samples.map(\.x), [0.5, 0.5, 1.0])
    XCTAssertEqual(sidecar.samples.last?.visible, false)
  }

  func testSamplesWhilePausedAreRefusedAndFirstTickAfterResumeWrites() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.clock.value = t + 10_000_000
    rig.session.pause()
    rig.sampler.tick(hostNs: t + 20_000_000)
    XCTAssertEqual(rig.sampler.counters.refused, 1)
    XCTAssertEqual(rig.session.pointerSampleCount, 1)
    rig.clock.value = t + 100_000_000
    rig.session.resume()
    // Same position as the last written sample: the tick after the resume still writes because the refused append set needsKeySample.
    rig.sampler.tick(hostNs: t + 110_000_000)
    XCTAssertEqual(rig.sampler.counters.written, 2)
    XCTAssertEqual(rig.session.pointerSampleCount, 2)
    rig.sampler.tick(hostNs: t + 120_000_000)
    XCTAssertEqual(rig.sampler.counters.skippedIdle, 1)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "20000000"], "the 90 ms pause is removed from media time")
  }

  func testStopFlushesTheHeldSample() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.clock.value = t + 50_000_000
    rig.sampler.tick(hostNs: t + 50_000_000)
    XCTAssertEqual(rig.sampler.counters.skippedIdle, 1)
    XCTAssertEqual(rig.session.pointerSampleCount, 1)
    rig.clock.value = t + 80_000_000
    let (_, sidecar, _) = try finish(rig, stopSampler: true)
    XCTAssertEqual(sidecar.samples.map(\.tNs), ["0", "80000000"], "the held sample is stamped at the stop time")
    XCTAssertEqual(sidecar.samples.map(\.x), [0.5, 0.5])
    XCTAssertEqual(rig.sampler.counters.written, 2)
  }

  func testClickShorterThanOneTickIsRecordedFromItsAge() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    // A short tap: the held state is never seen true; only the event age tells us about it.
    rig.pointer.set(inside(200, 100, down: false, age: 0.020))
    rig.sampler.tick(hostNs: t + 33_000_000)
    XCTAssertEqual(rig.sampler.counters.clicks, 1)
    XCTAssertEqual(rig.session.pointerClickCount, 1)
    let (_, sidecar, _) = try finish(rig)
    let clicks = try XCTUnwrap(sidecar.clicks)
    XCTAssertEqual(clicks.count, 1)
    XCTAssertEqual(clicks[0].tNs, "13000000", "click time is now - age")
    XCTAssertEqual(clicks[0].x, 0.5, accuracy: 1e-9)
    XCTAssertEqual(clicks[0].y, 0.5, accuracy: 1e-9)
    XCTAssertEqual(clicks[0].button, "left")
    XCTAssertEqual(sidecar.samples.map(\.event), [.move], "a tap never holds the button, so no down/up samples are invented")
  }

  func testOneClickIsNotRecordedTwiceWhenTheAgeJitters() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.pointer.set(inside(200, 100, age: 0.020))
    rig.sampler.tick(hostNs: t + 33_000_000)         // clickHost = t + 13 ms
    XCTAssertEqual(rig.sampler.counters.clicks, 1)
    rig.pointer.set(inside(200, 100, age: 0.028001))
    rig.sampler.tick(hostNs: t + 41_000_000)         // clickHost = t + 13 ms - 1 us: same click, rejected
    rig.pointer.set(inside(200, 100, age: 0.032))
    rig.sampler.tick(hostNs: t + 45_000_000)         // clickHost = t + 13 ms: same click, rejected
    XCTAssertEqual(rig.sampler.counters.clicks, 1)
    rig.pointer.set(inside(200, 100, age: 0.010))
    rig.sampler.tick(hostNs: t + 120_000_000)        // a new click 97 ms later: accepted
    XCTAssertEqual(rig.sampler.counters.clicks, 2)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.clicks?.map(\.tNs), ["13000000", "110000000"])
  }

  func testClickOutsideTheTargetIsDropped() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(PointerReading(x: 400, y: 100, leftDown: false, leftDownAgeSec: nil))
    rig.sampler.tick(hostNs: t)
    rig.pointer.set(PointerReading(x: 400, y: 100, leftDown: false, leftDownAgeSec: 0.020))
    rig.sampler.tick(hostNs: t + 30_000_000)         // clickHost = t + 10 ms, outside the target
    XCTAssertEqual(rig.sampler.counters.clicks, 0)
    XCTAssertEqual(rig.session.pointerClickCount, 0)
    // Moving inside right afterwards does not resurrect the same click (clickHost is unchanged).
    rig.pointer.set(inside(200, 100, age: 0.031))
    rig.sampler.tick(hostNs: t + 41_000_000)
    XCTAssertEqual(rig.sampler.counters.clicks, 0)
    // A new click inside the target is recorded.
    rig.pointer.set(inside(200, 100, age: 0.010))
    rig.sampler.tick(hostNs: t + 60_000_000)         // clickHost = t + 50 ms
    XCTAssertEqual(rig.sampler.counters.clicks, 1)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.clicks?.count, 1)
    XCTAssertEqual(sidecar.clicks?.first?.tNs, "50000000")
  }

  func testClickFromBeforeTheRecordingIsDropped() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100, age: 0.050))
    rig.sampler.tick(hostNs: t + 30_000_000)         // first tick: clickHost = t - 20 ms, before the sampler started
    XCTAssertEqual(rig.sampler.counters.clicks, 0)
    rig.pointer.set(inside(200, 100, age: 0.045))
    rig.sampler.tick(hostNs: t + 40_000_000)         // clickHost = t - 5 ms, still before the start
    XCTAssertEqual(rig.sampler.counters.clicks, 0)
    rig.pointer.set(inside(200, 100, age: 0.010))
    rig.sampler.tick(hostNs: t + 50_000_000)         // clickHost = t + 40 ms
    XCTAssertEqual(rig.sampler.counters.clicks, 1)
    let (_, sidecar, _) = try finish(rig)
    XCTAssertEqual(sidecar.clicks?.map(\.tNs), ["40000000"])
  }

  func testKindIsWrittenOnlyWhenNotArrow() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.kind.set("arrow")
    rig.sampler.tick(hostNs: t)
    rig.kind.set("iBeam")
    rig.sampler.tick(hostNs: t + 10_000_000)
    rig.kind.set("arrow")
    rig.sampler.tick(hostNs: t + 20_000_000)
    rig.kind.set("hand")
    rig.sampler.tick(hostNs: t + 30_000_000)
    rig.kind.set(nil)
    rig.sampler.tick(hostNs: t + 40_000_000)
    let (_, sidecar, raw) = try finish(rig)
    XCTAssertEqual(sidecar.samples.map(\.kind), [nil, "iBeam", nil, "hand", nil])
    XCTAssertEqual(sidecar.samples.map(\.event), [.move, .move, .move, .move, .move], "a kind change alone writes a move")
    XCTAssertEqual(sidecar.samples.map(\.x), [0.5, 0.5, 0.5, 0.5, 0.5])
    XCTAssertFalse(raw.contains("arrow"), "arrow is never written")
    XCTAssertFalse(raw.contains("\"kind\" : null"), "nil kind is not encoded")
  }

  func testNeverWritesKeyEvents() throws {
    let rig = try makeRig(); defer { try? FileManager.default.removeItem(at: rig.dir) }
    let t = rig.t0
    rig.pointer.set(inside(200, 100))
    rig.sampler.tick(hostNs: t)
    rig.pointer.set(inside(220, 100, down: true))
    rig.sampler.tick(hostNs: t + 10_000_000)
    rig.pointer.set(inside(240, 100, down: true))
    rig.sampler.tick(hostNs: t + 20_000_000)
    rig.pointer.set(inside(240, 100, down: false))
    rig.sampler.tick(hostNs: t + 30_000_000)
    rig.pointer.set(inside(240, 100, down: false, age: 0.020))
    rig.sampler.tick(hostNs: t + 50_000_000)
    rig.kind.set("iBeam")
    // The age grows with the clock (a real probe reports the same click time, not a new click every tick).
    rig.pointer.set(inside(240, 100, down: false, age: 0.030))
    rig.sampler.tick(hostNs: t + 60_000_000)
    let (_, sidecar, raw) = try finish(rig)
    XCTAssertFalse(sidecar.includeKeys)
    let allowed: [PointerEventKind] = [.move, .down, .drag, .up]
    XCTAssertTrue(sidecar.samples.allSatisfy { allowed.contains($0.event) }, "\(sidecar.samples.map(\.event))")
    XCTAssertFalse(raw.lowercased().contains("keydown"))
    XCTAssertFalse(raw.lowercased().contains("keyup"))
    XCTAssertFalse(raw.lowercased().contains("\"key\""))
    XCTAssertEqual(sidecar.clicks?.count, 1)
    XCTAssertEqual(sidecar.samples.map(\.kind), [nil, nil, nil, nil, nil, "iBeam"])
  }
}
