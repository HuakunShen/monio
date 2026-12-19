// monio-display-helper core: group `display` (G7) provider logic with NO capture API in this file.
// Line JSON over stdio, matched by "id" (host side: native/host/src/line_helper.rs, `HelperDisplay`):
//   {"id":1,"cmd":"displays"}  -> {"id":1,"displays":[{"id","x","y","w","h","pixelWidth","pixelHeight","scale","primary"}]}
//   {"id":2,"cmd":"trusted"}   -> {"id":2,"screenRecording":true|false}
//   {"id":3,"cmd":"capture","displayId":"1","region":{"x","y","w","h"},"format":"png|jpeg","maxBytes":N}
//        -> {"id":3,"format","width","height","dataB64"}  or  {"id":3,"error":"consentNeeded","reason":"screenRecordingNotGranted",...}
//
// REGION CONVENTION: whole PIXELS of the display's bitmap, local to the display, origin TOP-LEFT (y down), independent of
// the display's global position (a display left of the primary has a negative global x; its region still starts at 0,0).
// A region not fully inside the display is refused (`badRequest` + reason `regionOutsideDisplay`), never clamped.
//
// PERMISSIONS: this helper only READS the Screen Recording state (CGPreflight, in Permissions.swift) and refuses with
// `consentNeeded` before any capture API is touched. It never requests, prompts or edits a permission database.
import Foundation

struct HelperError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = nil
}

struct DisplayDesc: Equatable {
  let id: UInt32
  /// Global points, top-left origin (CGDisplayBounds): x < 0 for a display left of the primary.
  let x: Double, y: Double, w: Double, h: Double
  let pixelWidth: Int, pixelHeight: Int
  let primary: Bool
  var scale: Double { w > 0 ? Double(pixelWidth) / w : 1 }
}

struct PixelRegion: Equatable {
  let x: Int, y: Int, w: Int, h: Int
}

enum ImageFormat: String { case png, jpeg }

/// BGRA, premultiplied alpha first, 4 bytes per pixel, rows tightly packed.
struct RawImage: Equatable {
  let width: Int, height: Int
  let bgra: [UInt8]
}

/// What a platform capturer must provide. The real one (SCKDisplayCapturer.swift) is only constructed by main.swift.
protocol DisplayCapturer: AnyObject {
  func displays() throws -> [DisplayDesc]
  /// The pixels of `region` of `display` (already validated against the display's bitmap).
  func capture(display: DisplayDesc, region: PixelRegion) throws -> RawImage
}

protocol ScreenPermission {
  /// Read-only. Never prompts.
  func screenRecordingGranted() -> Bool
}

protocol ImageEncoder {
  func encode(_ image: RawImage, format: ImageFormat, quality: Double) throws -> Data
}

enum RegionMath {
  static let maxDim = 32_768
  static let maxPixels = 64 * 1024 * 1024

  /// THE bounds check (mirrors core/src/display.rs `resolve_region`). nil region = the whole display.
  static func validate(_ r: PixelRegion?, in d: DisplayDesc) throws -> PixelRegion {
    guard let r else { return PixelRegion(x: 0, y: 0, w: d.pixelWidth, h: d.pixelHeight) }
    if r.w <= 0 || r.h <= 0 { throw HelperError(code: "badRequest", msg: "region is empty", reason: "emptyRegion") }
    if r.w > maxDim || r.h > maxDim || r.w * r.h > maxPixels {
      throw HelperError(code: "resourceLimit", msg: "region is larger than the helper allows", reason: "regionTooLarge")
    }
    if r.x < 0 || r.y < 0 || r.x + r.w > d.pixelWidth || r.y + r.h > d.pixelHeight {
      throw HelperError(code: "badRequest", msg: "region is not fully inside the display", reason: "regionOutsideDisplay")
    }
    return r
  }

  /// Display-local PIXELS to display-local POINTS (what ScreenCaptureKit's `sourceRect` takes): divide by the scale.
  /// A 2x Retina region (2000,1500,10,8) is (1000,750,5,4) points. The global origin of the display plays no part.
  static func sourceRectPoints(_ r: PixelRegion, scale: Double) -> (x: Double, y: Double, w: Double, h: Double) {
    (Double(r.x) / scale, Double(r.y) / scale, Double(r.w) / scale, Double(r.h) / scale)
  }

  /// Output bitmap size in pixels for a display of `points` at `scale` (rounded, never zero).
  static func pixelSize(points: Double, scale: Double) -> Int { max(1, Int((points * scale).rounded())) }

