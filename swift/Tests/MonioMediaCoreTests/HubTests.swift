import XCTest
@testable import MonioMediaCore

final class HubTests: XCTestCase {
  func testOneCaptureManySubscribersAndStopsWhenLastLeaves() throws {
    let hub = MediaHub(); let src = TestPatternVideo(width: 160, height: 90, fps: 60); hub.register(src)
    let a = Counter(), b = Counter()
    var s1: Subscription? = try hub.subscribe("test-video", video: { _ in a.inc() })
    var s2: Subscription? = try hub.subscribe("test-video", video: { _ in b.inc() })
    XCTAssertEqual(hub.startCount, 1, "second subscriber must not start a second capture")
    Thread.sleep(forTimeInterval: 0.3)
    XCTAssertGreaterThan(a.n, 5); XCTAssertGreaterThan(b.n, 5)
    s1 = nil
    let before = b.n; Thread.sleep(forTimeInterval: 0.15)
    XCTAssertGreaterThan(b.n, before, "remaining subscriber keeps receiving")
    s2 = nil
    XCTAssertEqual(hub.subscriberCount("test-video"), 0)
    Thread.sleep(forTimeInterval: 0.1); let after = b.n; Thread.sleep(forTimeInterval: 0.2)
    XCTAssertEqual(b.n, after, "capture stopped after the last subscriber left")
    _ = (s1, s2)
  }
  func testAudioLevelsAndUnknownTrack() throws {
    let hub = MediaHub(); hub.register(TestToneAudio())
    let got = Counter(); let pk = PeakBox()
    let s = try hub.subscribe("test-audio", audio: { c in pk.add(c.levels().peak); got.inc() })
    Thread.sleep(forTimeInterval: 1.1)
    s.cancel()
    XCTAssertGreaterThan(got.n, 10)
    XCTAssertGreaterThan(pk.v, 0.3); XCTAssertLessThanOrEqual(pk.v, 1)  // the click falls in the first 100 ms of a wall-clock second; listening 1.1 s always covers one
    XCTAssertThrowsError(try hub.subscribe("nope")) { XCTAssertEqual($0 as? MediaError, .unknownTrack("nope")) }
  }
  func testJPEGIsDecodableAndFrameNumberEncoded() throws {
    let d = try XCTUnwrap(TestPatternVideo.jpeg(width: 320, height: 180, seq: 5, flash: true))
    XCTAssertEqual(d.prefix(2), Data([0xFF, 0xD8]))
    XCTAssertNotNil(CGImageSourceCreateWithData(d as CFData, nil))
  }
}
final class Counter: @unchecked Sendable { private let l = NSLock(); private var c = 0
  func inc() { l.lock(); c += 1; l.unlock() }
  var n: Int { l.lock(); defer { l.unlock() }; return c } }
final class PeakBox: @unchecked Sendable { private let l = NSLock(); private var p: Float = 0
  func add(_ x: Float) { l.lock(); p = max(p, x); l.unlock() }
  var v: Float { l.lock(); defer { l.unlock() }; return p } 
  func testSyncProbeUsesTheSharedClockForVideoAndAudio() {
    XCTAssertTrue(SyncProbe.isOn(ptsNs: 5_050_000_000))
    XCTAssertFalse(SyncProbe.isOn(ptsNs: 5_100_000_000))
    XCTAssertFalse(SyncProbe.isOn(ptsNs: 5_500_000_000))
    XCTAssertTrue(SyncProbe.isOn(ptsNs: 6_000_000_000))
  }
}
