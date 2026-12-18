// monio-cursor-helper core (G8): pure NDJSON protocol router, bounds validation, and test fixture backend.
// Line JSON over stdio, matched by "id" (host side: native/host/src/cursor.rs):
//   {"id": 1, "cmd": "show", "x": 100, "y": 200, "style": "arc", "appearance": {...}}
//   {"id": 2, "cmd": "move", "x": 300, "y": 400, "durationMs": 250, "style": "spring"}
//   {"id": 3, "cmd": "click", "x": 300, "y": 400}  (or without x/y)
//   {"id": 4, "cmd": "appearance", "appearance": {"color": "7EAFFF", "label": "Clicking"}}
//   {"id": 5, "cmd": "hide"}
//   {"id": 6, "cmd": "state"}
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

final class CursorRouter {
  private let backend: CursorBackend
  private let send: (Data) -> Void
  private let encoder: JSONEncoder

  init(backend: CursorBackend, send: @escaping (Data) -> Void = { _ in }) {
    self.backend = backend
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