  /// Pure crop of a full BGRA bitmap (for capturers that can only return a whole display, and for tests).
  static func crop(_ full: RawImage, to r: PixelRegion) throws -> RawImage {
    guard r.x >= 0, r.y >= 0, r.w > 0, r.h > 0, r.x + r.w <= full.width, r.y + r.h <= full.height else {
      throw HelperError(code: "badRequest", msg: "region is not fully inside the image", reason: "regionOutsideDisplay")
    }
    var out = [UInt8](); out.reserveCapacity(r.w * r.h * 4)
    for row in r.y..<(r.y + r.h) {
      let s = (row * full.width + r.x) * 4
      out.append(contentsOf: full.bgra[s..<(s + r.w * 4)])
    }
    return RawImage(width: r.w, height: r.h, bgra: out)
  }
}

final class DisplayHelperCore {
  private let capturer: DisplayCapturer
  private let permission: ScreenPermission
  private let encoder: ImageEncoder
  private let send: (Data) -> Void
  private let binarySend: ((UInt64, Data) throws -> Void)?

  init(
    capturer: DisplayCapturer,
    permission: ScreenPermission,
    encoder: ImageEncoder,
    send: @escaping (Data) -> Void,
    binarySend: ((UInt64, Data) throws -> Void)? = nil
  ) {
    self.capturer = capturer
    self.permission = permission
    self.encoder = encoder
    self.send = send
    self.binarySend = binarySend
  }

  func lineTooLong() { emit(["error": "badRequest", "msg": "line too long"]) }

