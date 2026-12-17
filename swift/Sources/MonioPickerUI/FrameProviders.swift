// Frame providers for the picker: real ScreenCaptureKit stills and deterministic synthetic frames (S06).
//
// The ScreenCaptureKit provider follows Xross, read-only reference:
//   packages/xross-capture/Sources/XrossCaptureMac/Screenshot/ShareableDisplays.swift
// (exclude this process by pid, never by bundle id; one filter per display).
// The permission check is preflight only. The library never calls CGRequestScreenCaptureAccess,
// because a prompt is an owner action.
import AppKit
import CoreGraphics
import CoreText
import Foundation
@preconcurrency import ScreenCaptureKit
import MonioPicker

/// Frozen frames captured by ScreenCaptureKit, one still per display, with the cursor excluded.
@available(macOS 14.0, *)
public struct ScreenCaptureKitFrameProvider: FrameProvider {
    /// Returns whether screen recording is already granted. Tests inject `{ false }`.
    public let preflight: @Sendable () -> Bool

    public init(preflight: @escaping @Sendable () -> Bool = { CGPreflightScreenCaptureAccess() }) {
        self.preflight = preflight
    }

    public func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] {
        guard preflight() else {
            throw CaptureProviderError.permissionMissing
        }
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        // Exclude by process id: a second copy of the app shares the bundle id and must stay visible.
        let me = ProcessInfo.processInfo.processIdentifier
        let selfApps = content.applications.filter { $0.processID == me }

        var frames: [FrozenFrame] = []
        for geometry in displays {
            guard let scDisplay = content.displays.first(where: { $0.displayID == geometry.displayID }) else {
                throw CaptureProviderError.displayMissing(geometry.displayID)
            }
            let filter = SCContentFilter(display: scDisplay, excludingApplications: selfApps, exceptingWindows: [])
            let configuration = SCStreamConfiguration()
            configuration.width = geometry.pixelWidth
            configuration.height = geometry.pixelHeight
            configuration.showsCursor = false
            configuration.pixelFormat = kCVPixelFormatType_32BGRA
            let image = try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: configuration)
            guard let bytes = PickerImage.bgra(from: image) else {
                throw CaptureProviderError.captureFailed("display \(geometry.displayID) bitmap")
            }
            frames.append(FrozenFrame(
                id: UUID().uuidString,
                displayID: geometry.displayID,
                pixelWidth: image.width,
                pixelHeight: image.height,
                bytes: bytes
            ))
        }
        return frames
    }
}

/// Deterministic frames with no capture: a colour gradient and a labelled coordinate grid per display.
/// Used by tests and by the demo's `--synthetic` mode.
public struct SyntheticFrameProvider: FrameProvider {
    public init() {}

    public func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame] {
        displays.map { SyntheticFrame.make(for: $0) }
    }
}

public enum SyntheticFrame {
    /// Grid spacing of the coordinate labels, in pixels.
    public static let gridStep = 200

    public static func make(for geometry: DisplayGeometry) -> FrozenFrame {
        let width = max(geometry.pixelWidth, 1)
        let height = max(geometry.pixelHeight, 1)
        var bytes = Data(count: width * height * 4)
        bytes.withUnsafeMutableBytes { raw in
            guard let base = raw.baseAddress?.assumingMemoryBound(to: UInt8.self) else { return }
            for y in 0..<height {
                for x in 0..<width {
                    let offset = (y * width + x) * 4
                    let red = x * 255 / max(width - 1, 1)
                    let green = y * 255 / max(height - 1, 1)
                    let stripe = ((x / 100) + (y / 100)) % 2 == 0 ? 40 : 110
                    base[offset] = UInt8(stripe)          // B
                    base[offset + 1] = UInt8(green)       // G
                    base[offset + 2] = UInt8(red)         // R
                    base[offset + 3] = 255                // A
                }
            }
            drawLabels(into: base, width: width, height: height, geometry: geometry)
        }
        return FrozenFrame(
            id: "synthetic-\(geometry.displayID)-\(UUID().uuidString)",
            displayID: geometry.displayID,
            pixelWidth: width,
            pixelHeight: height,
            bytes: bytes
        )
    }

    /// Writes "x,y" labels (display-local pixels, top-down) at every grid crossing with CoreText.
    private static func drawLabels(into base: UnsafeMutablePointer<UInt8>, width: Int, height: Int, geometry: DisplayGeometry) {
        guard let context = CGContext(
            data: base,
            width: width,
            height: height,
            bitsPerComponent: 8,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: PickerImage.bitmapInfo.rawValue
        ) else {
            return
        }
        let fontSize = max(12, 14 * geometry.scaleX)
        let font = CTFontCreateWithName("Helvetica" as CFString, fontSize, nil)
        let attributes: [NSAttributedString.Key: Any] = [
            NSAttributedString.Key(kCTFontAttributeName as String): font,
            NSAttributedString.Key(kCTForegroundColorAttributeName as String): CGColor(red: 1, green: 1, blue: 1, alpha: 1),
        ]
        for gridY in stride(from: 0, to: height, by: gridStep) {
            for gridX in stride(from: 0, to: width, by: gridStep) {
                let text = "\(gridX),\(gridY)"
                let line = CTLineCreateWithAttributedString(NSAttributedString(string: text, attributes: attributes))
                // CoreGraphics origin is bottom-left; the labels sit at top-down pixel positions.
                context.textPosition = CGPoint(x: CGFloat(gridX) + 4, y: CGFloat(height - gridY) - fontSize - 4)
                CTLineDraw(line, context)
            }
        }
    }
}
