// Annotation scene models: pure value types for what an agent draws on a display (rectangles, ellipses, arrows,
// laser dots, freehand strokes). No AppKit here. Every model validates itself in its initializer, so anything that
// exists is finite and inside the display's unit square.
//
// Coordinates are normalized to one display: 0...1 on both axes, origin top-left, y growing downward (the same
// convention as the rest of monio's global points, scaled to the display). An annotation is a visual aid only; it
// is never an authorization signal and never delivers input.
import Foundation

/// The kinds of mark the annotation canvas can draw.
public enum AnnotationShapeKind: String, CaseIterable, Sendable {
  case rectangle, ellipse, line, underline, arrow, laser, freehand
}

/// Hard caps. They bound what one agent can put on screen, so a runaway client cannot flood the overlay.
public enum AnnotationSceneLimits {
  /// Live items per session, across all of its layers.
  public static let maxShapesPerSession = 64
  /// Points in one freehand polyline.
  public static let maxFreehandPoints = 512
  /// Laser updates per item per second.
  public static let maxLaserHz = 30
  /// A freehand stroke needs at least two points to draw anything.
  public static let minFreehandPoints = 2
}

/// Why an annotation was refused. Every rejection names its cause, so a caller can tell a bad coordinate from a
/// full scene.
public enum AnnotationValidationError: Error, Equatable, Sendable {
  case emptyIdentifier
  case nonFiniteValue
  case negativeValue
  case outOfUnitRange
  case geometryMismatch(AnnotationShapeKind)
  case pointCount(actual: Int, minimum: Int, maximum: Int)
  case invalidColor(String)
  case invalidStrokeWidth
  case invalidOpacity
  case shapeLimitExceeded(limit: Int)
  case laserRateExceeded(maxHz: Int)
}

/// A normalized point (0...1 on both axes, y down).
public struct AnnotationPoint: Equatable, Sendable {
  public var x: Double
  public var y: Double

  public init(_ x: Double, _ y: Double) {
    self.x = x
    self.y = y
  }

  func validate() throws {
    guard x.isFinite, y.isFinite else { throw AnnotationValidationError.nonFiniteValue }
    guard x >= 0, y >= 0 else { throw AnnotationValidationError.negativeValue }
    guard x <= 1, y <= 1 else { throw AnnotationValidationError.outOfUnitRange }
  }
}

/// A normalized rectangle: origin at its top-left, width and height both non-negative, fully inside the unit square.
public struct AnnotationRect: Equatable, Sendable {
  public var x: Double
  public var y: Double
  public var width: Double
  public var height: Double

  public init(x: Double, y: Double, width: Double, height: Double) {
    self.x = x
    self.y = y
    self.width = width
    self.height = height
  }

  func validate() throws {
    for value in [x, y, width, height] where !value.isFinite {
      throw AnnotationValidationError.nonFiniteValue
    }
    guard x >= 0, y >= 0, width >= 0, height >= 0 else { throw AnnotationValidationError.negativeValue }
    guard x + width <= 1, y + height <= 1 else { throw AnnotationValidationError.outOfUnitRange }
  }
}

/// The shape's position. Rectangles and ellipses use `.rect`, lines/arrows/underlines use `.segment`, laser dots
/// use `.point`, freehand strokes use `.polyline`. `AnnotationItem` checks that the pairing matches its kind.
public enum AnnotationGeometry: Equatable, Sendable {
  case rect(AnnotationRect)
  case segment(from: AnnotationPoint, to: AnnotationPoint)
  case point(AnnotationPoint)
  case polyline([AnnotationPoint])
}

/// How a mark looks. The colour is a `#RRGGBB` string, the stroke is in points, and opacity is 0...1.
public struct AnnotationStyle: Equatable, Sendable {
  public var colorHex: String
  public var strokePt: Double
  public var opacity: Double

  public init(colorHex: String = "#FF7246", strokePt: Double = 3, opacity: Double = 1) {
    self.colorHex = colorHex
    self.strokePt = strokePt
    self.opacity = opacity
  }

  public func validate() throws {
    guard colorHex.count == 7, colorHex.first == "#", colorHex.dropFirst().allSatisfy(\.isHexDigit) else {
      throw AnnotationValidationError.invalidColor(colorHex)
    }
    guard strokePt.isFinite else { throw AnnotationValidationError.nonFiniteValue }
    guard strokePt > 0 else { throw AnnotationValidationError.invalidStrokeWidth }
    guard opacity.isFinite else { throw AnnotationValidationError.nonFiniteValue }
    guard (0...1).contains(opacity) else { throw AnnotationValidationError.invalidOpacity }
  }

  /// The colour as 0xRRGGBB, or nil if `colorHex` is not a valid `#RRGGBB` string.
  public var rgb24: UInt32? {
    guard colorHex.count == 7, colorHex.first == "#", colorHex.dropFirst().allSatisfy(\.isHexDigit) else { return nil }
    return UInt32(colorHex.dropFirst(), radix: 16)
  }
}

/// One validated mark on the canvas. A `revision` orders updates to the same mark: only a strictly newer revision
/// replaces it. `expiresAt` is an optional absolute deadline after which the canvas removes it.
public struct AnnotationItem: Equatable, Identifiable, Sendable {
  public let id: String
  public let sessionId: String
  public let layerId: String
  public let revision: UInt64
  public let kind: AnnotationShapeKind
  public let geometry: AnnotationGeometry
  public let style: AnnotationStyle
  public let expiresAt: Date?

  public init(
    id: String,
    sessionId: String,
    layerId: String,
    revision: UInt64,
    kind: AnnotationShapeKind,
    geometry: AnnotationGeometry,
    style: AnnotationStyle = AnnotationStyle(),
    expiresAt: Date? = nil
  ) throws {
    guard !id.isEmpty, !sessionId.isEmpty, !layerId.isEmpty else {
      throw AnnotationValidationError.emptyIdentifier
    }
    try style.validate()
    try Self.validate(geometry, for: kind)
    self.id = id
    self.sessionId = sessionId
    self.layerId = layerId
    self.revision = revision
    self.kind = kind
    self.geometry = geometry
    self.style = style
    self.expiresAt = expiresAt
  }

  private static func validate(_ geometry: AnnotationGeometry, for kind: AnnotationShapeKind) throws {
    switch (kind, geometry) {
    case (.rectangle, .rect(let rect)), (.ellipse, .rect(let rect)):
      try rect.validate()
    case (.line, .segment(let from, let to)), (.underline, .segment(let from, let to)), (.arrow, .segment(let from, let to)):
      try from.validate()
      try to.validate()
    case (.laser, .point(let point)):
      try point.validate()
    case (.freehand, .polyline(let points)):
      let range = AnnotationSceneLimits.minFreehandPoints...AnnotationSceneLimits.maxFreehandPoints
      guard range.contains(points.count) else {
        throw AnnotationValidationError.pointCount(
          actual: points.count,
          minimum: AnnotationSceneLimits.minFreehandPoints,
          maximum: AnnotationSceneLimits.maxFreehandPoints)
      }
      for point in points { try point.validate() }
    default:
      throw AnnotationValidationError.geometryMismatch(kind)
    }
  }
}

/// Identity of one live mark: the canvas keys its entries by session, layer and item id.
struct AnnotationKey: Hashable, Sendable {
  let sessionId: String
  let layerId: String
  let id: String

  init(sessionId: String, layerId: String, id: String) {
    self.sessionId = sessionId
    self.layerId = layerId
    self.id = id
  }

  init(_ item: AnnotationItem) {
    sessionId = item.sessionId
    layerId = item.layerId
    id = item.id
  }
}
