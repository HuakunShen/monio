import AppKit
import XCTest
@testable import MonioDesignKit

final class ThemeTokenTests: XCTestCase {
    func testRadiiAscend() {
        let radii = [MonioTheme.Radius.sm, MonioTheme.Radius.md, MonioTheme.Radius.lg, MonioTheme.Radius.xl]
        XCTAssertEqual(radii, radii.sorted())
        XCTAssertEqual(Set(radii).count, radii.count, "radii must be distinct")
        XCTAssertLessThan(MonioTheme.Radius.xl, MonioTheme.Radius.pill)
    }

    func testSpacingAscends() {
        let spacing = [
            MonioTheme.Spacing.xxs, MonioTheme.Spacing.xs, MonioTheme.Spacing.sm, MonioTheme.Spacing.md,
            MonioTheme.Spacing.lg, MonioTheme.Spacing.xl, MonioTheme.Spacing.xxl,
        ]
        XCTAssertEqual(spacing, spacing.sorted())
        XCTAssertEqual(spacing, [4, 8, 12, 16, 24, 32, 48])
    }

    func testAccentPaletteIsSixDigitHexInEveryScheme() {
        XCTAssertEqual(MonioAccent.allCases.count, 8)
        for accent in MonioAccent.allCases {
            for value in [accent.hex.light, accent.hex.dark] {
                XCTAssertTrue(value.hasPrefix("#"), "\(accent) \(value)")
                XCTAssertEqual(value.count, 7, "\(accent) \(value)")
                XCTAssertNotNil(UInt32(value.dropFirst(), radix: 16), "\(accent) \(value)")
            }
        }
    }

    func testInkIsTheColourlessDefault() {
        XCTAssertEqual(MonioAccent.ink.tint, 0)
        XCTAssertEqual(MonioAccent.graphite.tint, 0)
        XCTAssertEqual(MonioAccent.blue.tint, 0.10)
    }
}

@MainActor
final class WindowStyleTests: XCTestCase {
    func testApplyMakesWindowTransparent() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 240),
            styleMask: [.titled, .closable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.isOpaque = true
        window.backgroundColor = .windowBackgroundColor

        MonioWindowStyle.apply(to: window)

        XCTAssertFalse(window.isOpaque)
        XCTAssertEqual(window.backgroundColor?.alphaComponent ?? 1, 0, accuracy: 0.001)
        XCTAssertTrue(window.titlebarAppearsTransparent)
        XCTAssertEqual(window.titleVisibility, .hidden)
        XCTAssertTrue(window.styleMask.contains(.fullSizeContentView))
        XCTAssertEqual(window.titlebarSeparatorStyle, .none)
        XCTAssertFalse(window.isMovableByWindowBackground)
    }

    func testApplyHideStandardButtonsHidesTrafficLightsAndSeparator() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 320, height: 240),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )

        MonioWindowStyle.apply(to: window, hideStandardButtons: true)

        XCTAssertEqual(window.titlebarSeparatorStyle, .none)
        XCTAssertFalse(window.isMovableByWindowBackground)
        XCTAssertNil(window.toolbar)
        XCTAssertEqual(window.standardWindowButton(.closeButton)?.isHidden, true)
        XCTAssertEqual(window.standardWindowButton(.miniaturizeButton)?.isHidden, true)
        XCTAssertEqual(window.standardWindowButton(.zoomButton)?.isHidden, true)
    }
}

@MainActor
final class HUDMaskTests: XCTestCase {
    /// Rasterises the mask and returns the alpha of one pixel (x, y from the top-left).
    private func alpha(of image: NSImage, x: Int, y: Int) throws -> UInt8 {
        var rect = NSRect(origin: .zero, size: image.size)
        let cg = try XCTUnwrap(image.cgImage(forProposedRect: &rect, context: nil, hints: nil))
        let width = cg.width
        let height = cg.height
        var pixels = [UInt8](repeating: 0, count: width * height * 4)
        let space = CGColorSpaceCreateDeviceRGB()
        let context = try XCTUnwrap(CGContext(
            data: &pixels,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: space,
            bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue
        ))
        context.draw(cg, in: CGRect(x: 0, y: 0, width: width, height: height))
        // CGContext rows are bottom-up; the test asks for top-left coordinates.
        let row = height - 1 - y
        return pixels[(row * width + x) * 4 + 3]
    }

    func testMaskIsNonEmpty() {
        let mask = MonioHUDPanel.cornerMask(radius: 16)
        XCTAssertGreaterThan(mask.size.width, 0)
        XCTAssertGreaterThan(mask.size.height, 0)
        XCTAssertEqual(mask.capInsets.top, 16, accuracy: 0.001)
        XCTAssertEqual(mask.resizingMode, .stretch)
    }

    func testCornersTransparentCentreOpaque() throws {
        let mask = MonioHUDPanel.cornerMask(radius: 16)
        // Pixel dimensions can be larger than the point size on a Retina rendering.
        var rect = NSRect(origin: .zero, size: mask.size)
        let cg = try XCTUnwrap(mask.cgImage(forProposedRect: &rect, context: nil, hints: nil))
        let w = cg.width
        let h = cg.height
        XCTAssertEqual(try alpha(of: mask, x: 0, y: 0), 0, "top-left corner must be clipped")
        XCTAssertEqual(try alpha(of: mask, x: w - 1, y: 0), 0, "top-right corner must be clipped")
        XCTAssertEqual(try alpha(of: mask, x: 0, y: h - 1), 0, "bottom-left corner must be clipped")
        XCTAssertEqual(try alpha(of: mask, x: w - 1, y: h - 1), 0, "bottom-right corner must be clipped")
        XCTAssertEqual(try alpha(of: mask, x: w / 2, y: h / 2), 255, "centre must be opaque")
        XCTAssertEqual(try alpha(of: mask, x: w / 2, y: 0), 255, "top edge midpoint must be opaque")
    }
}
