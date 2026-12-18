// monio-window-manage-helper core: pure NDJSON protocol router, parameter validation, and test fixture backend.
// Line JSON over stdio, matched by "id" (host side: native/host/src/line_helper.rs):
//   {"id": 1, "cmd": "trusted"} -> {"id": 1, "accessibility": true|false}
//   {"id": 2, "cmd": "focus", "windowId": "123", "pid": 456}
//   {"id": 3, "cmd": "setFrame", "windowId": "123", "pid": 456, "frame": {"x": 0, "y": 0, "w": 800, "h": 600}}
//   {"id": 4, "cmd": "launchApp", "bundleId": "com.apple.TextEdit"}
//   {"id": 5, "cmd": "killApp", "pid": 456, "force": false}
// Never prompts for permissions: only reads AXIsProcessTrusted() via WindowManageBackend.
import Foundation

struct WindowManageError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = nil
}

struct WindowManageFrame: Codable, Equatable {
  let x: Double
  let y: Double
  let w: Double
  let h: Double
}

struct WindowManageResult: Codable, Equatable {
  let op: String
  let ok: Bool
  let windowId: String?
  let pid: Int32?
  let bundleId: String?
  let frame: WindowManageFrame?
  let launched: Bool?
  let terminated: Bool?
}

protocol WindowManageBackend: AnyObject {
  /// Read-only Accessibility trust check. Must never show any OS prompt.
  func isTrusted() -> Bool
  func focusWindow(windowId: String?, pid: Int32?) throws -> WindowManageResult
  func setWindowFrame(windowId: String, pid: Int32?, frame: WindowManageFrame) throws -> WindowManageResult
  func launchApp(bundleId: String?, appPath: String?) throws -> WindowManageResult
  func killApp(pid: Int32?, bundleId: String?, force: Bool) throws -> WindowManageResult
}

final class FakeWindowManageBackend: WindowManageBackend {
  struct FakeWindow {
    var id: String
    var pid: Int32
    var frame: WindowManageFrame
    var focused: Bool
  }

  struct FakeApp {
    var pid: Int32
    var bundleId: String
    var appPath: String
  }

  var trusted: Bool
  var windows: [String: FakeWindow]
  var appsByPid: [Int32: FakeApp]
  var nextPid: Int32 = 5000
  private(set) var calls: [String] = []

  init(
    trusted: Bool = true,
    windows: [FakeWindow] = [
      FakeWindow(id: "100", pid: 4101, frame: WindowManageFrame(x: 80, y: 100, w: 320, h: 240), focused: false),
      FakeWindow(id: "101", pid: 4102, frame: WindowManageFrame(x: 440, y: 100, w: 640, h: 480), focused: false),
    ],
    apps: [FakeApp] = [
      FakeApp(pid: 4101, bundleId: "com.monio.fixtureone", appPath: "/Applications/FixtureOne.app"),
      FakeApp(pid: 4102, bundleId: "com.monio.fixturetwo", appPath: "/Applications/FixtureTwo.app"),
    ]
  ) {
    self.trusted = trusted
    self.windows = Dictionary(uniqueKeysWithValues: windows.map { ($0.id, $0) })
    self.appsByPid = Dictionary(uniqueKeysWithValues: apps.map { ($0.pid, $0) })
  }

  func isTrusted() -> Bool { trusted }

