// The AppKit picker: one frozen-frame overlay per display, driven by MonioPicker's PickerSession (S06).
//
// Lifecycle: freeze every display first (the overlay is not on screen yet), then show the panels,
// hide the cursor and take key focus. The terminal outcome (commit, cancel, failure or timeout)
// closes every panel, restores the cursor and re-activates the app that was frontmost before the
// picker began. That restore happens exactly once per `pick()`.
import AppKit
import CoreGraphics
import Foundation
import MonioPicker

/// Frame provider wrapper that keeps the frozen frames for drawing and the provider's error for
/// mapping. The session only sees the provider's failure as a string.
final class FrameBox: @unchecked Sendable {
    private let lock = NSLock()
    private var storedFrames: [FrozenFrame] = []
    private var storedError: Error?

    var frames: [FrozenFrame] {
        lock.lock()
        defer { lock.unlock() }
        return storedFrames
    }

    var error: Error? {
        lock.lock()
        defer { lock.unlock() }
        return storedError
    }

    func store(_ frames: [FrozenFrame]) {
        lock.lock()
        storedFrames = frames
        lock.unlock()
    }

    func record(_ error: Error) {
        lock.lock()
        storedError = error
        lock.unlock()
    }

    func clear() {
        lock.lock()
        storedFrames = []
        storedError = nil
        lock.unlock()
    }
}

struct RecordingFrameProvider: FrameProvider {
    let inner: any FrameProvider
    let box: FrameBox

    func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] {
        do {
            let frames = try await inner.freeze(displays: displays)
            box.store(frames)
            return frames
        } catch {
            box.record(error)
            throw error
        }
    }
}

@MainActor
public final class PickerOverlayController {
    public typealias DisplayProvider = @MainActor () -> [DisplayGeometry]

    /// Panels currently on screen. Empty once the pick is over.
    public private(set) var panels: [PickerOverlayPanel] = []
    /// Counts every panel ever shown by this controller, so tests can prove no panel appeared.
    public private(set) var panelsEverShown = 0
    /// Called once per pick, right after the panels are shown. Tests and the demo's `--auto-select`
    /// use it to script input. The input goes to the session, not the OS.
    public var onOverlayShown: (@MainActor (PickerOverlayController) -> Void)?

    private let frames: any FrameProvider
    private let displayProvider: DisplayProvider
    private let frontApp: any FrontAppProviding
    private let cursor: any CursorControlling
    private let windowCatalog: (any WindowCatalog)?
    private let timeout: TimeInterval

    private var session: PickerSession?
    private var box: FrameBox?
    private var displays: [DisplayGeometry] = []
    private var continuation: CheckedContinuation<PickerOutcome, Never>?
    private var timer: Timer?
    private var chain: Task<Void, Never>?
    private var frontToken: FrontAppToken?
    private var cursorHidden = false

    // Mirror of the session state, used only for drawing.
    private var dragStart: CGPoint?
    private var dragDisplay: DisplayGeometry?
    private var current: CGPoint?
    private var mouse: CGPoint?
    private var hoveredWindow: WindowTarget?
    private var committed: Selection?

    public init(
        frames: any FrameProvider,
        displays: @escaping DisplayProvider = { DisplayCatalog.current() },
        frontApp: any FrontAppProviding = SystemFrontApp(),
        cursor: any CursorControlling = SystemCursor(),
        windowCatalog: (any WindowCatalog)? = nil,
        timeout: TimeInterval = 60
    ) {
        self.frames = frames
        self.displayProvider = displays
        self.frontApp = frontApp
        self.cursor = cursor
        self.windowCatalog = windowCatalog
        self.timeout = timeout
    }

    /// Runs one region pick from freeze to a single outcome. Calls made while one is running get `.busy`.
    public func pick() async -> PickerOutcome {
        guard session == nil else { return .failed(.busy) }

        let session = PickerSession(timeout: timeout)
        self.session = session
        let box = FrameBox()
        self.box = box
        frontToken = frontApp.captureFrontmost()
        displays = displayProvider()
        committed = nil
        hoveredWindow = nil
        mouse = nil

        let catalog = windowCatalog
        await session.begin(
            displays: displays,
            provider: RecordingFrameProvider(inner: frames, box: box),
            windowExists: { id in catalog?.exists(windowID: id) ?? true }
        )

        let phase = await session.phase
        guard phase == .selecting else {
            // Freezing failed or was refused. No panel was ever shown.
            let failed = await session.outcome ?? MonioPicker.PickerOutcome.failed(.invalidDisplays)
            return teardownWithoutOverlay(map(failed, box: box))
        }

        return await withCheckedContinuation { (continuation: CheckedContinuation<PickerOutcome, Never>) in
            self.continuation = continuation
            showOverlays(frozen: box.frames)
            startTimer()
            onOverlayShown?(self)
        }
    }

    /// Queues one input for the session. Inputs run one at a time, in the order they were sent.
    public func send(_ input: PickerInput) {
        let previous = chain
        chain = Task { @MainActor [weak self] in
            await previous?.value
            await self?.handle(input)
        }
    }

    /// Waits until every queued input has been handled.
    public func settle() async {
        await chain?.value
    }

    // MARK: - Input

