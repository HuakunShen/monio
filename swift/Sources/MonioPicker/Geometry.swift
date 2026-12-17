// Region picker geometry (S05).
//
// Algorithm copied from Xross, read-only reference:
//   /Volumes/Portable2TB/ExtDev/xross-dev/packages/xross-capture/Sources/XrossCaptureCore/Screenshot/Geometry.swift
// (`ScreenGeometry.globalRectToPixelRect` / `pixelRectToGlobalRect`, and the y flip:
// AppKit global rects are bottom-left origin, pixel rows are top-down.)
// Changes from Xross: whole-pixel snapping is explicit (edges are rounded, so the
// inverse is exact and a round trip is stable), negative display origins are
// handled by the same formula, and the type is plain Sendable/Codable data.
import CoreGraphics
import Foundation

/// One display as the picker sees it. `globalFrame` is in points in the AppKit
/// global space (bottom-left origin). `pixelWidth`/`pixelHeight` are the frozen
/// bitmap's size, so `scaleX`/`scaleY` give the display's own scale (1x and 2x
/// displays can sit side by side).
public struct DisplayGeometry: Equatable, Sendable, Codable {
    public let displayID: UInt32
    public let globalFrame: CGRect
    public let pixelWidth: Int
    public let pixelHeight: Int

    public init(displayID: UInt32, globalFrame: CGRect, pixelWidth: Int, pixelHeight: Int) {
        self.displayID = displayID
        self.globalFrame = globalFrame
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
    }

    public var scaleX: CGFloat {
        guard globalFrame.width > 0 else { return 1 }
        return CGFloat(pixelWidth) / globalFrame.width
    }

    public var scaleY: CGFloat {
        guard globalFrame.height > 0 else { return 1 }
        return CGFloat(pixelHeight) / globalFrame.height
    }

    public var scale: CGSize {
        CGSize(width: scaleX, height: scaleY)
    }

    /// Global points -> whole pixels of this display's bitmap (top-left origin).
    /// The rect is clipped to the display first; the result is `.null` when nothing is left.
    public func globalRectToPixelRect(_ rect: CGRect) -> CGRect {
        guard scaleX > 0, scaleY > 0 else { return .null }
        let clipped = rect.standardized.intersection(globalFrame)
        guard !clipped.isNull, !clipped.isEmpty else { return .null }
        let maxX = CGFloat(pixelWidth)
        let maxY = CGFloat(pixelHeight)
        let x0 = min(max(((clipped.minX - globalFrame.minX) * scaleX).rounded(), 0), maxX)
        let x1 = min(max(((clipped.maxX - globalFrame.minX) * scaleX).rounded(), 0), maxX)
        let y0 = min(max(((globalFrame.maxY - clipped.maxY) * scaleY).rounded(), 0), maxY)
        let y1 = min(max(((globalFrame.maxY - clipped.minY) * scaleY).rounded(), 0), maxY)
        return CGRect(x: x0, y: y0, width: x1 - x0, height: y1 - y0)
    }

    /// Inverse of `globalRectToPixelRect`. Exact for whole-pixel input, so a
    /// pixel rect survives pixel -> global -> pixel unchanged.
    public func pixelRectToGlobalRect(_ rect: CGRect) -> CGRect {
        guard scaleX > 0, scaleY > 0 else { return .null }
        return CGRect(
            x: globalFrame.minX + rect.minX / scaleX,
            y: globalFrame.maxY - rect.maxY / scaleY,
            width: rect.width / scaleX,
            height: rect.height / scaleY
        )
    }
}

/// A window the host reports under the pointer, in the same global space as the displays.
public struct WindowTarget: Equatable, Sendable, Codable {
    public let windowID: UInt32
    public let globalFrame: CGRect

    public init(windowID: UInt32, globalFrame: CGRect) {
        self.windowID = windowID
        self.globalFrame = globalFrame
    }
}

public enum SelectionKind: Equatable, Sendable, Codable {
    case region
    case window(windowID: UInt32)
}

/// What the user picked. It names the frozen frame it was cut from (`frameID`),
/// and it never holds pixels or a reference to the frame.
public struct Selection: Equatable, Sendable, Codable {
    public let displayID: UInt32
    public let rectInPoints: CGRect
    public let rectInPixels: CGRect
    public let kind: SelectionKind
    public let frameID: String

    public init(
        displayID: UInt32,
        rectInPoints: CGRect,
        rectInPixels: CGRect,
        kind: SelectionKind,
        frameID: String
    ) {
        self.displayID = displayID
        self.rectInPoints = rectInPoints
        self.rectInPixels = rectInPixels
        self.kind = kind
        self.frameID = frameID
    }
}