  func focusWindow(windowId: String?, pid: Int32?) throws -> WindowManageResult {
    calls.append("focus")
    guard trusted else {
      throw WindowManageError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    if let wid = windowId {
      guard var win = windows[wid] else {
        throw WindowManageError(code: "notFound", msg: "window \(wid) not found", reason: "targetNotFound")
      }
      if let p = pid, win.pid != p {
        throw WindowManageError(code: "notFound", msg: "window \(wid) does not belong to pid \(p)", reason: "targetNotFound")
      }
      for key in windows.keys { windows[key]?.focused = false }
      win.focused = true
      windows[wid] = win
      return WindowManageResult(
        op: "focus",
        ok: true,
        windowId: wid,
        pid: win.pid,
        bundleId: appsByPid[win.pid]?.bundleId,
        frame: nil,
        launched: nil,
        terminated: nil
      )
    }
    guard let pid = pid, let app = appsByPid[pid] else {
      throw WindowManageError(code: "notFound", msg: "application pid not found", reason: "targetNotFound")
    }
    return WindowManageResult(
      op: "focus",
      ok: true,
      windowId: nil,
      pid: app.pid,
      bundleId: app.bundleId,
      frame: nil,
      launched: nil,
      terminated: nil
    )
  }

  func setWindowFrame(windowId: String, pid: Int32?, frame: WindowManageFrame) throws -> WindowManageResult {
    calls.append("setFrame")
    guard trusted else {
      throw WindowManageError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    guard var win = windows[windowId] else {
      throw WindowManageError(code: "notFound", msg: "window \(windowId) not found", reason: "targetNotFound")
    }
    if let p = pid, win.pid != p {
      throw WindowManageError(code: "notFound", msg: "window \(windowId) does not belong to pid \(p)", reason: "targetNotFound")
    }
    win.frame = frame
    windows[windowId] = win
    return WindowManageResult(
      op: "setFrame",
      ok: true,
      windowId: windowId,
      pid: win.pid,
      bundleId: appsByPid[win.pid]?.bundleId,
      frame: frame,
      launched: nil,
      terminated: nil
    )
  }

  func launchApp(bundleId: String?, appPath: String?) throws -> WindowManageResult {
    calls.append("launchApp")
    if let appPath, appPath.contains("Missing") {
      throw WindowManageError(code: "notFound", msg: "application not found at \(appPath)", reason: "targetNotFound")
    }
    if let bundleId, bundleId.contains("missing") {
      throw WindowManageError(code: "notFound", msg: "application \(bundleId) not found", reason: "targetNotFound")
    }
    nextPid += 1
    let resolvedBundle = bundleId ?? "com.monio.launched.\(nextPid)"
    let resolvedPath = appPath ?? "/Applications/\(resolvedBundle).app"
    appsByPid[nextPid] = FakeApp(pid: nextPid, bundleId: resolvedBundle, appPath: resolvedPath)
    return WindowManageResult(
      op: "launchApp",
      ok: true,
      windowId: nil,
      pid: nextPid,
      bundleId: resolvedBundle,
      frame: nil,
      launched: true,
      terminated: nil
    )
  }

  func killApp(pid: Int32?, bundleId: String?, force: Bool) throws -> WindowManageResult {
    calls.append("killApp")
    if let pid {
      guard let app = appsByPid[pid] else {
        throw WindowManageError(code: "notFound", msg: "process \(pid) not found", reason: "targetNotFound")
      }
      if let bid = bundleId, app.bundleId != bid {
        throw WindowManageError(code: "notFound", msg: "pid \(pid) does not match bundleId", reason: "targetNotFound")
      }
      appsByPid.removeValue(forKey: pid)
      for (wid, w) in windows where w.pid == pid { windows.removeValue(forKey: wid) }
      return WindowManageResult(
        op: "killApp",
        ok: true,
        windowId: nil,
        pid: pid,
        bundleId: app.bundleId,
        frame: nil,
        launched: nil,
        terminated: true
      )
    }
    guard let bundleId else {
      throw WindowManageError(code: "badRequest", msg: "killApp requires pid or bundleId", reason: "badParams")
    }
    let matches = appsByPid.values.filter { $0.bundleId == bundleId }
    guard let first = matches.first else {
      throw WindowManageError(code: "notFound", msg: "application \(bundleId) not running", reason: "targetNotFound")
    }
    for app in matches {
      appsByPid.removeValue(forKey: app.pid)
      for (wid, w) in windows where w.pid == app.pid { windows.removeValue(forKey: wid) }
    }
    _ = force
    return WindowManageResult(
      op: "killApp",
      ok: true,
      windowId: nil,
      pid: first.pid,
      bundleId: bundleId,
      frame: nil,
      launched: nil,
      terminated: true
    )
  }
}

private struct TrustedResponse: Codable {
  let id: Int64
  let accessibility: Bool
}

private struct ManageWireResponse: Codable {
  let id: Int64
  let op: String
  let ok: Bool
  let windowId: String?
  let pid: Int32?
  let bundleId: String?
  let frame: WindowManageFrame?
  let launched: Bool?
  let terminated: Bool?
}

private struct ManageErrorResponse: Codable {
  let id: Int64?
  let error: String
  let reason: String?
  let msg: String
}

final class WindowManageRouter {
  private let backend: WindowManageBackend
  private let send: (Data) -> Void
  private let encoder: JSONEncoder

  init(backend: WindowManageBackend, send: @escaping (Data) -> Void = { _ in }) {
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
      switch cmd {
      case "trusted":
        return encode(TrustedResponse(id: id, accessibility: backend.isTrusted()))
      case "focus":
        let wid = try parseOptionalString(obj["windowId"] ?? obj["window"], field: "windowId")
        let pid = try parseOptionalPid(obj["pid"])
        guard wid != nil || pid != nil else {
          throw WindowManageError(code: "badRequest", msg: "focus requires windowId or pid", reason: "badParams")
        }
        guard backend.isTrusted() else {
          throw WindowManageError(
            code: "consentNeeded",
            msg: "Accessibility is not granted to this helper; it never prompts",
            reason: "accessibilityNotGranted"
          )
        }
        let res = try backend.focusWindow(windowId: wid, pid: pid)
        return encodeResult(id: id, res: res)
      case "setFrame":
        guard let wid = try parseOptionalString(obj["windowId"] ?? obj["window"], field: "windowId") else {
          throw WindowManageError(code: "badRequest", msg: "setFrame requires windowId", reason: "badParams")
        }
        let pid = try parseOptionalPid(obj["pid"])
        let frame = try parseFrame(obj["frame"])
        guard backend.isTrusted() else {
          throw WindowManageError(
            code: "consentNeeded",
            msg: "Accessibility is not granted to this helper; it never prompts",
            reason: "accessibilityNotGranted"
          )
        }
        let res = try backend.setWindowFrame(windowId: wid, pid: pid, frame: frame)
        return encodeResult(id: id, res: res)
      case "launchApp":
        let bundleId = try parseOptionalString(obj["bundleId"], field: "bundleId")
        let appPath = try parseOptionalString(obj["appPath"], field: "appPath")
        guard bundleId != nil || appPath != nil else {
          throw WindowManageError(code: "badRequest", msg: "launchApp requires bundleId or appPath", reason: "badParams")
        }
        let res = try backend.launchApp(bundleId: bundleId, appPath: appPath)
        return encodeResult(id: id, res: res)
      case "killApp":
        let pid = try parseOptionalPid(obj["pid"])
        let bundleId = try parseOptionalString(obj["bundleId"], field: "bundleId")
        let force = try parseOptionalBool(obj["force"], field: "force") ?? false
        guard pid != nil || bundleId != nil else {
          throw WindowManageError(code: "badRequest", msg: "killApp requires pid or bundleId", reason: "badParams")
        }
        let res = try backend.killApp(pid: pid, bundleId: bundleId, force: force)
        return encodeResult(id: id, res: res)
      default:
        throw WindowManageError(code: "unsupported", msg: "unknown command")
      }
    } catch let e as WindowManageError {
      return encodeError(id: id, code: e.code, reason: e.reason, msg: e.msg)
    } catch {
      return encodeError(id: id, code: "internal", reason: nil, msg: "window manage operation failed")
    }
  }

  private func encodeResult(id: Int64, res: WindowManageResult) -> Data {
    encode(
      ManageWireResponse(
        id: id,
        op: res.op,
        ok: res.ok,
        windowId: res.windowId,
        pid: res.pid,
        bundleId: res.bundleId,
        frame: res.frame,
        launched: res.launched,
        terminated: res.terminated
      )
    )
  }

  private func parseOptionalString(_ raw: Any?, field: String) throws -> String? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let s = raw as? String, !s.isEmpty else {
      throw WindowManageError(code: "badRequest", msg: "\(field) must be a non-empty string", reason: "badParams")
    }
    return s
  }

