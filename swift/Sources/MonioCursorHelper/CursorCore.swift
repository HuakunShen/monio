// monio-cursor-helper core (G8): pure NDJSON protocol router, bounds validation, and test fixture backend.
// Line JSON over stdio, matched by "id" (host side: native/host/src/cursor.rs):
//   {"id": 1, "cmd": "show", "x": 100, "y": 200, "style": "arc", "appearance": {...}}
//   {"id": 2, "cmd": "move", "x": 300, "y": 400, "durationMs": 250, "style": "spring"}
//   {"id": 3, "cmd": "click", "x": 300, "y": 400}  (or without x/y)
//   {"id": 4, "cmd": "appearance", "appearance": {"color": "7EAFFF", "label": "Clicking"}}
//   {"id": 5, "cmd": "hide"}
//   {"id": 6, "cmd": "state"}
//   {"id": 7, "cmd": "hello"} -> {"id": 7, "version": 2, "capabilities": ["cursor", "annotation"]}
//   {"id": 8, "cmd": "annotation.draw"|"annotation.update"|"annotation.remove"|"annotation.clear"|"annotation.clearAll"|"annotation.state", ...}
import Foundation

struct CursorHelperError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = "badParams"
}

struct CursorAppearancePayload: Codable, Equatable, Sendable {
  var color: String?
  var label: String?
  var glyph: String?
  var animation: String?

  init(
    color: String? = nil,
    label: String? = nil,
    glyph: String? = nil,
    animation: String? = nil
  ) {
    self.color = color
    self.label = label
    self.glyph = glyph
    self.animation = animation
  }

  static func validated(from raw: Any?) throws -> CursorAppearancePayload? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let obj = raw as? [String: Any] else {
      throw CursorHelperError(code: "badRequest", msg: "appearance must be an object")
    }
    var payload = CursorAppearancePayload()
    if let c = obj["color"], !(c is NSNull) {
      guard let s = c as? String, s.count == 6,
            s.unicodeScalars.allSatisfy({
              ($0.value >= 0x30 && $0.value <= 0x39)
                || ($0.value >= 0x41 && $0.value <= 0x46)
                || ($0.value >= 0x61 && $0.value <= 0x66)
            })
      else {
        throw CursorHelperError(
          code: "badRequest",
          msg: "appearance.color must be 6 hex characters (RRGGBB)"
        )
      }
      payload.color = s.uppercased()
    }
    if let l = obj["label"], !(l is NSNull) {
      guard let s = l as? String, s.count <= 256 else {
        throw CursorHelperError(
          code: "badRequest",
          msg: "appearance.label must be a string up to 256 characters"
        )
      }
      payload.label = s
    }
    if let g = obj["glyph"], !(g is NSNull) {
      guard let s = g as? String, s.count <= 64 else {
        throw CursorHelperError(
          code: "badRequest",
          msg: "appearance.glyph must be a string up to 64 characters"
        )
      }
      payload.glyph = s
    }
    if let a = obj["animation"], !(a is NSNull) {
      guard let s = a as? String, s.count <= 64 else {
        throw CursorHelperError(
          code: "badRequest",
          msg: "appearance.animation must be a string up to 64 characters"
        )
      }
      payload.animation = s
    }
    return payload
  }
}

struct CursorStatePayload: Codable, Equatable, Sendable {
  let visible: Bool
  let x: Double
  let y: Double
  let style: String
  let appearance: CursorAppearancePayload
  let clickCount: UInt64
}

