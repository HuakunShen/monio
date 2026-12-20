// Edit operations. All times are SOURCE seconds (the recording's own timeline); rectangles and points are normalized
// 0...1 with the origin at the top-left. Design reference: Xross XrossRecordCore/CameraTrack.swift (keyframe idea only).
import Foundation
import MonioRecordManifest

public struct NormRect: Codable, Equatable, Sendable {
  public var x: Double, y: Double, w: Double, h: Double
  public init(x: Double, y: Double, w: Double, h: Double) { self.x = x; self.y = y; self.w = w; self.h = h }
  public var isValid: Bool { x >= 0 && y >= 0 && w > 0 && h > 0 && x + w <= 1 + 1e-9 && y + h <= 1 + 1e-9 }
}

public enum Easing: String, Codable, Equatable, Sendable {
  case linear, easeIn, easeOut, easeInOut
  /// Maps 0...1 to 0...1.
  public func apply(_ t: Double) -> Double {
    let x = min(1, max(0, t))
    switch self {
    case .linear: return x
    case .easeIn: return x * x
    case .easeOut: return 1 - (1 - x) * (1 - x)
    case .easeInOut: return x < 0.5 ? 2 * x * x : 1 - pow(-2 * x + 2, 2) / 2
    }
  }
}

/// `easing` shapes the segment that ENDS at this keyframe.
public struct ZoomKeyframe: Codable, Equatable, Sendable {
  public var time: Double
  public var scale: Double
  public var cx: Double
  public var cy: Double
  public var easing: Easing
  public init(time: Double, scale: Double, cx: Double = 0.5, cy: Double = 0.5, easing: Easing = .linear) {
    self.time = time; self.scale = scale; self.cx = cx; self.cy = cy; self.easing = easing
  }
  enum CodingKeys: String, CodingKey { case time, scale, cx, cy, easing }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    time = try c.decodeIfPresent(Double.self, forKey: .time) ?? 0
    scale = try c.decodeIfPresent(Double.self, forKey: .scale) ?? 1
    cx = try c.decodeIfPresent(Double.self, forKey: .cx) ?? 0.5
    cy = try c.decodeIfPresent(Double.self, forKey: .cy) ?? 0.5
    easing = (try? c.decodeIfPresent(Easing.self, forKey: .easing)) ?? .linear
  }
}

/// Viewport at an instant: `scale` >= 1 and the centre it looks at (normalized, of the cropped frame).
public struct ZoomState: Equatable, Sendable {
  public var scale: Double, cx: Double, cy: Double
  public static let identity = ZoomState(scale: 1, cx: 0.5, cy: 0.5)
  public init(scale: Double, cx: Double, cy: Double) { self.scale = scale; self.cx = cx; self.cy = cy }
}

/// How the cursor is drawn over a recording whose cursor is not baked into the video pixels.
public struct CursorLook: Codable, Equatable, Sendable {
  /// Default true.
  public var visible: Bool
  /// "auto" (the recorded kind) | "arrow" | "hand" | "dot". Unknown strings are kept and drawn as "arrow".
  public var style: String
  /// Default 1.5, valid 0.25...8; 1.0 is the cursor's natural size in the recording.
  public var scale: Double

  /// A short expanding ring at each click, under the cursor. Default false.
  public var clickEffect: Bool
  /// Smoothing of the pointer path, 0 (off, the default) to 1. Click positions stay exact.
  public var smoothing: Double

  public static let knownStyles: [String] = ["auto", "arrow", "hand", "dot"]
  public static let scaleRange: ClosedRange<Double> = 0.25...8
  public static let smoothingRange: ClosedRange<Double> = 0...1
  /// What "Demo look" and generated auto zooms use.
  public static let demoSmoothing = 0.5

  public init(visible: Bool = true, style: String = "auto", scale: Double = 1.5, clickEffect: Bool = false,
              smoothing: Double = 0) {
    self.visible = visible; self.style = style; self.scale = scale
    self.clickEffect = clickEffect; self.smoothing = smoothing
  }
  /// This look with the click effect and smoothing turned on.
  public var polished: CursorLook {
    var next = self
    next.clickEffect = true
    if next.smoothing <= 0 { next.smoothing = Self.demoSmoothing }
    return next
  }
  enum CodingKeys: String, CodingKey { case visible, style, scale, clickEffect, smoothing }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    visible = try c.decodeIfPresent(Bool.self, forKey: .visible) ?? true
    style = try c.decodeIfPresent(String.self, forKey: .style) ?? "auto"
    scale = try c.decodeIfPresent(Double.self, forKey: .scale) ?? 1.5
    clickEffect = try c.decodeIfPresent(Bool.self, forKey: .clickEffect) ?? false
    smoothing = try c.decodeIfPresent(Double.self, forKey: .smoothing) ?? 0
  }
}