  private func parseOptionalPid(_ raw: Any?) throws -> Int32? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let n = parseInt64(raw), n > 0, n <= Int64(Int32.max) else {
      throw WindowManageError(code: "badRequest", msg: "pid must be a positive integer", reason: "badParams")
    }
    return Int32(n)
  }

  private func parseOptionalBool(_ raw: Any?, field: String) throws -> Bool? {
    guard let raw, !(raw is NSNull) else { return nil }
    guard let num = raw as? NSNumber, CFGetTypeID(num) == CFBooleanGetTypeID() else {
      throw WindowManageError(code: "badRequest", msg: "\(field) must be a boolean", reason: "badParams")
    }
    return num.boolValue
  }

  private func parseFrame(_ raw: Any?) throws -> WindowManageFrame {
    guard let obj = raw as? [String: Any] else {
      throw WindowManageError(code: "badRequest", msg: "frame must be {x,y,w,h}", reason: "badParams")
    }
    let x = try parseFiniteDouble(obj["x"], field: "frame.x")
    let y = try parseFiniteDouble(obj["y"], field: "frame.y")
    let w = try parseFiniteDouble(obj["w"], field: "frame.w")
    let h = try parseFiniteDouble(obj["h"], field: "frame.h")
    guard w > 0, h > 0 else {
      throw WindowManageError(code: "badRequest", msg: "frame width and height must be > 0", reason: "badParams")
    }
    return WindowManageFrame(x: x, y: y, w: w, h: h)
  }

  private func parseFiniteDouble(_ raw: Any?, field: String) throws -> Double {
    guard let num = raw as? NSNumber, CFGetTypeID(num) != CFBooleanGetTypeID() else {
      throw WindowManageError(code: "badRequest", msg: "\(field) must be a number", reason: "badParams")
    }
    let d = num.doubleValue
    guard d.isFinite else {
      throw WindowManageError(code: "badRequest", msg: "\(field) must be finite", reason: "badParams")
    }
    return d
  }

  private func parseInt64(_ raw: Any?) -> Int64? {
    guard let num = raw as? NSNumber else { return nil }
    if CFGetTypeID(num) == CFBooleanGetTypeID() { return nil }
    let d = num.doubleValue
    guard d.isFinite, d.rounded() == d, d >= Double(Int64.min), d <= Double(Int64.max) else { return nil }
    return num.int64Value
  }

  private func encode<T: Encodable>(_ value: T) -> Data {
    (try? encoder.encode(value)) ?? Data("{\"error\":\"internal\",\"msg\":\"json encode failed\"}".utf8)
  }

  private func encodeError(id: Int64?, code: String, reason: String?, msg: String) -> Data {
    encode(ManageErrorResponse(id: id, error: code, reason: reason, msg: msg))
  }

  private func emit(_ payload: Data) {
    var line = payload
    line.append(0x0A)
    send(line)
  }
}

/// Splits stdin bytes into lines; a line over `maxLine` bytes is dropped (reported once) and the rest of it skipped.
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
