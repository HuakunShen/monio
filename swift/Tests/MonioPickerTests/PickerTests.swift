import CoreGraphics
import Foundation
import XCTest
@testable import MonioPicker

// Two displays, as in the S05 brief: a 1x display at the origin and a 2x display
// placed right of it and lower (negative y origin). Their points do not overlap.
private let display1 = DisplayGeometry(
    displayID: 1,
    globalFrame: CGRect(x: 0, y: 0, width: 1440, height: 900),
    pixelWidth: 1440,
    pixelHeight: 900
)
private let display2 = DisplayGeometry(
    displayID: 2,
    globalFrame: CGRect(x: 1440, y: -200, width: 2560, height: 1440),
    pixelWidth: 5120,
    pixelHeight: 2880
)

/// Deterministic generator so the property loops are reproducible.
private struct SplitMix {
    var state: UInt64
    mutating func next() -> UInt64 {
        state &+= 0x9E37_79B9_7F4A_7C15
        var z = state
        z = (z ^ (z >> 30)) &* 0xBF58_476D_1CE4_E5B9
        z = (z ^ (z >> 27)) &* 0x94D0_49BB_1331_11EB
        return z ^ (z >> 31)
    }
    mutating func int(_ range: ClosedRange<Int>) -> Int {
        range.lowerBound + Int(next() % UInt64(range.count))
    }
    mutating func double(_ range: ClosedRange<Double>) -> Double {
        let unit = Double(next() % 1_000_000) / 1_000_000
        return range.lowerBound + unit * (range.upperBound - range.lowerBound)
    }
}

/// Builds a frame with a repeating fill plus periodic markers, so a wrong crop
/// offset shows up in a byte comparison without a 59 MB per-byte loop.
private func makeFrame(_ display: DisplayGeometry) -> FrozenFrame {
    let count = display.pixelWidth * display.pixelHeight * 4
    var bytes = [UInt8](repeating: UInt8(truncatingIfNeeded: Int(display.displayID)), count: count)
    var index = 0
    while index < count {
        bytes[index] = UInt8(truncatingIfNeeded: index / 97)
        index += 97
    }
    return FrozenFrame(
        id: UUID().uuidString,
        displayID: display.displayID,
        pixelWidth: display.pixelWidth,
        pixelHeight: display.pixelHeight,
        bytes: Data(bytes)
    )
}

/// Test double for the capture side. Records what it produced; can fail or omit a display.
private final class FakeProvider: FrameProvider, @unchecked Sendable {
    var failure: Error?
    var omit: Set<UInt32> = []
    private(set) var produced: [FrozenFrame] = []

    func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] {
        if let failure { throw failure }
        produced = displays.filter { !omit.contains($0.displayID) }.map(makeFrame)
        return produced
    }

    func frame(_ displayID: UInt32) -> FrozenFrame? {
        produced.first { $0.displayID == displayID }
    }
}

private enum FakeError: Error { case boom }

/// Suspends inside `freeze` until released, so a test can act while freezing is in progress.
private final class GatedProvider: FrameProvider, @unchecked Sendable {
    private let frames: [FrozenFrame]
    let started: AsyncStream<Void>
    private let startedCont: AsyncStream<Void>.Continuation
    private let releaseStream: AsyncStream<Void>
    private let releaseCont: AsyncStream<Void>.Continuation

    init(frames: [FrozenFrame]) {
        self.frames = frames
        var sc: AsyncStream<Void>.Continuation?
        started = AsyncStream<Void> { sc = $0 }
        startedCont = sc!
        var rc: AsyncStream<Void>.Continuation?
        releaseStream = AsyncStream<Void> { rc = $0 }
        releaseCont = rc!
    }

    func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] {
        startedCont.yield(())
        var iterator = releaseStream.makeAsyncIterator()
        _ = await iterator.next()
        return frames
    }

    func release() { releaseCont.yield(()) }
}

private final class FakeClock: @unchecked Sendable {
    var now: TimeInterval = 1000
}

