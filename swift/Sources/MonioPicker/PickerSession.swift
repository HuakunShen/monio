// Region picker interaction and result-ownership state machine (S05). No AppKit.
//
// Interaction rules copied from Xross, read-only reference:
//   /Volumes/Portable2TB/ExtDev/xross-dev/apps/apple/Xross/Features/Capture/Session/CaptureSessionController.swift
// (3 pt drag threshold, drag clamped to the display where it started, Esc cancels).
// Added for the host contract: all frames are frozen before selecting starts,
// the crop is cut from the same frame that the selection names, cancel releases
// every frame, a timeout uses an injectable clock, and a window that vanished
// before commit fails as `targetGone`.
import CoreGraphics
import Foundation

public enum PickerPhase: Equatable, Sendable {
    case idle
    case freezing
    case selecting
    case committed
    case cancelled
    case failed
}

public enum CancelReason: Equatable, Sendable {
    case userEscape
    case focusLost
    case hostDied
    case timeout
}

public enum PickerFailure: Equatable, Sendable {
    case invalidDisplays
    case providerFailed(String)
    case frameMismatch
    case targetGone
}

public enum PickerOutcome: Equatable, Sendable {
    case committed(Shot)
    case cancelled(CancelReason)
    case failed(PickerFailure)
}

/// Drives one picker run from freeze to a single terminal outcome.
/// Every terminal transition releases the frames, and later calls return the first outcome.
public actor PickerSession {
    /// Movement below this many points is a click, not a region.
    public static let dragThreshold: CGFloat = 3

    public private(set) var phase: PickerPhase = .idle
    public private(set) var outcome: PickerOutcome?
    public private(set) var selection: Selection?

    private let timeout: TimeInterval
    private let clock: @Sendable () -> TimeInterval
    private var displays: [DisplayGeometry] = []
    private var frames: [UInt32: FrozenFrame] = [:]
    private var windowExists: @Sendable (UInt32) -> Bool = { _ in true }
    private var hovered: WindowTarget?
    private var drag: Drag?
    private var selectingSince: TimeInterval = 0

    private struct Drag {
        let start: CGPoint
        let displayID: UInt32
        var last: CGPoint
    }

    public init(
        timeout: TimeInterval = 60,
        clock: @escaping @Sendable () -> TimeInterval = { ProcessInfo.processInfo.systemUptime }
    ) {
        self.timeout = timeout
        self.clock = clock
    }

    public var isTerminal: Bool {
        switch phase {
        case .committed, .cancelled, .failed: true
        case .idle, .freezing, .selecting: false
        }
    }

    /// Frames currently held. Zero once the session is terminal.
    public var retainedFrameCount: Int { frames.count }

    /// Freezes every display, then moves to `selecting`. Refused unless the session is idle.
    /// A provider error, or a frame set that does not match the displays, fails the session.
    public func begin(
        displays: [DisplayGeometry],
        provider: any FrameProvider,
        windowExists: @escaping @Sendable (UInt32) -> Bool = { _ in true }
    ) async {
        guard phase == .idle else { return }
        guard !displays.isEmpty, Set(displays.map(\.displayID)).count == displays.count else {
            fail(.invalidDisplays)
            return
        }
        self.displays = displays
        self.windowExists = windowExists
        phase = .freezing

        do {
            let frozen = try await provider.freeze(displays: displays)
            // Cancelled or failed while the provider was working: drop the late frames.
            guard phase == .freezing else { return }
            guard let byID = frameMap(frozen, matching: displays) else {
                fail(.frameMismatch)
                return
            }
            frames = byID
            phase = .selecting
            selectingSince = clock()
        } catch {
            guard phase == .freezing else { return }
            fail(.providerFailed(String(describing: error)))
        }
    }

    /// The host reports the window under the pointer. Used when a click (not a drag) lands.
    public func setWindowUnderPointer(_ target: WindowTarget?) {
        expireIfDue()
        guard phase == .selecting else { return }
        hovered = target
    }

    public func pointerDown(at point: CGPoint) {
        expireIfDue()
        guard phase == .selecting else { return }
        guard let display = display(containing: point) else { return }
        selection = nil
        drag = Drag(start: point, displayID: display.displayID, last: point)
    }

    public func pointerMoved(to point: CGPoint) {
        expireIfDue()
        guard phase == .selecting, var current = drag else { return }
        current.last = point
        drag = current
    }

    public func pointerUp(at point: CGPoint) {
        expireIfDue()
        guard phase == .selecting, let current = drag else { return }
        drag = nil
        guard let display = displays.first(where: { $0.displayID == current.displayID }) else { return }
        let end = clamp(point, to: display.globalFrame)

        if distance(current.start, end) >= Self.dragThreshold {
            selection = regionSelection(display: display, from: current.start, to: end)
        } else if let target = hovered {
            selection = windowSelection(target: target, display: display)
        }
    }

    /// Ends the run. The first terminal outcome wins; a later call returns it unchanged.
    @discardableResult
    public func cancel(reason: CancelReason) -> PickerOutcome {
        if let outcome { return outcome }
        let result = PickerOutcome.cancelled(reason)
        finish(phase: .cancelled, outcome: result)
        return result
    }

    /// Cuts the shot from the frame the selection names. Returns nil while there is
    /// nothing selected yet (the session stays in `selecting`). Returns the first
    /// outcome for a session that is already terminal.
    public func commit() -> PickerOutcome? {
        expireIfDue()
        if let outcome { return outcome }
        guard phase == .selecting, let picked = selection else { return nil }

        if case .window(let windowID) = picked.kind, !windowExists(windowID) {
            return fail(.targetGone)
        }
        guard let frame = frames[picked.displayID], frame.id == picked.frameID,
              let bytes = frame.crop(picked.rectInPixels) else {
            return fail(.frameMismatch)
        }
        let shot = Shot(
            id: UUID().uuidString,
            selection: picked,
            pixelWidth: Int(picked.rectInPixels.width),
            pixelHeight: Int(picked.rectInPixels.height),
            bytes: bytes,
            ownership: .consumer
        )
        let result = PickerOutcome.committed(shot)
        finish(phase: .committed, outcome: result)
        return result
    }

    /// Cancels with `.timeout` once the selecting phase has run for `timeout` seconds.
    public func checkTimeout() {
        expireIfDue()
    }

    // MARK: - Private

    private func expireIfDue() {
        guard phase == .selecting, clock() - selectingSince >= timeout else { return }
        cancel(reason: .timeout)
    }

    @discardableResult
    private func fail(_ failure: PickerFailure) -> PickerOutcome {
        let result = PickerOutcome.failed(failure)
        finish(phase: .failed, outcome: result)
        return result
    }

    private func finish(phase newPhase: PickerPhase, outcome result: PickerOutcome) {
        phase = newPhase
        outcome = result
        frames.removeAll()
        drag = nil
        hovered = nil
    }

    private func frameMap(_ frozen: [FrozenFrame], matching displays: [DisplayGeometry]) -> [UInt32: FrozenFrame]? {
        guard frozen.count == displays.count else { return nil }
        let byID = Dictionary(frozen.map { ($0.displayID, $0) }, uniquingKeysWith: { first, _ in first })
        guard byID.count == frozen.count else { return nil }
        for display in displays {
            guard let frame = byID[display.displayID],
                  frame.pixelWidth == display.pixelWidth,
                  frame.pixelHeight == display.pixelHeight,
                  frame.pixelWidth > 0, frame.pixelHeight > 0,
                  frame.bytes.count == frame.pixelWidth * frame.pixelHeight * 4 else {
                return nil
            }
        }
        return byID
    }

    private func display(containing point: CGPoint) -> DisplayGeometry? {
        displays.first { $0.globalFrame.contains(point) }
    }

    private func clamp(_ point: CGPoint, to frame: CGRect) -> CGPoint {
        CGPoint(
            x: min(max(point.x, frame.minX), frame.maxX),
            y: min(max(point.y, frame.minY), frame.maxY)
        )
    }

    private func distance(_ a: CGPoint, _ b: CGPoint) -> CGFloat {
        hypot(b.x - a.x, b.y - a.y)
    }

    private func regionSelection(display: DisplayGeometry, from start: CGPoint, to end: CGPoint) -> Selection? {
        let rect = CGRect(
            x: min(start.x, end.x),
            y: min(start.y, end.y),
            width: abs(end.x - start.x),
            height: abs(end.y - start.y)
        )
        return makeSelection(display: display, globalRect: rect, kind: .region)
    }

    private func windowSelection(target: WindowTarget, display: DisplayGeometry) -> Selection? {
        makeSelection(display: display, globalRect: target.globalFrame, kind: .window(windowID: target.windowID))
    }

    private func makeSelection(display: DisplayGeometry, globalRect: CGRect, kind: SelectionKind) -> Selection? {
        let pixels = display.globalRectToPixelRect(globalRect)
        guard !pixels.isNull, pixels.width >= 1, pixels.height >= 1,
              let frame = frames[display.displayID] else {
            return nil
        }
        return Selection(
            displayID: display.displayID,
            rectInPoints: display.pixelRectToGlobalRect(pixels),
            rectInPixels: pixels,
            kind: kind,
            frameID: frame.id
        )
    }
}
