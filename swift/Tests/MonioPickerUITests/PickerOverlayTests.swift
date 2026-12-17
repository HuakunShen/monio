import AppKit
import CoreGraphics
import XCTest
import MonioPicker
@testable import MonioPickerUI

// Overlay controller tests. Frames are synthetic, displays are fake and 1x, and the pointer
// input is scripted into the session, so no real mouse or keyboard is involved.

private let testDisplay = DisplayGeometry(
    displayID: 77,
    globalFrame: CGRect(x: 0, y: 0, width: 1440, height: 900),
    pixelWidth: 1440,
    pixelHeight: 900
)

/// Records every activation and cursor change, so the tests can assert on them.
@MainActor
private final class FakeFrontApp: FrontAppProviding {
    let token: FrontAppToken?
    private(set) var activations: [FrontAppToken] = []

    init(token: FrontAppToken? = FrontAppToken(processID: 4242, bundleID: "test.previous")) {
        self.token = token
    }

    func captureFrontmost() -> FrontAppToken? { token }

    func activate(_ token: FrontAppToken) {
        activations.append(token)
    }
}

@MainActor
private final class FakeCursor: CursorControlling {
    private(set) var hides = 0
    private(set) var shows = 0

    func hide() { hides += 1 }
    func show() { shows += 1 }
}

@MainActor
private func escapeEvent(in panel: NSWindow) -> NSEvent {
    NSEvent.keyEvent(
        with: .keyDown,
        location: .zero,
        modifierFlags: [],
        timestamp: 0,
        windowNumber: panel.windowNumber,
        context: nil,
        characters: "\u{1B}",
        charactersIgnoringModifiers: "\u{1B}",
        isARepeat: false,
        keyCode: 53
    )!
}

@MainActor
final class PickerOverlayTests: XCTestCase {
    override func setUp() {
        super.setUp()
        MainActor.assumeIsolated { _ = NSApplication.shared }
    }

    private func makeController(
        provider: any FrameProvider = SyntheticFrameProvider(),
        front: FakeFrontApp = FakeFrontApp(),
        cursor: FakeCursor = FakeCursor()
    ) -> PickerOverlayController {
        PickerOverlayController(
            frames: provider,
            displays: { [testDisplay] },
            frontApp: front,
            cursor: cursor,
            timeout: 60
        )
    }

    private func overlayPanelCount() -> Int {
        NSApplication.shared.windows.filter { $0 is PickerOverlayPanel && $0.isVisible }.count
    }

    /// (a) A drag from (100,100) to (400,300) with Return commits a 300x200 pixel Shot.
    func testRegionCommitGivesShotWithRectPixelSize() async throws {
        let controller = makeController()
        controller.onOverlayShown = { picker in
            picker.send(.pointerDown(CGPoint(x: 100, y: 100)))
            picker.send(.pointerMoved(CGPoint(x: 400, y: 300)))
            picker.send(.pointerUp(CGPoint(x: 400, y: 300)))
            picker.send(.key(36))
        }

        let outcome = await controller.pick()

        guard case .shot(let shot) = outcome else {
            return XCTFail("expected a shot, got \(outcome)")
        }
        XCTAssertEqual(shot.pixelWidth, 300)
        XCTAssertEqual(shot.pixelHeight, 200)
        XCTAssertEqual(shot.bytes.count, 300 * 200 * 4)
        // Top-down pixel rect: x 100, y 900-300 = 600, size 300x200.
        XCTAssertEqual(shot.selection.rectInPixels, CGRect(x: 100, y: 600, width: 300, height: 200))
        XCTAssertEqual(controller.panels.count, 0)
        XCTAssertEqual(overlayPanelCount(), 0)
    }

    /// (b) Escape delivered to the panel cancels, and no overlay panel remains.
    func testEscapeCancelsAndRemovesEveryPanel() async throws {
        let controller = makeController()
        controller.onOverlayShown = { picker in
            let panel = picker.panels[0]
            XCTAssertEqual(picker.panels.count, 1)
            panel.keyDown(with: escapeEvent(in: panel))
        }

        let outcome = await controller.pick()

        XCTAssertEqual(outcome, .cancelled(.userEscape))
        XCTAssertEqual(controller.panels.count, 0)
        XCTAssertEqual(overlayPanelCount(), 0)
    }

    /// (c) Commit and cancel each restore the cursor once and re-activate the previous app once.
    func testCommitRestoresCursorAndPreviousApp() async throws {
        let front = FakeFrontApp()
        let cursor = FakeCursor()
        let controller = makeController(front: front, cursor: cursor)
        controller.onOverlayShown = { picker in
            picker.send(.pointerDown(CGPoint(x: 10, y: 10)))
            picker.send(.pointerUp(CGPoint(x: 60, y: 60)))
            picker.send(.key(36))
        }

        let outcome = await controller.pick()

        guard case .shot = outcome else { return XCTFail("expected a shot, got \(outcome)") }
        XCTAssertEqual(front.activations, [FrontAppToken(processID: 4242, bundleID: "test.previous")])
        XCTAssertEqual(cursor.hides, 1)
        XCTAssertEqual(cursor.shows, 1)
    }

    func testCancelRestoresCursorAndPreviousApp() async throws {
        let front = FakeFrontApp()
        let cursor = FakeCursor()
        let controller = makeController(front: front, cursor: cursor)
        controller.onOverlayShown = { picker in
            picker.send(.key(53))
        }

        let outcome = await controller.pick()

        XCTAssertEqual(outcome, .cancelled(.userEscape))
        XCTAssertEqual(front.activations, [FrontAppToken(processID: 4242, bundleID: "test.previous")])
        XCTAssertEqual(cursor.hides, 1)
        XCTAssertEqual(cursor.shows, 1)
    }

    /// (d) A second pick on the same controller works after the first one finished.
    func testSecondPickAfterFirstWorks() async throws {
        let controller = makeController()
        controller.onOverlayShown = { picker in picker.send(.key(53)) }
        let first = await controller.pick()
        XCTAssertEqual(first, .cancelled(.userEscape))

        controller.onOverlayShown = { picker in
            picker.send(.pointerDown(CGPoint(x: 0, y: 0)))
            picker.send(.pointerUp(CGPoint(x: 50, y: 40)))
            picker.send(.key(36))
        }
        let second = await controller.pick()

        guard case .shot(let shot) = second else { return XCTFail("expected a shot, got \(second)") }
        XCTAssertEqual(shot.pixelWidth, 50)
        XCTAssertEqual(shot.pixelHeight, 40)
    }

    /// (e) Without screen recording the provider fails with permissionMissing, and no panel is ever shown.
    @available(macOS 14.0, *)
    func testPermissionMissingFailsWithoutShowingPanels() async throws {
        let provider = ScreenCaptureKitFrameProvider(preflight: { false })
        let controller = makeController(provider: provider)
        var shown = false
        controller.onOverlayShown = { _ in shown = true }

        let outcome = await controller.pick()

        XCTAssertEqual(outcome, .failed(.permissionMissing))
        XCTAssertFalse(shown)
        XCTAssertEqual(controller.panelsEverShown, 0)
        XCTAssertEqual(controller.panels.count, 0)
    }
}