protocol CursorBackend: AnyObject {
  func show(x: Double, y: Double, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  func move(
    x: Double,
    y: Double,
    durationMs: UInt64?,
    style: String?,
    appearance: CursorAppearancePayload?
  ) -> CursorStatePayload
  func click(x: Double?, y: Double?, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  func setAppearance(_ appearance: CursorAppearancePayload) -> CursorStatePayload
  func hide() -> CursorStatePayload
  func state() -> CursorStatePayload
}

final class FakeCursorBackend: CursorBackend {
  private var visible = false
  private var x: Double = 0
  private var y: Double = 0
  private var style = "arc"
  private var appearance = CursorAppearancePayload(color: "FF7246")
  private var clickCount: UInt64 = 0
  private(set) var lastDurationMs: UInt64?

  private func snapshot() -> CursorStatePayload {
    CursorStatePayload(
      visible: visible,
      x: x,
      y: y,
      style: style,
      appearance: appearance,
      clickCount: clickCount
    )
  }

  private func mergeAppearance(_ next: CursorAppearancePayload?) {
    guard let next else { return }
    appearance = CursorAppearancePayload(
      color: next.color ?? appearance.color ?? "FF7246",
      label: next.label,
      glyph: next.glyph,
      animation: next.animation
    )
  }

  func show(x: Double, y: Double, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  {
    self.visible = true
    self.x = x
    self.y = y
    if let style { self.style = style }
    mergeAppearance(appearance)
    return snapshot()
  }

  func move(
    x: Double,
    y: Double,
    durationMs: UInt64?,
    style: String?,
    appearance: CursorAppearancePayload?
  ) -> CursorStatePayload {
    self.visible = true
    self.x = x
    self.y = y
    self.lastDurationMs = durationMs
    if let style { self.style = style }
    mergeAppearance(appearance)
    return snapshot()
  }

  func click(x: Double?, y: Double?, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  {
    self.visible = true
    if let x, let y {
      self.x = x
      self.y = y
    }
    if let style { self.style = style }
    mergeAppearance(appearance)
    self.clickCount += 1
    return snapshot()
  }

  func setAppearance(_ appearance: CursorAppearancePayload) -> CursorStatePayload {
    mergeAppearance(appearance)
    return snapshot()
  }

  func hide() -> CursorStatePayload {
    self.visible = false
    return snapshot()
  }

  func state() -> CursorStatePayload {
    snapshot()
  }
}

private struct CursorStateResponse: Codable {
  let id: Int64
  let visible: Bool
  let x: Double
  let y: Double
  let style: String
  let appearance: CursorAppearancePayload
  let clickCount: UInt64
}

private struct CursorErrorResponse: Codable {
  let id: Int64?
  let error: String
  let reason: String?
  let msg: String
}

private struct HelloResponse: Codable {
  let id: Int64
  let version: Int
  let capabilities: [String]
}

struct AnnotationWireStyle: Codable, Equatable, Sendable {
  var colorHex: String
  var strokePt: Double
  var opacity: Double
}

enum AnnotationWireGeometry: Equatable, Sendable {
  case rect(x: Double, y: Double, w: Double, h: Double)
  case segment(x1: Double, y1: Double, x2: Double, y2: Double)
  case point(x: Double, y: Double)
  case polyline([[Double]])
}

struct AnnotationWireCommand: Equatable, Sendable {
  let annotationId: String
  let sessionId: String
  let layerId: String
  let revision: UInt64
  let shape: String
  let geometry: AnnotationWireGeometry
  let style: AnnotationWireStyle
  let ttlMs: UInt64?
}

struct AnnotationWireReceipt: Equatable, Sendable {
  let annotationId: String
  let layerId: String
  let revision: UInt64
  let deliveryState: String
  let count: Int
}

struct AnnotationWireState: Equatable, Sendable {
  let count: Int
  let panelVisible: Bool
}

protocol AnnotationBackend: AnyObject {
  func upsert(_ cmd: AnnotationWireCommand) throws -> AnnotationWireReceipt
  func remove(sessionId: String, layerId: String, annotationId: String) -> Bool
  func clear(sessionId: String, layerId: String?) -> Int
  func clearAll() -> Int
  func state(sessionId: String?, layerId: String?) -> AnnotationWireState
}

final class FakeAnnotationBackend: AnnotationBackend {
  private struct Entry {
    var cmd: AnnotationWireCommand
    var expiresAt: Date?
  }
  private var entries: [String: Entry] = [:]

  private func key(_ sessionId: String, _ layerId: String, _ id: String) -> String {
    "\(sessionId)\u{1F}\(layerId)\u{1F}\(id)"
  }

  private func pruneExpired(now: Date = Date()) {
    entries = entries.filter { _, entry in
      guard let exp = entry.expiresAt else { return true }
      return exp > now
    }
  }

  func upsert(_ cmd: AnnotationWireCommand) throws -> AnnotationWireReceipt {
    let now = Date()
    pruneExpired(now: now)
    let k = key(cmd.sessionId, cmd.layerId, cmd.annotationId)
    if let existing = entries[k], existing.cmd.revision >= cmd.revision {
      return AnnotationWireReceipt(
        annotationId: cmd.annotationId,
        layerId: cmd.layerId,
        revision: existing.cmd.revision,
        deliveryState: "ignoredStale",
        count: entries.count
      )
    }
    let expiresAt = cmd.ttlMs.map { now.addingTimeInterval(Double($0) / 1000.0) }
    entries[k] = Entry(cmd: cmd, expiresAt: expiresAt)
    return AnnotationWireReceipt(
      annotationId: cmd.annotationId,
      layerId: cmd.layerId,
      revision: cmd.revision,
      deliveryState: "applied",
      count: entries.count
    )
  }

  func remove(sessionId: String, layerId: String, annotationId: String) -> Bool {
    pruneExpired()
    return entries.removeValue(forKey: key(sessionId, layerId, annotationId)) != nil
  }

  func clear(sessionId: String, layerId: String?) -> Int {
    pruneExpired()
    let before = entries.count
    entries = entries.filter { _, entry in
      !(entry.cmd.sessionId == sessionId && (layerId == nil || entry.cmd.layerId == layerId))
    }
    return before - entries.count
  }

  func clearAll() -> Int {
    let count = entries.count
    entries.removeAll()
    return count
  }

  func state(sessionId: String?, layerId: String?) -> AnnotationWireState {
    pruneExpired()
    let matching = entries.values.filter { entry in
      (sessionId == nil || entry.cmd.sessionId == sessionId)
        && (layerId == nil || entry.cmd.layerId == layerId)
    }
    return AnnotationWireState(count: matching.count, panelVisible: !entries.isEmpty)
  }
}

private struct AnnotationReceiptResponse: Codable {
  let id: Int64
  let annotationId: String
  let layerId: String
  let revision: UInt64
  let deliveryState: String
  let count: Int
}

private struct AnnotationRemoveResponse: Codable {
  let id: Int64
  let removed: Bool
}

private struct AnnotationClearResponse: Codable {
  let id: Int64
  let cleared: Int
}

private struct AnnotationStateResponse: Codable {
  let id: Int64
  let count: Int
  let panelVisible: Bool
}

final class CursorRouter {
  private let backend: CursorBackend
  private let annotationBackend: AnnotationBackend?
  private let send: (Data) -> Void
  private let encoder: JSONEncoder

  init(
    backend: CursorBackend,
    annotationBackend: AnnotationBackend? = nil,
    send: @escaping (Data) -> Void = { _ in }
  ) {
    self.backend = backend
    self.annotationBackend = annotationBackend
    self.send = send
    let enc = JSONEncoder()
    enc.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    self.encoder = enc
  }

  func lineTooLong() {
    emit(encodeError(id: nil, code: "badRequest", reason: "lineTooLong", msg: "line too long"))
  }

  func handle(line: Data) {
    emit(route(line: line))
  }

  func route(line: Data) -> Data {
    guard let obj = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "not a JSON object")
    }
    guard let id = parseInt64(obj["id"]), id >= 0 else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "missing or invalid id")
    }
    guard let cmd = obj["cmd"] as? String else {
      return encodeError(id: id, code: "badRequest", reason: "badParams", msg: "missing cmd")
    }

    do {
      if cmd == "hello" {
        var caps = ["cursor"]
        if annotationBackend != nil { caps.append("annotation") }
        return encode(HelloResponse(id: id, version: 2, capabilities: caps))
      }
      if cmd.hasPrefix("annotation.") {
        return try routeAnnotation(id: id, cmd: cmd, obj: obj)
      }
      let state: CursorStatePayload
      switch cmd {
      case "show":
        let x = try parseFiniteDouble(obj["x"], name: "x")
        let y = try parseFiniteDouble(obj["y"], name: "y")
        let style = try parseStyle(obj["style"])
        let appearance = try CursorAppearancePayload.validated(from: obj["appearance"])
        state = backend.show(x: x, y: y, style: style, appearance: appearance)
      case "move":
        let x = try parseFiniteDouble(obj["x"], name: "x")
        let y = try parseFiniteDouble(obj["y"], name: "y")
        let durationMs = try parseDurationMs(obj["durationMs"])
        let style = try parseStyle(obj["style"])
        let appearance = try CursorAppearancePayload.validated(from: obj["appearance"])
        state = backend.move(
          x: x, y: y, durationMs: durationMs, style: style, appearance: appearance
        )
      case "click":
        let (x, y) = try parseOptionalPoint(obj["x"], obj["y"])
        let style = try parseStyle(obj["style"])
        let appearance = try CursorAppearancePayload.validated(from: obj["appearance"])
        state = backend.click(x: x, y: y, style: style, appearance: appearance)
      case "appearance":
        guard let appearance = try CursorAppearancePayload.validated(from: obj["appearance"]) else {
          throw CursorHelperError(code: "badRequest", msg: "appearance is required")
        }
        state = backend.setAppearance(appearance)
      case "hide":
        state = backend.hide()
      case "state":
        state = backend.state()
      default:
        throw CursorHelperError(code: "unsupported", msg: "unknown command", reason: nil)
      }
      return encode(
        CursorStateResponse(
          id: id,
          visible: state.visible,
          x: state.x,
          y: state.y,
          style: state.style,
          appearance: state.appearance,
          clickCount: state.clickCount
        )
      )
    } catch let e as CursorHelperError {
      return encodeError(id: id, code: e.code, reason: e.reason, msg: e.msg)
    } catch {
      return encodeError(id: id, code: "internal", reason: nil, msg: "cursor operation failed")
    }
  }