  func handle(line: Data) {
    guard let o = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any], let id = o["id"] as? Int else {
      return emit(["error": "badRequest", "msg": "not a command"])
    }
    do { emit(try run(o).merging(["id": id]) { a, _ in a }) }
    catch let e as HelperError {
      var r: [String: Any] = ["id": id, "error": e.code, "msg": e.msg]
      if let reason = e.reason { r["reason"] = reason }
      emit(r)
    } catch { emit(["id": id, "error": "internal", "msg": "capture failed"]) }
  }

  private func run(_ o: [String: Any]) throws -> [String: Any] {
    switch o["cmd"] as? String {
    case "hello":
      var caps = ["display.capture"]
      if binarySend != nil { caps.append("display.snapshot.v1") }
      return ["version": 2, "capabilities": caps, "encodings": ["png", "bgra8-premul"]]
    case "displays":
      return ["displays": try capturer.displays().map(Self.json)]
    case "trusted":
      return ["screenRecording": permission.screenRecordingGranted()]
    case "capture":
      return try capture(o)
    case "snapshot":
      return try snapshot(o)
    default:
      throw HelperError(code: "unsupported", msg: "unknown command")
    }
  }

  private func snapshot(_ o: [String: Any]) throws -> [String: Any] {
    guard let binarySend else {
      throw HelperError(code: "unsupported", msg: "binary v2 mode not enabled")
    }
    guard let reqNum = o["requestId"] as? NSNumber else {
      throw HelperError(code: "badRequest", msg: "requestId must be an unsigned integer")
    }
    let reqId = reqNum.uint64Value
    guard let idText = o["displayId"] as? String, let id = UInt32(idText) else {
      throw HelperError(code: "badRequest", msg: "displayId must be a numeric string")
    }
    let encStr = (o["encoding"] as? String) ?? "png"
    guard encStr == "png" || encStr == "bgra8-premul" else {
      throw HelperError(code: "badRequest", msg: "encoding must be png or bgra8-premul", reason: "badFormat")
    }
    let maxBytes = (o["maxBytes"] as? Int) ?? (160 * 1024 * 1024)
    guard maxBytes > 0 else { throw HelperError(code: "badRequest", msg: "maxBytes must be positive", reason: "badMaxBytes") }
    var region: PixelRegion?
    if let r = o["region"] as? [String: Any] {
      guard let x = r["x"] as? Int, let y = r["y"] as? Int, let w = r["w"] as? Int, let h = r["h"] as? Int else {
        throw HelperError(code: "badRequest", msg: "region must be whole pixels", reason: "badRegion")
      }
      region = PixelRegion(x: x, y: y, w: w, h: h)
    }
    guard let display = try capturer.displays().first(where: { $0.id == id }) else {
      throw HelperError(code: "notFound", msg: "no display with this id", reason: "unknownDisplay")
    }
    let r = try RegionMath.validate(region, in: display)
    guard permission.screenRecordingGranted() else {
      throw HelperError(code: "consentNeeded", msg: "Screen Recording is not granted to this helper; it never asks for it",
                        reason: "screenRecordingNotGranted")
    }
    let tsNs = DispatchTime.now().uptimeNanoseconds
    let image = try capturer.capture(display: display, region: r)
    guard image.width == r.w, image.height == r.h, image.bgra.count == r.w * r.h * 4 else {
      throw HelperError(code: "internal", msg: "capturer returned an image of another size")
    }
    let payload: Data
    if encStr == "bgra8-premul" {
      payload = Data(image.bgra)
    } else {
      payload = try encoder.encode(image, format: .png, quality: 1)
    }
    guard payload.count <= maxBytes else {
      throw HelperError(code: "resourceLimit", msg: "snapshot exceeds maxBytes", reason: "maxBytesExceeded")
    }
    try binarySend(reqId, payload)
    return [
      "requestId": reqId,
      "encoding": encStr,
      "width": image.width,
      "height": image.height,
      "stride": image.width * 4,
      "colorSpace": "sRGB",
      "length": payload.count,
      "capturedAtMonotonicNs": String(tsNs),
    ]
  }

  private func capture(_ o: [String: Any]) throws -> [String: Any] {
    guard let idText = o["displayId"] as? String, let id = UInt32(idText) else {
      throw HelperError(code: "badRequest", msg: "displayId must be a numeric string")
    }
    let format = ImageFormat(rawValue: (o["format"] as? String) ?? "png")
    guard let format else { throw HelperError(code: "badRequest", msg: "format must be png or jpeg") }
    let maxBytes = (o["maxBytes"] as? Int) ?? 180_000
    guard maxBytes > 0 else { throw HelperError(code: "badRequest", msg: "maxBytes must be positive") }
    var region: PixelRegion?
    if let r = o["region"] as? [String: Any] {
      guard let x = r["x"] as? Int, let y = r["y"] as? Int, let w = r["w"] as? Int, let h = r["h"] as? Int else {
        throw HelperError(code: "badRequest", msg: "region must be whole pixels", reason: "badRegion")
      }
      region = PixelRegion(x: x, y: y, w: w, h: h)
    }
    guard let display = try capturer.displays().first(where: { $0.id == id }) else {
      throw HelperError(code: "notFound", msg: "no display with this id")
    }
    let r = try RegionMath.validate(region, in: display)
    // Read-only preflight BEFORE any capture API: a missing grant is a typed refusal, never a prompt.
    guard permission.screenRecordingGranted() else {
      throw HelperError(code: "consentNeeded", msg: "Screen Recording is not granted to this helper; it never asks for it",
                        reason: "screenRecordingNotGranted")
    }
    let image = try capturer.capture(display: display, region: r)
    guard image.width == r.w, image.height == r.h, image.bgra.count == r.w * r.h * 4 else {
      throw HelperError(code: "internal", msg: "capturer returned an image of another size")
    }
    let data = try Self.fit(image, format: format, maxBytes: maxBytes, encoder: encoder)
    return ["format": format.rawValue, "width": image.width, "height": image.height, "dataB64": data.base64EncodedString()]
  }

  /// PNG: one try. JPEG: lower the quality until it fits. Nothing fits: `resourceLimit` (the host reports maxBytesExceeded).
  static func fit(_ image: RawImage, format: ImageFormat, maxBytes: Int, encoder: ImageEncoder) throws -> Data {
    let qualities: [Double] = format == .png ? [1] : [0.85, 0.6, 0.4, 0.25, 0.1]
    for q in qualities {
      let d = try encoder.encode(image, format: format, quality: q)
      if d.count <= maxBytes { return d }
    }
    throw HelperError(code: "resourceLimit", msg: "image is larger than maxBytes", reason: "maxBytesExceeded")
  }

  static func json(_ d: DisplayDesc) -> [String: Any] {
    ["id": String(d.id), "x": d.x, "y": d.y, "w": d.w, "h": d.h, "pixelWidth": d.pixelWidth, "pixelHeight": d.pixelHeight,
     "scale": d.scale, "primary": d.primary]
  }

  private func emit(_ o: [String: Any]) {
    guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
    send(d + Data([10]))
  }
}

/// Splits stdin bytes into lines; a line over `maxLine` bytes is dropped (reported once) and the rest of it skipped.
struct LineSplitter {
  enum Item: Equatable { case line(Data), tooLong }
  let maxLine: Int
  private var buf = Data()
  private var skipping = false
  init(maxLine: Int = 64 * 1024) { self.maxLine = maxLine }
  mutating func feed(_ d: Data) -> [Item] {
    var out: [Item] = []
    for b in d {
      if b == 10 {
        if skipping { skipping = false } else if !buf.isEmpty { out.append(.line(buf)) }
        buf.removeAll(keepingCapacity: true)
      } else if !skipping {
        buf.append(b)
        if buf.count > maxLine { out.append(.tooLong); buf.removeAll(keepingCapacity: true); skipping = true }
      }
    }
    return out
  }
}
