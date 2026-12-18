import XCTest
@testable import MonioRecorder

final class ClockTests: XCTestCase {
  private let s: UInt64 = 1_000_000_000

  func testFirstOfferIsMediaZero() {
    var c = RecordingClock()
    XCTAssertEqual(c.offer(hostNs: 7 * s), 0)
    XCTAssertEqual(c.offer(hostNs: 8 * s), s)
  }

  func testPauseIsGaplessAndOfferReturnsNilWhilePaused() {
    var c = RecordingClock()
    XCTAssertEqual(c.offer(hostNs: 10 * s), 0)
    XCTAssertEqual(c.offer(hostNs: 11 * s), s)
    c.pause(atHostNs: 12 * s)
    XCTAssertNil(c.offer(hostNs: 12 * s + s / 2), "no chunk is accepted while paused")
    XCTAssertNil(c.offer(hostNs: 13 * s))
    c.resume(atHostNs: 14 * s)  // paused for 2 s of wall time
    // First chunk after resume continues right where the timeline stopped: media 2 s (host 14 s - t0 10 s - paused 2 s).
    XCTAssertEqual(c.offer(hostNs: 14 * s), 2 * s)
    XCTAssertEqual(c.offer(hostNs: 15 * s), 3 * s)
    XCTAssertEqual(c.pausedTotalNs, 2 * s)
  }

  func testPausesAreRecorded() {
    var c = RecordingClock()
    _ = c.offer(hostNs: 0)
    _ = c.offer(hostNs: s)
    c.pause(atHostNs: 2 * s); c.resume(atHostNs: 5 * s)
    XCTAssertEqual(c.pauses.count, 1)
    XCTAssertEqual(c.pauses[0].atMediaNs, s)
    XCTAssertEqual(c.pauses[0].hostEndNs - c.pauses[0].hostStartNs, 3 * s)
  }

  func testNonMonotonicIsDroppedAndCounted() {
    var c = RecordingClock()
    XCTAssertEqual(c.offer(hostNs: 10 * s), 0)
    XCTAssertEqual(c.offer(hostNs: 12 * s), 2 * s)
    XCTAssertNil(c.offer(hostNs: 11 * s))
    XCTAssertEqual(c.nonMonotonic, 1)
  }

  func testPauseBeforeFirstSampleAndResumeWithoutPauseAreNoOps() {
    var c = RecordingClock()
    c.pause(atHostNs: s)
    XCTAssertFalse(c.isPaused)
    c.resume(atHostNs: 2 * s)
    XCTAssertEqual(c.pausedTotalNs, 0)
    XCTAssertEqual(c.offer(hostNs: 3 * s), 0)
  }

  func testOpenPauseCountsInPausedNs() {
    var c = RecordingClock()
    _ = c.offer(hostNs: 0)
    c.pause(atHostNs: s)
    XCTAssertEqual(c.pausedNs(now: 4 * s), 3 * s)
  }
}
