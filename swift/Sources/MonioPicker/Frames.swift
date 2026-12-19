// Frozen frames, shots and the frame provider contract (S05).
import CoreGraphics
import Foundation

/// One display's bitmap, frozen before selection starts. `bytes` is BGRA, row-major,
/// top-down, `pixelWidth * 4` bytes per row.
public struct FrozenFrame: Equatable, Sendable {
    public let id: String
    public let displayID: UInt32
    public let pixelWidth: Int
    public let pixelHeight: Int
    public let bytes: Data

    public init(id: String, displayID: UInt32, pixelWidth: Int, pixelHeight: Int, bytes: Data) {
        self.id = id
        self.displayID = displayID
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
        self.bytes = bytes
    }

    /// Copies the pixels under an integral pixel rect. Nil when the rect is not inside the frame.
    func crop(_ rect: CGRect) -> Data? {
        let x = Int(rect.minX), y = Int(rect.minY)
        let width = Int(rect.width), height = Int(rect.height)
        guard rect.minX == CGFloat(x), rect.minY == CGFloat(y),
              rect.width == CGFloat(width), rect.height == CGFloat(height),
              x >= 0, y >= 0, width > 0, height > 0,
              x + width <= pixelWidth, y + height <= pixelHeight,
              bytes.count == pixelWidth * pixelHeight * 4 else {
            return nil
        }
        var out = Data()
        out.reserveCapacity(width * height * 4)
        for row in y..<(y + height) {
            let start = bytes.startIndex + (row * pixelWidth + x) * 4
            out.append(bytes[start..<(start + width * 4)])
        }
        return out
    }
}

public enum ShotOwnership: String, Equatable, Sendable, Codable {
    /// The caller owns the shot. The picker holds no reference to it after commit.
    case consumer
    /// The host keeps the shot (for example, while it is still shown in its own UI).
    case host
}

/// The committed result: pixels cut from one frozen frame, plus the selection that produced them.
public struct Shot: Equatable, Sendable {
    public let id: String
    public let selection: Selection
    public let pixelWidth: Int
    public let pixelHeight: Int
    public let bytes: Data
    public let ownership: ShotOwnership

    public init(
        id: String,
        selection: Selection,
        pixelWidth: Int,
        pixelHeight: Int,
        bytes: Data,
        ownership: ShotOwnership
    ) {
        self.id = id
        self.selection = selection
        self.pixelWidth = pixelWidth
        self.pixelHeight = pixelHeight
        self.bytes = bytes
        self.ownership = ownership
    }
}

/// Supplies one frozen frame per display. The session calls this once, before
/// selection starts, and keeps no reference to the provider afterwards.
public protocol FrameProvider: Sendable {
    func freeze(displays: [DisplayGeometry]) async throws -> [FrozenFrame]
}