/// One zoom block: the camera moves in from `start`, holds, and moves out from `end`.
public struct ZoomRegion: Codable, Equatable, Sendable {
  /// Short random id, stable across edits.
  public var id: String
  /// Source seconds.
  public var start: Double
  public var end: Double
  /// 1...16.
  public var scale: Double
  /// Focus, normalized 0...1, origin top-left.
  public var cx: Double
  public var cy: Double
  /// "auto" | "manual"; unknown strings are kept.
  public var source: String
  /// The camera pans with the pointer while this region is zoomed; `cx`, `cy` are where it starts. Default false.
  public var follow: Bool

  public init(id: String? = nil, start: Double, end: Double, scale: Double, cx: Double, cy: Double, source: String = "manual",
              follow: Bool = false) {
    self.id = id ?? Self.newId()
    self.start = start; self.end = end; self.scale = scale; self.cx = cx; self.cy = cy; self.source = source
    self.follow = follow
  }
  /// 8 characters, lowercase hex.
  public static func newId() -> String {
    String(UUID().uuidString.replacingOccurrences(of: "-", with: "").prefix(8)).lowercased()
  }
  enum CodingKeys: String, CodingKey { case id, start, end, scale, cx, cy, source, follow }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    let decodedId = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
    id = decodedId.isEmpty ? Self.newId() : decodedId
    start = try c.decodeIfPresent(Double.self, forKey: .start) ?? 0
    end = try c.decodeIfPresent(Double.self, forKey: .end) ?? 0
    scale = try c.decodeIfPresent(Double.self, forKey: .scale) ?? 1
    cx = try c.decodeIfPresent(Double.self, forKey: .cx) ?? 0.5
    cy = try c.decodeIfPresent(Double.self, forKey: .cy) ?? 0.5
    source = try c.decodeIfPresent(String.self, forKey: .source) ?? "manual"
    follow = try c.decodeIfPresent(Bool.self, forKey: .follow) ?? false
  }
}

public enum ZoomPan {
  /// Pure interpolation between keyframes (sorted by time here); before the first / after the last it holds.
  public static func state(at t: Double, keyframes: [ZoomKeyframe]) -> ZoomState {
    let k = keyframes.sorted { $0.time < $1.time }
    guard let first = k.first, let last = k.last else { return .identity }
    if t <= first.time { return ZoomState(scale: first.scale, cx: first.cx, cy: first.cy) }
    if t >= last.time { return ZoomState(scale: last.scale, cx: last.cx, cy: last.cy) }
    for i in 1..<k.count where t <= k[i].time {
      let a = k[i - 1], b = k[i]
      let span = b.time - a.time
      let f = span <= 0 ? 1 : b.easing.apply((t - a.time) / span)
      return ZoomState(scale: a.scale + (b.scale - a.scale) * f, cx: a.cx + (b.cx - a.cx) * f, cy: a.cy + (b.cy - a.cy) * f)
    }
    return ZoomState(scale: last.scale, cx: last.cx, cy: last.cy)
  }
}

public enum AnnotationShape: String, Codable, Equatable, Sendable { case rect, arrow, text }

/// rect: (x, y, w, h). arrow: from (x, y) to (x2, y2). text: anchored at (x, y) top-left, `h` is the line height.
public struct Annotation: Codable, Equatable, Sendable {
  public var shape: AnnotationShape
  public var start: Double
  public var end: Double
  public var x: Double, y: Double
  public var w: Double, h: Double
  public var x2: Double, y2: Double
  public var text: String
  public var color: RGBA
  /// Stroke width as a fraction of the frame height.
  public var lineWidth: Double
  public var filled: Bool
  public init(shape: AnnotationShape, start: Double, end: Double, x: Double = 0, y: Double = 0, w: Double = 0, h: Double = 0,
              x2: Double = 0, y2: Double = 0, text: String = "", color: RGBA = .red, lineWidth: Double = 0.005, filled: Bool = false) {
    self.shape = shape; self.start = start; self.end = end; self.x = x; self.y = y; self.w = w; self.h = h
    self.x2 = x2; self.y2 = y2; self.text = text; self.color = color; self.lineWidth = lineWidth; self.filled = filled
  }
  enum CodingKeys: String, CodingKey { case shape, start, end, x, y, w, h, x2, y2, text, color, lineWidth, filled }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    shape = try c.decode(AnnotationShape.self, forKey: .shape)
    start = try c.decodeIfPresent(Double.self, forKey: .start) ?? 0
    end = try c.decodeIfPresent(Double.self, forKey: .end) ?? 0
    x = try c.decodeIfPresent(Double.self, forKey: .x) ?? 0
    y = try c.decodeIfPresent(Double.self, forKey: .y) ?? 0
    w = try c.decodeIfPresent(Double.self, forKey: .w) ?? 0
    h = try c.decodeIfPresent(Double.self, forKey: .h) ?? 0
    x2 = try c.decodeIfPresent(Double.self, forKey: .x2) ?? 0
    y2 = try c.decodeIfPresent(Double.self, forKey: .y2) ?? 0
    text = try c.decodeIfPresent(String.self, forKey: .text) ?? ""
    color = try c.decodeIfPresent(RGBA.self, forKey: .color) ?? .red
    lineWidth = try c.decodeIfPresent(Double.self, forKey: .lineWidth) ?? 0.005
    filled = try c.decodeIfPresent(Bool.self, forKey: .filled) ?? false
  }
}