private func expectedCrop(_ frame: FrozenFrame, x: Int, y: Int, width: Int, height: Int) -> Data {
    var out = Data()
    out.reserveCapacity(width * height * 4)
    for row in y..<(y + height) {
        let start = frame.bytes.startIndex + (row * frame.pixelWidth + x) * 4
        out.append(frame.bytes[start..<(start + width * 4)])
    }
    return out
}

// MARK: - Geometry

final class PickerGeometryTests: XCTestCase {
    func testScaleIsPixelsPerPoint() {
        XCTAssertEqual(display1.scaleX, 1)
        XCTAssertEqual(display1.scaleY, 1)
        XCTAssertEqual(display2.scaleX, 2)
        XCTAssertEqual(display2.scaleY, 2)
        XCTAssertEqual(display2.scale, CGSize(width: 2, height: 2))
    }

    func testOneXRectFlipsYHandComputed() {
        // maxY = 70 pt, so the top pixel row is (900 - 70) = 830.
        let px = display1.globalRectToPixelRect(CGRect(x: 10, y: 20, width: 100, height: 50))
        XCTAssertEqual(px, CGRect(x: 10, y: 830, width: 100, height: 50))
    }

    func testTwoXNegativeOriginRectHandComputed() {
        // local x = 1540 - 1440 = 100 pt -> 200 px. maxY = 900 -> (1240 - 900) * 2 = 680 px.
        let px = display2.globalRectToPixelRect(CGRect(x: 1540, y: 700, width: 300, height: 200))
        XCTAssertEqual(px, CGRect(x: 200, y: 680, width: 600, height: 400))
    }

    func testInverseHandComputed() {
        let global = display2.pixelRectToGlobalRect(CGRect(x: 200, y: 680, width: 600, height: 400))
        XCTAssertEqual(global, CGRect(x: 1540, y: 700, width: 300, height: 200))
    }

    func testGlobalToPixelSnapsToWholePixels() {
        // x0 = 200.6 -> 201, x1 = 801.4 -> 801, y0 = 680.2 -> 680, y1 = 1079.6 -> 1080.
        let px = display2.globalRectToPixelRect(CGRect(x: 1540.3, y: 700.2, width: 300.4, height: 199.7))
        XCTAssertEqual(px, CGRect(x: 201, y: 680, width: 600, height: 400))
    }

    func testRectPartlyOutsideIsClippedToDisplay() {
        let px = display1.globalRectToPixelRect(CGRect(x: -50, y: -50, width: 100, height: 100))
        XCTAssertEqual(px, CGRect(x: 0, y: 850, width: 50, height: 50))
    }

    func testRectOutsideDisplayIsNull() {
        XCTAssertTrue(display1.globalRectToPixelRect(CGRect(x: 2000, y: 0, width: 10, height: 10)).isNull)
    }

    func testPixelToGlobalToPixelIsStableForRandomRects() {
        var rng = SplitMix(state: 0xC0FFEE)
        for display in [display1, display2] {
            for _ in 0..<500 {
                let width = rng.int(1...display.pixelWidth)
                let height = rng.int(1...display.pixelHeight)
                let x = rng.int(0...(display.pixelWidth - width))
                let y = rng.int(0...(display.pixelHeight - height))
                let pixels = CGRect(x: x, y: y, width: width, height: height)
                let back = display.globalRectToPixelRect(display.pixelRectToGlobalRect(pixels))
                XCTAssertEqual(back, pixels)
            }
        }
    }

    func testSnappedPixelRectIsAFixedPointOfTheRoundTrip() {
        var rng = SplitMix(state: 0xBEEF)
        for _ in 0..<500 {
            let x = rng.double(1440...3900)
            let y = rng.double((-200)...1100)
            let rect = CGRect(x: x, y: y, width: rng.double(3...400), height: rng.double(3...300))
            let once = display2.globalRectToPixelRect(rect)
            guard !once.isNull else { continue }
            let twice = display2.globalRectToPixelRect(display2.pixelRectToGlobalRect(once))
            XCTAssertEqual(twice, once)
        }
    }

