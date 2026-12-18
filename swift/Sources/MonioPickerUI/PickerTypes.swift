// AppKit region picker: public types, host-side protocols and the BGRA image codec (S06).
//
// Interaction rules come from the S05 contract (MonioPicker). The overlay layout follows Xross,
// read-only reference: apps/apple/Xross/Features/Capture/Overlay/CaptureOverlayWindow.swift and
// CaptureOverlayView.swift. Window level, one panel per display, the four-argument NSPanel
// initializer and the constrainFrameRect override come from there.
import AppKit
import CoreGraphics
import Foundation
import ImageIO
import MonioPicker

/// Final result of one `PickerOverlayController.pick()` call.
/// Named `PickerOutcome` here as the S06 brief asks. It is a different type from
/// `MonioPicker.PickerOutcome`, which the session uses internally.
public enum PickerOutcome: Equatable, Sendable {
    case shot(Shot)
    case cancelled(CancelReason)
    case failed(PickerError)
}

public enum PickerError: Equatable, Sendable {
    /// Screen recording is not granted. Library code never requests it (no prompt).
    case permissionMissing
    /// A failure reported by the picker session (invalid displays, frame mismatch, targetGone, ...).
    case session(PickerFailure)
    /// `pick()` was called while another pick on the same controller was still running.
    case busy
}

/// Errors thrown by the frame providers.
public enum CaptureProviderError: Error, Equatable, Sendable {
    case permissionMissing
    case displayMissing(UInt32)
    case captureFailed(String)
}

/// Pointer and key input, in AppKit global points. Real mouse events and scripted test input
/// both reach the session through this one type.
public enum PickerInput: Equatable, Sendable {
    case pointerDown(CGPoint)
    case pointerMoved(CGPoint)
    case pointerUp(CGPoint)
    /// Key code: 53 is Escape (cancel), 36 and 76 are Return (commit).
    case key(UInt16)
}

/// Identifies the app that was frontmost before the picker started.
public struct FrontAppToken: Equatable, Sendable {
    public let processID: pid_t
    public let bundleID: String?

    public init(processID: pid_t, bundleID: String?) {
        self.processID = processID
        self.bundleID = bundleID
    }
}

/// Reads and restores the frontmost app. The system version uses NSWorkspace and NSRunningApplication.
@MainActor
public protocol FrontAppProviding: AnyObject {
    func captureFrontmost() -> FrontAppToken?
    func activate(_ token: FrontAppToken)
}

/// Hides and shows the cursor while the picker runs.
@MainActor
public protocol CursorControlling: AnyObject {
    func hide()
    func show()
}

/// Optional source of window targets. Without one, a click never selects a window.
public protocol WindowCatalog: Sendable {
    /// The window under a global point, if any.
    func window(at globalPoint: CGPoint) -> WindowTarget?
    /// Whether the window still exists at commit time.
    func exists(windowID: UInt32) -> Bool
}

@MainActor
public final class SystemFrontApp: FrontAppProviding {
    public init() {}

    public func captureFrontmost() -> FrontAppToken? {
        guard let app = NSWorkspace.shared.frontmostApplication else { return nil }
        return FrontAppToken(processID: app.processIdentifier, bundleID: app.bundleIdentifier)
    }

    public func activate(_ token: FrontAppToken) {
        // Activating this process is a no-op, and the picker is an accessory app anyway.
        guard token.processID != ProcessInfo.processInfo.processIdentifier,
              let app = NSRunningApplication(processIdentifier: token.processID) else {
            return
        }
        if #available(macOS 14.0, *) {
            app.activate()
        } else {
            app.activate(options: [.activateIgnoringOtherApps])
        }
    }
}

@MainActor
public final class SystemCursor: CursorControlling {
    public init() {}
    public func hide() { NSCursor.hide() }
    public func show() { NSCursor.unhide() }
}

/// Current displays as picker geometry. Pixel size is points times the backing scale.
@MainActor
public enum DisplayCatalog {
    public static func current() -> [DisplayGeometry] {
        NSScreen.screens.compactMap { screen in
            guard let number = screen.deviceDescription[NSDeviceDescriptionKey("NSScreenNumber")] as? NSNumber else {
                return nil
            }
            let scale = screen.backingScaleFactor
            return DisplayGeometry(
                displayID: number.uint32Value,
                globalFrame: screen.frame,
                pixelWidth: Int((screen.frame.width * scale).rounded()),
                pixelHeight: Int((screen.frame.height * scale).rounded())
            )
        }
    }
}

/// Converts between BGRA byte buffers (the FrozenFrame and Shot layout) and CGImage/PNG.
public enum PickerImage {
    static let bitmapInfo = CGBitmapInfo.byteOrder32Little.union(
        CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue)
    )

    /// A CGImage that reads the BGRA bytes directly. Nil when the byte count does not match.
    public static func cgImage(bgra: Data, width: Int, height: Int) -> CGImage? {
        guard width > 0, height > 0, bgra.count == width * height * 4,
              let provider = CGDataProvider(data: bgra as CFData) else {
            return nil
        }
        return CGImage(
            width: width,
            height: height,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: width * 4,
            space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: bitmapInfo,
            provider: provider,
            decode: nil,
            shouldInterpolate: false,
            intent: .defaultIntent
        )
    }

    /// BGRA bytes of a CGImage, drawn into a bitmap of the image's own size.
    public static func bgra(from image: CGImage) -> Data? {
        let width = image.width, height = image.height
        guard width > 0, height > 0 else { return nil }
        var data = Data(count: width * height * 4)
        let drawn = data.withUnsafeMutableBytes { raw -> Bool in
            guard let context = CGContext(
                data: raw.baseAddress,
                width: width,
                height: height,
                bitsPerComponent: 8,
                bytesPerRow: width * 4,
                space: CGColorSpaceCreateDeviceRGB(),
                bitmapInfo: bitmapInfo.rawValue
            ) else {
                return false
            }
            context.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
            return true
        }
        return drawn ? data : nil
    }

    /// Writes BGRA bytes as a PNG file. The caller picks the path; nothing defaults to the system disk.
    public static func writePNG(bgra: Data, width: Int, height: Int, to url: URL) throws {
        guard let image = cgImage(bgra: bgra, width: width, height: height),
              let destination = CGImageDestinationCreateWithURL(url as CFURL, "public.png" as CFString, 1, nil) else {
            throw CaptureProviderError.captureFailed("cannot create PNG destination")
        }
        CGImageDestinationAddImage(destination, image, nil)
        guard CGImageDestinationFinalize(destination) else {
            throw CaptureProviderError.captureFailed("cannot write PNG")
        }
    }
}