  private func parseFiniteDouble(_ raw: Any?, name: String) throws -> Double {
    guard let num = raw as? NSNumber, CFGetTypeID(num) != CFBooleanGetTypeID() else {
      throw CursorHelperError(code: "badRequest", msg: "\(name) must be a finite number")
    }
    let d = num.doubleValue
    guard d.isFinite else {
      throw CursorHelperError(code: "badRequest", msg: "\(name) must be a finite number")
    }
    return d
  }

  private func parseOptionalPoint(_ rawX: Any?, _ rawY: Any?) throws -> (Double?, Double?) {
    let hasX = rawX != nil && !(rawX is NSNull)
    let hasY = rawY != nil && !(rawY is NSNull)
    switch (hasX, hasY) {
    case (false, false):
      return (nil, nil)
    case (true, true):
      let x = try parseFiniteDouble(rawX, name: "x")
      let y = try parseFiniteDouble(rawY, name: "y")
      return (x, y)
    default:
      throw CursorHelperError(code: "badRequest", msg: "x and y must be supplied together")
    }
  }

  private func parseDurationMs(_ raw: Any?) throws -> UInt64? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let n = parseInt64(raw), n >= 0 else {
      throw CursorHelperError(code: "badRequest", msg: "durationMs must be a non-negative integer")
    }
    return UInt64(n)
  }

  private func parseStyle(_ raw: Any?) throws -> String? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let s = raw as? String, s == "arc" || s == "spring" || s == "straight" else {
      throw CursorHelperError(code: "badRequest", msg: "style must be arc|spring|straight")
    }
    return s
  }

  private func parseInt64(_ raw: Any?) -> Int64? {
    guard let num = raw as? NSNumber else { return nil }
    if CFGetTypeID(num) == CFBooleanGetTypeID() { return nil }
    let d = num.doubleValue
    guard d.isFinite, d.rounded() == d, d >= Double(Int64.min), d <= Double(Int64.max) else {
      return nil
    }
    return num.int64Value
  }

  private func routeAnnotation(id: Int64, cmd: String, obj: [String: Any]) throws -> Data {
    guard let ann = annotationBackend else {
      throw CursorHelperError(code: "unsupported", msg: "annotation backend not enabled", reason: nil)
    }
    switch cmd {
    case "annotation.draw", "annotation.update":
      let parsed = try parseAnnotationCommand(obj)
      let receipt = try ann.upsert(parsed)
      return encode(
        AnnotationReceiptResponse(
          id: id,
          annotationId: receipt.annotationId,
          layerId: receipt.layerId,
          revision: receipt.revision,
          deliveryState: receipt.deliveryState,
          count: receipt.count
        )
      )
    case "annotation.remove":
      let sessionId = try requireNonEmptyString(obj["sessionId"], name: "sessionId")
      let layerId = try requireNonEmptyString(obj["layerId"], name: "layerId")
      let annotationId = try requireNonEmptyString(obj["annotationId"], name: "annotationId")
      return encode(
        AnnotationRemoveResponse(
          id: id,
          removed: ann.remove(sessionId: sessionId, layerId: layerId, annotationId: annotationId)
        )
      )
    case "annotation.clear":
      let sessionId = try requireNonEmptyString(obj["sessionId"], name: "sessionId")
      let layerId = try optionalNonEmptyString(obj["layerId"], name: "layerId")
      return encode(AnnotationClearResponse(id: id, cleared: ann.clear(sessionId: sessionId, layerId: layerId)))
    case "annotation.clearAll":
      return encode(AnnotationClearResponse(id: id, cleared: ann.clearAll()))
    case "annotation.state":
      let sessionId = try optionalNonEmptyString(obj["sessionId"], name: "sessionId")
      let layerId = try optionalNonEmptyString(obj["layerId"], name: "layerId")
      let st = ann.state(sessionId: sessionId, layerId: layerId)
      return encode(AnnotationStateResponse(id: id, count: st.count, panelVisible: st.panelVisible))
    default:
      throw CursorHelperError(code: "unsupported", msg: "unknown annotation command", reason: nil)
    }
  }

  private func requireNonEmptyString(_ raw: Any?, name: String) throws -> String {
    guard let s = raw as? String, !s.isEmpty else {
      throw CursorHelperError(code: "badRequest", msg: "\(name) must be a non-empty string")
    }
    return s
  }

  private func optionalNonEmptyString(_ raw: Any?, name: String) throws -> String? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let s = raw as? String, !s.isEmpty else {
      throw CursorHelperError(code: "badRequest", msg: "\(name) must be a non-empty string")
    }
    return s
  }

  private func parseAnnotationCommand(_ obj: [String: Any]) throws -> AnnotationWireCommand {
    let annotationId = try requireNonEmptyString(obj["annotationId"], name: "annotationId")
    let sessionId = try requireNonEmptyString(obj["sessionId"], name: "sessionId")
    let layerId = try requireNonEmptyString(obj["layerId"], name: "layerId")
    guard let revRaw = parseInt64(obj["revision"]), revRaw >= 1 else {
      throw CursorHelperError(code: "badRequest", msg: "revision must be a positive integer")
    }
    let shape = try requireNonEmptyString(obj["shape"], name: "shape")
    guard let geoObj = obj["geometry"] as? [String: Any] else {
      throw CursorHelperError(code: "badRequest", msg: "geometry must be an object")
    }
    let geometry = try parseAnnotationGeometry(shape: shape, geoObj: geoObj)
    let style = try parseAnnotationStyle(obj["style"])
    let ttlMs: UInt64?
    if let rawTtl = obj["ttlMs"], !(rawTtl is NSNull) {
      guard let n = parseInt64(rawTtl), n > 0 else {
        throw CursorHelperError(code: "badRequest", msg: "ttlMs must be a positive integer")
      }
      ttlMs = UInt64(n)
    } else {
      ttlMs = nil
    }
    return AnnotationWireCommand(
      annotationId: annotationId,
      sessionId: sessionId,
      layerId: layerId,
      revision: UInt64(revRaw),
      shape: shape,
      geometry: geometry,
      style: style,
      ttlMs: ttlMs
    )
  }

  private func parseUnit(_ raw: Any?, name: String) throws -> Double {
    let v = try parseFiniteDouble(raw, name: name)
    if v >= 0.0 && v <= 1.0 { return v }
    if v >= -1e-9 && v <= 1.0 + 1e-9 { return min(1.0, max(0.0, v)) }
    throw CursorHelperError(code: "badRequest", msg: "\(name) must be within [0, 1]")
  }

  private func parseAnnotationGeometry(shape: String, geoObj: [String: Any]) throws -> AnnotationWireGeometry {
    switch shape {
    case "rectangle", "ellipse":
      let x = try parseUnit(geoObj["x"], name: "x")
      let y = try parseUnit(geoObj["y"], name: "y")
      let rawW = geoObj["w"] ?? geoObj["width"]
      let rawH = geoObj["h"] ?? geoObj["height"]
      let w = try parseFiniteDouble(rawW, name: "w")
      let h = try parseFiniteDouble(rawH, name: "h")
      guard w > 0, h > 0, x + w <= 1.0 + 1e-9, y + h <= 1.0 + 1e-9 else {
        throw CursorHelperError(code: "badRequest", msg: "invalid rectangle bounds")
      }
      return .rect(x: x, y: y, w: min(w, 1.0 - x), h: min(h, 1.0 - y))
    case "line", "underline", "arrow":
      let x1 = try parseUnit(geoObj["x1"], name: "x1")
      let y1 = try parseUnit(geoObj["y1"], name: "y1")
      let x2 = try parseUnit(geoObj["x2"], name: "x2")
      let y2 = try parseUnit(geoObj["y2"], name: "y2")
      return .segment(x1: x1, y1: y1, x2: x2, y2: y2)
    case "laser":
      let x = try parseUnit(geoObj["x"], name: "x")
      let y = try parseUnit(geoObj["y"], name: "y")
      return .point(x: x, y: y)
    case "freehand":
      guard let rawPts = geoObj["points"] as? [Any], rawPts.count >= 2, rawPts.count <= 512 else {
        throw CursorHelperError(code: "badRequest", msg: "freehand points must contain 2...512 points")
      }
      var pts: [[Double]] = []
      pts.reserveCapacity(rawPts.count)
      for item in rawPts {
        if let arr = item as? [Any], arr.count == 2 {
          pts.append([try parseUnit(arr[0], name: "x"), try parseUnit(arr[1], name: "y")])
        } else if let dict = item as? [String: Any] {
          pts.append([try parseUnit(dict["x"], name: "x"), try parseUnit(dict["y"], name: "y")])
        } else {
          throw CursorHelperError(code: "badRequest", msg: "invalid freehand point")
        }
      }
      return .polyline(pts)
    default:
      throw CursorHelperError(code: "badRequest", msg: "unsupported shape kind")
    }
  }

  private func parseAnnotationStyle(_ raw: Any?) throws -> AnnotationWireStyle {
    guard let raw, !(raw is NSNull) else {
      return AnnotationWireStyle(colorHex: "#FF453A", strokePt: 4.0, opacity: 1.0)
    }
    guard let dict = raw as? [String: Any] else {
      throw CursorHelperError(code: "badRequest", msg: "style must be an object")
    }
    var colorHex = "#FF453A"
    var extraAlpha = 1.0
    if let rawColor = dict["color"], !(rawColor is NSNull) {
      guard let s = rawColor as? String, s.hasPrefix("#") else {
        throw CursorHelperError(code: "badRequest", msg: "style.color must be #RRGGBB or #RRGGBBAA")
      }
      let hex = String(s.dropFirst())
      guard (hex.count == 6 || hex.count == 8), hex.allSatisfy(\.isHexDigit) else {
        throw CursorHelperError(code: "badRequest", msg: "style.color must be #RRGGBB or #RRGGBBAA")
      }
      colorHex = "#" + String(hex.prefix(6)).uppercased()
      if hex.count == 8, let alphaByte = UInt8(String(hex.suffix(2)), radix: 16) {
        extraAlpha = Double(alphaByte) / 255.0
      }
    }
    let strokePt: Double
    if let rawStroke = dict["strokePt"], !(rawStroke is NSNull) {
      strokePt = try parseFiniteDouble(rawStroke, name: "strokePt")
      guard strokePt > 0, strokePt <= 64 else {
        throw CursorHelperError(code: "badRequest", msg: "strokePt must be in (0, 64]")
      }
    } else {
      strokePt = 4.0
    }
    let baseOpacity: Double
    if let rawOp = dict["opacity"], !(rawOp is NSNull) {
      baseOpacity = try parseFiniteDouble(rawOp, name: "opacity")
      guard baseOpacity >= 0, baseOpacity <= 1 else {
        throw CursorHelperError(code: "badRequest", msg: "opacity must be within [0, 1]")
      }
    } else {
      baseOpacity = 1.0
    }
    return AnnotationWireStyle(
      colorHex: colorHex,
      strokePt: strokePt,
      opacity: baseOpacity * extraAlpha
    )
  }

  private func encode<T: Encodable>(_ value: T) -> Data {
    (try? encoder.encode(value))
      ?? Data("{\"error\":\"internal\",\"msg\":\"json encode failed\"}".utf8)
  }

  private func encodeError(id: Int64?, code: String, reason: String?, msg: String) -> Data {
    encode(CursorErrorResponse(id: id, error: code, reason: reason, msg: msg))
  }

  private func emit(_ payload: Data) {
    var line = payload
    line.append(0x0A)
    send(line)
  }
}

/// Splits stdin bytes into lines; a line over `maxLine` bytes is dropped (reported once) and the rest skipped.
struct LineSplitter {
  enum Item: Equatable { case line(Data), tooLong }
  let maxLine: Int
  private var buf = Data()
  private var skipping = false

  init(maxLine: Int = 64 * 1024) {
    self.maxLine = maxLine
  }

  mutating func feed(_ d: Data) -> [Item] {
    var out: [Item] = []
    for b in d {
      if b == 0x0A {
        if skipping {
          skipping = false
        } else {
          if buf.last == 0x0D { buf.removeLast() }
          if !buf.isEmpty { out.append(.line(buf)) }
        }
        buf.removeAll(keepingCapacity: true)
      } else if !skipping {
        buf.append(b)
        if buf.count > maxLine {
          out.append(.tooLong)
          buf.removeAll(keepingCapacity: true)
          skipping = true
        }
      }
    }
    return out
  }
}
