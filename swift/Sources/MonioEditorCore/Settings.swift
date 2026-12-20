// The three-way settings split (design reference: Xross XrossRecordCore/RenderSettings.swift; the rule, not the code):
// capture settings are fixed when the recording starts, render settings are editable afterwards and saved in the edit
// project, export settings belong to one export call.
import Foundation

/// RGBA, each 0...1.
public struct RGBA: Codable, Equatable, Sendable {
  public var r: Double, g: Double, b: Double, a: Double
  public init(r: Double, g: Double, b: Double, a: Double = 1) { self.r = r; self.g = g; self.b = b; self.a = a }
  public static let black = RGBA(r: 0, g: 0, b: 0)
  public static let white = RGBA(r: 1, g: 1, b: 1)
  public static let red = RGBA(r: 1, g: 0, b: 0)
}

/// Fixed at record time (a copy of what the manifest says; the editor never changes it).
public struct CaptureSettings: Codable, Equatable, Sendable {
  public var fps: Int
  public var maxWidth: Int
  public var systemAudio: Bool
  public var microphone: Bool
  public init(fps: Int = 30, maxWidth: Int = 1920, systemAudio: Bool = false, microphone: Bool = false) {
    self.fps = fps; self.maxWidth = maxWidth; self.systemAudio = systemAudio; self.microphone = microphone
  }
}

public struct ShadowSettings: Codable, Equatable, Sendable {
  public var radius: Double
  public var offsetY: Double
  public var opacity: Double
  public init(radius: Double = 0, offsetY: Double = 0, opacity: Double = 0) { self.radius = radius; self.offsetY = offsetY; self.opacity = opacity }
  public var isVisible: Bool { radius > 0 && opacity > 0 }
}

/// A linear gradient across the whole canvas. `angle` is in degrees: 0 runs left to right, 90 top to bottom.
public struct BackdropGradient: Codable, Equatable, Sendable {
  public static let colorCount: ClosedRange<Int> = 2...16
  public var colors: [RGBA]
  public var angle: Double
  public init(colors: [RGBA], angle: Double = 90) { self.colors = colors; self.angle = angle }
  enum CodingKeys: String, CodingKey { case colors, angle }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    colors = try c.decode([RGBA].self, forKey: .colors)
    angle = try c.decodeIfPresent(Double.self, forKey: .angle) ?? 90
  }
}

/// Editable after the fact, saved next to the take. Sizes are in output pixels.
public struct RenderSettings: Codable, Equatable, Sendable {
  /// Output size in pixels; nil keeps the (cropped) source size plus padding.
  public var width: Int?
  public var height: Int?
  /// Advisory in this version: the exporter keeps the source frame rate (AVAssetExportSession ignores a lower rate).
  public var fps: Int?
  public var background: RGBA
  /// Padding around the content, in output pixels.
  public var padding: Double
  public var cornerRadius: Double
  public var shadow: ShadowSettings
  /// Drawn over `background` when there is no image.
  public var gradient: BackdropGradient?
  /// Image file drawn aspect-fill behind the content, relative to the folder that holds `edit.json`. Never absolute,
  /// never `..`. It wins over `gradient`, which wins over `background`.
  public var backgroundImage: String?
  public init(width: Int? = nil, height: Int? = nil, fps: Int? = nil, background: RGBA = .black, padding: Double = 0,
              cornerRadius: Double = 0, shadow: ShadowSettings = ShadowSettings(), gradient: BackdropGradient? = nil,
              backgroundImage: String? = nil) {
    self.width = width; self.height = height; self.fps = fps; self.background = background
    self.padding = padding; self.cornerRadius = cornerRadius; self.shadow = shadow
    self.gradient = gradient; self.backgroundImage = backgroundImage
  }
  enum CodingKeys: String, CodingKey { case width, height, fps, background, padding, cornerRadius, shadow, gradient, backgroundImage }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    width = try c.decodeIfPresent(Int.self, forKey: .width)
    height = try c.decodeIfPresent(Int.self, forKey: .height)
    fps = try c.decodeIfPresent(Int.self, forKey: .fps)
    background = try c.decodeIfPresent(RGBA.self, forKey: .background) ?? .black
    padding = try c.decodeIfPresent(Double.self, forKey: .padding) ?? 0
    cornerRadius = try c.decodeIfPresent(Double.self, forKey: .cornerRadius) ?? 0
    shadow = try c.decodeIfPresent(ShadowSettings.self, forKey: .shadow) ?? ShadowSettings()
    gradient = try c.decodeIfPresent(BackdropGradient.self, forKey: .gradient)
    backgroundImage = try c.decodeIfPresent(String.self, forKey: .backgroundImage)
  }
  /// True for a path that cannot leave its folder by its spelling (symlinks are a separate matter).
  public static func isSafeImagePath(_ path: String) -> Bool {
    !path.isEmpty && !path.hasPrefix("/") && !path.contains("\0") && !path.split(separator: "/").contains("..")
  }
  /// Problems of the backdrop fields.
  public var backdropProblems: [EditProblem] {
    var out: [EditProblem] = []
    if let g = gradient {
      let unit: (Double) -> Bool = { $0 >= 0 && $0 <= 1 }
      if !BackdropGradient.colorCount.contains(g.colors.count) || !g.angle.isFinite
        || !g.colors.allSatisfy({ unit($0.r) && unit($0.g) && unit($0.b) && unit($0.a) }) {
        out.append(EditProblem(code: "badGradient", message: "render.gradient needs 2...16 colours with components 0...1 and a finite angle"))
      }
    }
    if let image = backgroundImage, !Self.isSafeImagePath(image) {
      out.append(EditProblem(code: "badBackgroundImage", message: "render.backgroundImage must be a relative path without .."))
    }
    return out
  }
  /// True when frames need decoration (padding, rounded corners, shadow) on top of the content.
  public var hasDecoration: Bool { padding > 0 || cornerRadius > 0 || shadow.isVisible }
}

public enum ExportContainer: String, Codable, Equatable, Sendable { case mp4, mov }
public enum ExportCodec: String, Codable, Equatable, Sendable { case h264, hevc }

/// Per export call; never stored in the edit project.
public struct ExportSettings: Codable, Equatable, Sendable {
  public var container: ExportContainer
  public var codec: ExportCodec
  /// Target bitrate in bits per second. Advisory in this version: AVAssetExportSession picks its own rate.
  public var bitrate: Int?
  public var destination: URL
  public init(destination: URL, container: ExportContainer = .mp4, codec: ExportCodec = .h264, bitrate: Int? = nil) {
    self.destination = destination; self.container = container; self.codec = codec; self.bitrate = bitrate
  }
}