    private func handle(_ input: PickerInput) async {
        guard let session, continuation != nil else { return }

        switch input {
        case .pointerDown(let point):
            dragStart = point
            dragDisplay = display(containing: point)
            current = point
            mouse = point
            committed = nil
            await session.pointerDown(at: point)
        case .pointerMoved(let point):
            mouse = point
            current = point
            if dragStart == nil {
                hoveredWindow = windowCatalog?.window(at: point)
                await session.setWindowUnderPointer(hoveredWindow)
            } else {
                await session.pointerMoved(to: point)
            }
        case .pointerUp(let point):
            dragStart = nil
            mouse = point
            await session.pointerUp(at: point)
            committed = await session.selection
            if case .window? = committed?.kind {
                // A click on a window commits that window at once.
                if let outcome = await session.commit() {
                    finish(map(outcome, box: box))
                    return
                }
            }
        case .key(let code):
            if code == 53 {
                let outcome = await session.cancel(reason: .userEscape)
                finish(map(outcome, box: box))
                return
            }
            if code == 36 || code == 76, let outcome = await session.commit() {
                finish(map(outcome, box: box))
                return
            }
        }

        await session.checkTimeout()
        if let outcome = await session.outcome {
            finish(map(outcome, box: box))
            return
        }
        render()
    }

    private func tick() async {
        guard let session else { return }
        await session.checkTimeout()
        if let outcome = await session.outcome {
            finish(map(outcome, box: box))
        }
    }

    // MARK: - Overlay

    private func showOverlays(frozen: [FrozenFrame]) {
        _ = NSApplication.shared
        if #available(macOS 14.0, *) {
            NSApplication.shared.activate()
        } else {
            NSApplication.shared.activate(ignoringOtherApps: true)
        }
        if !cursorHidden {
            cursor.hide()
            cursorHidden = true
        }

        for display in displays {
            guard let frame = frozen.first(where: { $0.displayID == display.displayID }),
                  let image = PickerImage.cgImage(bgra: frame.bytes, width: frame.pixelWidth, height: frame.pixelHeight) else {
                continue
            }
            let panel = PickerOverlayPanel(display: display, image: image)
            panel.onKey = { [weak self] code in self?.send(.key(code)) }
            panel.overlayView.onInput = { [weak self] input in self?.send(input) }
            panels.append(panel)
            panelsEverShown += 1
            panel.orderFrontRegardless()
        }
        // Key focus goes to the panel under the pointer, so Escape and Return reach the picker.
        let pointer = NSEvent.mouseLocation
        let keyPanel = panels.first { $0.frame.contains(pointer) } ?? panels.first
        if let keyPanel {
            keyPanel.makeKeyAndOrderFront(nil)
            _ = keyPanel.makeFirstResponder(keyPanel.overlayView)
        }
        render()
    }

    private func closePanels() {
        for panel in panels {
            panel.onKey = nil
            panel.overlayView.onInput = nil
            panel.orderOut(nil)
            panel.close()
        }
        panels.removeAll()
    }

    private func startTimer() {
        timer?.invalidate()
        timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
            Task { @MainActor in
                await self?.tick()
            }
        }
    }

    /// Pushes the mirrored session state to every panel.
    private func render() {
        let mouseDisplayID = mouse.flatMap { display(containing: $0)?.displayID }
        let live = liveRect()
        for panel in panels {
            let view = panel.overlayView
            var state = PickerOverlayRender()
            if let mouse, mouseDisplayID == view.display.displayID {
                state.mouse = mouse
            }
            if let live, dragDisplay?.displayID == view.display.displayID {
                state.live = live
            } else if let committed, committed.displayID == view.display.displayID {
                state.committed = committed.rectInPoints
            }
            if live == nil, committed == nil, let hovered = hoveredWindow?.globalFrame,
               view.display.globalFrame.intersects(hovered) {
                state.hovered = hovered
            }
            view.render = state
        }
    }

    /// The rectangle the pointer is dragging out, clamped to the display where the drag started.
    private func liveRect() -> CGRect? {
        guard let start = dragStart, let now = current, let display = dragDisplay else { return nil }
        let end = CGPoint(
            x: min(max(now.x, display.globalFrame.minX), display.globalFrame.maxX),
            y: min(max(now.y, display.globalFrame.minY), display.globalFrame.maxY)
        )
        guard hypot(end.x - start.x, end.y - start.y) >= PickerSession.dragThreshold else { return nil }
        return CGRect(
            x: min(start.x, end.x),
            y: min(start.y, end.y),
            width: abs(end.x - start.x),
            height: abs(end.y - start.y)
        )
    }

    private func display(containing point: CGPoint) -> DisplayGeometry? {
        displays.first { $0.globalFrame.contains(point) }
    }

    // MARK: - Terminal

    private func finish(_ outcome: PickerOutcome) {
        guard let continuation else { return }
        self.continuation = nil
        timer?.invalidate()
        timer = nil
        closePanels()
        showCursorIfHidden()
        restoreFrontApp()
        box?.clear()
        box = nil
        session = nil
        committed = nil
        dragStart = nil
        dragDisplay = nil
        current = nil
        mouse = nil
        hoveredWindow = nil
        continuation.resume(returning: outcome)
    }

    /// The path for a pick that never showed a panel: restore the focus state, and nothing else.
    private func teardownWithoutOverlay(_ outcome: PickerOutcome) -> PickerOutcome {
        restoreFrontApp()
        box?.clear()
        box = nil
        session = nil
        return outcome
    }

    private func showCursorIfHidden() {
        if cursorHidden {
            cursor.show()
            cursorHidden = false
        }
    }

    private func restoreFrontApp() {
        guard let token = frontToken else { return }
        frontToken = nil
        frontApp.activate(token)
    }

    private func map(_ outcome: MonioPicker.PickerOutcome, box: FrameBox?) -> PickerOutcome {
        switch outcome {
        case .committed(let shot):
            return .shot(shot)
        case .cancelled(let reason):
            return .cancelled(reason)
        case .failed(let failure):
            if case .providerFailed = failure,
               let captured = box?.error as? CaptureProviderError,
               captured == .permissionMissing {
                return .failed(.permissionMissing)
            }
            return .failed(.session(failure))
        }
    }
}