public enum EditOp: Equatable, Sendable {
  /// Keep only [in, out] of the source. Several trims intersect.
  case trim(inSec: Double, outSec: Double)
  /// Remove [start, end] from the output.
  case cut(start: Double, end: Double)
  /// Play [start, end] at `factor`x (0.25...8).
  case speed(start: Double, end: Double, factor: Double)
  case crop(NormRect)
  case zoomPan([ZoomKeyframe])
  /// How to draw the cursor when it is not in the video pixels. The LAST cursor op wins (like crop).
  case cursor(CursorLook)
  /// One zoom block; regions drive the camera when present.
  case zoomRegion(ZoomRegion)
  case annotation(Annotation)
  /// Gain (linear, 0...4) and mute for one manifest track id.
  case audio(track: String, gain: Double, muted: Bool)
  /// An op kind this version does not know; kept verbatim so it survives a load and save.
  case unknown(kind: String, raw: JSONValue)

  public static let speedRange: ClosedRange<Double> = 0.25...8
  public static let maxGain = 4.0
}

extension EditOp: Codable {
  private enum K: String, CodingKey { case kind }
  private struct Trim: Codable { var inSec: Double, outSec: Double
    enum CodingKeys: String, CodingKey { case inSec = "in", outSec = "out" } }
  private struct Cut: Codable { var start: Double, end: Double }
  private struct Speed: Codable { var start: Double, end: Double, factor: Double }
  private struct Zoom: Codable { var keyframes: [ZoomKeyframe] }
  private struct Audio: Codable { var track: String, gain: Double, muted: Bool
    init(track: String, gain: Double, muted: Bool) { self.track = track; self.gain = gain; self.muted = muted }
    enum CodingKeys: String, CodingKey { case track, gain, muted }
    init(from d: Decoder) throws {
      let c = try d.container(keyedBy: CodingKeys.self)
      track = try c.decode(String.self, forKey: .track)
      gain = try c.decodeIfPresent(Double.self, forKey: .gain) ?? 1
      muted = try c.decodeIfPresent(Bool.self, forKey: .muted) ?? false
    } }

  public init(from decoder: Decoder) throws {
    let kind = try decoder.container(keyedBy: K.self).decode(String.self, forKey: .kind)
    do {
      switch kind {
      case "trim": let p = try Trim(from: decoder); self = .trim(inSec: p.inSec, outSec: p.outSec)
      case "cut": let p = try Cut(from: decoder); self = .cut(start: p.start, end: p.end)
      case "speed": let p = try Speed(from: decoder); self = .speed(start: p.start, end: p.end, factor: p.factor)
      case "crop": self = .crop(try NormRect(from: decoder))
      case "zoomPan": self = .zoomPan(try Zoom(from: decoder).keyframes)
      case "cursor": self = .cursor(try CursorLook(from: decoder))
      case "zoomRegion": self = .zoomRegion(try ZoomRegion(from: decoder))
      case "annotation": self = .annotation(try Annotation(from: decoder))
      case "audio": let p = try Audio(from: decoder); self = .audio(track: p.track, gain: p.gain, muted: p.muted)
      default: self = .unknown(kind: kind, raw: try JSONValue(from: decoder))
      }
    } catch {
      // A known kind with a malformed body is preserved rather than dropped (validate reports it).
      self = .unknown(kind: kind, raw: try JSONValue(from: decoder))
    }
  }

  public func encode(to encoder: Encoder) throws {
    if case .unknown(_, let raw) = self { try raw.encode(to: encoder); return }
    var c = encoder.container(keyedBy: K.self)
    try c.encode(kindName, forKey: .kind)
    switch self {
    case .trim(let i, let o): try Trim(inSec: i, outSec: o).encode(to: encoder)
    case .cut(let s, let e): try Cut(start: s, end: e).encode(to: encoder)
    case .speed(let s, let e, let f): try Speed(start: s, end: e, factor: f).encode(to: encoder)
    case .crop(let r): try r.encode(to: encoder)
    case .zoomPan(let k): try Zoom(keyframes: k).encode(to: encoder)
    case .cursor(let look): try look.encode(to: encoder)
    case .zoomRegion(let r): try r.encode(to: encoder)
    case .annotation(let a): try a.encode(to: encoder)
    case .audio(let t, let g, let m): try Audio(track: t, gain: g, muted: m).encode(to: encoder)
    case .unknown: break
    }
  }

  public var kindName: String {
    switch self {
    case .trim: return "trim"
    case .cut: return "cut"
    case .speed: return "speed"
    case .crop: return "crop"
    case .zoomPan: return "zoomPan"
    case .cursor: return "cursor"
    case .zoomRegion: return "zoomRegion"
    case .annotation: return "annotation"
    case .audio: return "audio"
    case .unknown(let k, _): return k
    }
  }
}