    func testDisplayGeometryAndSelectionAreCodable() throws {
        let encoder = JSONEncoder()
        let decoder = JSONDecoder()
        let data = try encoder.encode(display2)
        XCTAssertEqual(try decoder.decode(DisplayGeometry.self, from: data), display2)

        let selection = Selection(
            displayID: 2,
            rectInPoints: CGRect(x: 1540, y: 700, width: 300, height: 200),
            rectInPixels: CGRect(x: 200, y: 680, width: 600, height: 400),
            kind: .window(windowID: 42),
            frameID: "frame-a"
        )
        let round = try decoder.decode(Selection.self, from: try encoder.encode(selection))
        XCTAssertEqual(round, selection)
    }
}

// MARK: - Session

final class PickerSessionTests: XCTestCase {
    func testRegionCommitCutsTheShotFromTheSameFrozenFrame() async throws {
        let provider = FakeProvider()
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: provider)
        await session.pointerDown(at: CGPoint(x: 1500, y: 1000))
        await session.pointerUp(at: CGPoint(x: 1440, y: 1100))
        let frame = try XCTUnwrap(provider.frame(2))

        let outcome = await session.commit()
        guard case .committed(let shot) = outcome else {
            return XCTFail("expected a committed shot, got \(String(describing: outcome))")
        }
        XCTAssertEqual(shot.selection.frameID, frame.id)
        XCTAssertEqual(shot.selection.displayID, 2)
        XCTAssertEqual(shot.pixelWidth, 120)
        XCTAssertEqual(shot.pixelHeight, 200)
        // Byte-for-byte: the shot is the crop of the frozen frame at the selected pixel rect.
        XCTAssertEqual(shot.bytes, expectedCrop(frame, x: 0, y: 280, width: 120, height: 200))
    }

    func testDragAcrossDisplaysIsClampedToTheStartingDisplay() async throws {
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: FakeProvider())
        // Start on the 2x display and drag far left, onto the 1x display.
        await session.pointerDown(at: CGPoint(x: 1500, y: 1000))
        await session.pointerMoved(to: CGPoint(x: 1000, y: 1100))
        await session.pointerUp(at: CGPoint(x: 1000, y: 1100))

        let picked = await session.selection
        let selection = try XCTUnwrap(picked)
        XCTAssertEqual(selection.displayID, 2)
        XCTAssertEqual(selection.rectInPoints.minX, 1440, accuracy: 1e-9)
        XCTAssertEqual(selection.rectInPoints.maxX, 1500, accuracy: 1e-9)
        XCTAssertEqual(selection.rectInPixels, CGRect(x: 0, y: 280, width: 120, height: 200))
    }

    func testRegionOnOneXDisplayNeverExtendsIntoTheNeighbour() async throws {
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: FakeProvider())
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 2000, y: 500))
        let picked = await session.selection
        let selection = try XCTUnwrap(picked)
        XCTAssertEqual(selection.displayID, 1)
        XCTAssertEqual(selection.rectInPoints.maxX, 1440, accuracy: 1e-9)
    }

    func testDragBelowThreePointsIsAClickNotARegion() async {
        let session = PickerSession()
        await session.begin(displays: [display1], provider: FakeProvider())
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 101.5, y: 101.5)) // about 2.1 pt
        let selection = await session.selection
        XCTAssertNil(selection)
        let commit = await session.commit()
        XCTAssertNil(commit, "a click with no window under it must not produce a shot")
    }

    func testDragOfThreePointsOrMoreIsARegion() async throws {
        let session = PickerSession()
        await session.begin(displays: [display1], provider: FakeProvider())
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 103, y: 103)) // about 4.2 pt
        let picked = await session.selection
        let selection = try XCTUnwrap(picked)
        XCTAssertEqual(selection.kind, .region)
    }

    func testSelectingIsRefusedUntilEveryFrameExists() async {
        let provider = FakeProvider()
        provider.omit = [2]
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: provider)
        let phase = await session.phase
        XCTAssertEqual(phase, .failed)
        let outcome = await session.outcome
        XCTAssertEqual(outcome, .failed(.frameMismatch))
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0, "no partial frames may survive a failed freeze")
        await session.pointerDown(at: CGPoint(x: 10, y: 10))
        let selection = await session.selection
        XCTAssertNil(selection)
    }

    func testProviderErrorFailsTheSessionWithoutPartialState() async {
        let provider = FakeProvider()
        provider.failure = FakeError.boom
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: provider)
        let outcome = await session.outcome
        guard case .failed(.providerFailed) = outcome else {
            return XCTFail("expected providerFailed, got \(String(describing: outcome))")
        }
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0)
        let terminal = await session.isTerminal
        XCTAssertTrue(terminal)
    }

    func testPointerEventsDuringFreezingAreIgnoredAndCancelDropsTheLateFrames() async {
        let frames = [makeFrame(display1)]
        let provider = GatedProvider(frames: frames)
        let session = PickerSession()
        let freezing = Task { await session.begin(displays: [display1], provider: provider) }
        var started = provider.started.makeAsyncIterator()
        _ = await started.next() // freeze is now suspended inside the provider

        let phaseWhileFreezing = await session.phase
        XCTAssertEqual(phaseWhileFreezing, .freezing)
        await session.pointerDown(at: CGPoint(x: 10, y: 10))
        await session.pointerUp(at: CGPoint(x: 50, y: 50))
        let selectionWhileFreezing = await session.selection
        XCTAssertNil(selectionWhileFreezing)

        let cancelled = await session.cancel(reason: .userEscape)
        XCTAssertEqual(cancelled, .cancelled(.userEscape))
        provider.release()
        await freezing.value

        let phase = await session.phase
        XCTAssertEqual(phase, .cancelled)
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0, "frames that arrive after cancel must be dropped")
    }

    func testEscapeReleasesEveryFrameAndLaterCallsReturnTheFirstOutcome() async {
        let session = PickerSession()
        await session.begin(displays: [display1, display2], provider: FakeProvider())
        let before = await session.retainedFrameCount
        XCTAssertEqual(before, 2)

        let first = await session.cancel(reason: .userEscape)
        XCTAssertEqual(first, .cancelled(.userEscape))
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0)
        let terminal = await session.isTerminal
        XCTAssertTrue(terminal)

        let second = await session.cancel(reason: .focusLost)
        XCTAssertEqual(second, .cancelled(.userEscape), "a second cancel is a no-op returning the first outcome")
        let commit = await session.commit()
        XCTAssertEqual(commit, .cancelled(.userEscape))
    }

    func testCommitThenCancelKeepsTheCommittedOutcome() async throws {
        let session = PickerSession()
        await session.begin(displays: [display1], provider: FakeProvider())
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 200, y: 200))
        let committed = await session.commit()
        guard case .committed(let shot) = committed else {
            return XCTFail("expected a committed shot")
        }
        let cancel = await session.cancel(reason: .hostDied)
        XCTAssertEqual(cancel, .committed(shot))
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0)
    }

    func testTimeoutCancelsWithReasonTimeoutWithoutRealSleeping() async {
        let clock = FakeClock()
        let session = PickerSession(timeout: 60, clock: { clock.now })
        await session.begin(displays: [display1], provider: FakeProvider())
        clock.now += 59
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        let stillSelecting = await session.phase
        XCTAssertEqual(stillSelecting, .selecting)

        clock.now += 2
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        let outcome = await session.outcome
        XCTAssertEqual(outcome, .cancelled(.timeout))
        let phase = await session.phase
        XCTAssertEqual(phase, .cancelled)
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0)
    }

    func testShotStaysIntactAfterTheProviderAndTheSessionLetGo() async throws {
        var shot: Shot?
        let expected: Data
        weak var weakProvider: FakeProvider?
        do {
            let provider = FakeProvider()
            weakProvider = provider
            let session = PickerSession()
            await session.begin(displays: [display1], provider: provider)
            await session.pointerDown(at: CGPoint(x: 10, y: 10))
            await session.pointerUp(at: CGPoint(x: 60, y: 40))
            let frame = try XCTUnwrap(provider.frame(1))
            expected = expectedCrop(frame, x: 10, y: 860, width: 50, height: 30)
            guard case .committed(let committed) = await session.commit() else {
                return XCTFail("expected a committed shot")
            }
            shot = committed
            let retained = await session.retainedFrameCount
            XCTAssertEqual(retained, 0)
        }
        // The provider and session are gone; the shot must not depend on either.
        XCTAssertNil(weakProvider, "the session must not keep the provider alive")
        let value = try XCTUnwrap(shot)
        XCTAssertEqual(value.bytes, expected)
        XCTAssertEqual(value.ownership, .consumer)
    }

    func testRestartAfterCancelStartsClean() async throws {
        let provider = FakeProvider()
        let first = PickerSession()
        await first.begin(displays: [display1], provider: provider)
        let oldFrameID = try XCTUnwrap(provider.frame(1)?.id)
        await first.cancel(reason: .userEscape)

        let second = PickerSession()
        await second.begin(displays: [display1], provider: provider)
        let newFrameID = try XCTUnwrap(provider.frame(1)?.id)
        XCTAssertNotEqual(oldFrameID, newFrameID)
        let phase = await second.phase
        XCTAssertEqual(phase, .selecting)
        let selection = await second.selection
        XCTAssertNil(selection)
    }

    func testWindowVanishingBetweenFreezeAndCommitFailsWithTargetGone() async {
        let session = PickerSession()
        await session.begin(
            displays: [display1],
            provider: FakeProvider(),
            windowExists: { _ in false }
        )
        await session.setWindowUnderPointer(
            WindowTarget(windowID: 42, globalFrame: CGRect(x: 100, y: 100, width: 500, height: 400))
        )
        await session.pointerDown(at: CGPoint(x: 300, y: 300))
        await session.pointerUp(at: CGPoint(x: 300, y: 300))
        let commit = await session.commit()
        XCTAssertEqual(commit, .failed(.targetGone))
        let retained = await session.retainedFrameCount
        XCTAssertEqual(retained, 0)
    }

    func testClickOnWindowSelectsItsRectClampedToTheDisplay() async throws {
        let session = PickerSession()
        await session.begin(displays: [display1], provider: FakeProvider())
        await session.setWindowUnderPointer(
            WindowTarget(windowID: 42, globalFrame: CGRect(x: 100, y: 100, width: 500, height: 400))
        )
        await session.pointerDown(at: CGPoint(x: 300, y: 300))
        await session.pointerUp(at: CGPoint(x: 300, y: 300))
        let picked = await session.selection
        let selection = try XCTUnwrap(picked)
        XCTAssertEqual(selection.kind, .window(windowID: 42))
        XCTAssertEqual(selection.rectInPixels, CGRect(x: 100, y: 400, width: 500, height: 400))
        guard case .committed(let shot) = await session.commit() else {
            return XCTFail("a window selection that still exists must commit")
        }
        XCTAssertEqual(shot.pixelWidth, 500)
    }

    func testPointerEventsBeforeBeginAreIgnored() async {
        let session = PickerSession()
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 300, y: 300))
        let phase = await session.phase
        XCTAssertEqual(phase, .idle)
        let selection = await session.selection
        XCTAssertNil(selection)
        let commit = await session.commit()
        XCTAssertNil(commit)
    }

    func testPointerEventsAfterTerminalAreIgnored() async {
        let session = PickerSession()
        await session.begin(displays: [display1], provider: FakeProvider())
        await session.pointerDown(at: CGPoint(x: 100, y: 100))
        await session.pointerUp(at: CGPoint(x: 200, y: 200))
        _ = await session.commit()
        let before = await session.selection
        await session.pointerDown(at: CGPoint(x: 400, y: 400))
        await session.pointerUp(at: CGPoint(x: 500, y: 500))
        let after = await session.selection
        XCTAssertEqual(before, after)
        let outcome = await session.outcome
        guard case .committed = outcome else {
            return XCTFail("the committed outcome must not change")
        }
    }

    func testBeginOnATerminalSessionIsRefused() async {
        let session = PickerSession()
        await session.cancel(reason: .userEscape)
        let provider = FakeProvider()
        await session.begin(displays: [display1], provider: provider)
        let phase = await session.phase
        XCTAssertEqual(phase, .cancelled)
        XCTAssertNil(provider.produced.first, "a terminal session must not freeze anything")
    }
}
