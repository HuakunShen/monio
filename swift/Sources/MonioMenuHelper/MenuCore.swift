// monio-menu-helper core (G6): pure NDJSON protocol router, bounds enforcement, and test fixture backend.
// Line JSON over stdio, matched by "id" (host side: native/host/src/line_helper.rs):
//   {"id": 1, "cmd": "trusted"} -> {"id": 1, "accessibility": true|false}
//   {"id": 2, "cmd": "list", "pid": 123, "maxDepth": 6} -> {"id": 2, "menus": [MenuItemDesc]}
//   {"id": 3, "cmd": "invoke", "pid": 123, "path": ["File", "Save"]} -> {"id": 3, "invoked": true, "path": ["File", "Save"], "title": "Save"}
//   Refusals: {"id": N, "error": "consentNeeded"|"badRequest"|"conflict"|"notFound"|"unsupported"|"internal", "reason": "...", "msg": "..."}
// Never prompts for permissions: only reads AXIsProcessTrusted() via MenuBackend.
import Foundation

struct HelperError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = nil
}

struct MenuItemDesc: Codable, Equatable {
  let title: String
  let path: [String]
  let enabled: Bool
  let shortcut: String?
  let children: [MenuItemDesc]
}

struct MenuInvokeResult: Codable, Equatable {
  let invoked: Bool
  let path: [String]
  let title: String
}

enum MenuLimits {
  static let defaultMaxDepth = 6
  static let maxDepthCeiling = 6
  static let maxNodeCount = 1024

  static func bound(
    _ roots: [MenuItemDesc],
    maxDepth: Int,
    maxNodes: Int = maxNodeCount
  ) -> [MenuItemDesc] {
    let depthLimit = min(max(1, maxDepth), maxDepthCeiling)
    var remaining = max(0, maxNodes)
    var out: [MenuItemDesc] = []
    for root in roots {
      if remaining <= 0 { break }
      if let bounded = boundNode(root, depth: 1, maxDepth: depthLimit, remaining: &remaining) {
        out.append(bounded)
      }
    }
    return out
  }

  private static func boundNode(
    _ item: MenuItemDesc,
    depth: Int,
    maxDepth: Int,
    remaining: inout Int
  ) -> MenuItemDesc? {
    guard remaining > 0 else { return nil }
    remaining -= 1
    var boundedChildren: [MenuItemDesc] = []
    if depth < maxDepth && remaining > 0 {
      for child in item.children {
        if remaining <= 0 { break }
        if let bounded = boundNode(child, depth: depth + 1, maxDepth: maxDepth, remaining: &remaining) {
          boundedChildren.append(bounded)
        }
      }
    }
    return MenuItemDesc(
      title: item.title,
      path: item.path,
      enabled: item.enabled,
      shortcut: item.shortcut,
      children: boundedChildren
    )
  }
}

protocol MenuBackend: AnyObject {
  /// Read-only Accessibility trust check. Must never show any OS prompt.
  func isTrusted() -> Bool
  func listMenus(pid: Int32, maxDepth: Int) throws -> [MenuItemDesc]
  func invokeMenu(pid: Int32, path: [String]) throws -> MenuInvokeResult
}

final class FakeMenuBackend: MenuBackend {
  var trusted: Bool
  var menusByPid: [Int32: [MenuItemDesc]]
  private(set) var listCallCount = 0
  private(set) var invokeCallCount = 0
  private(set) var invokedPaths: [(pid: Int32, path: [String])] = []

  init(trusted: Bool = true, menusByPid: [Int32: [MenuItemDesc]] = FakeMenuBackend.defaultMenusByPid()) {
    self.trusted = trusted
    self.menusByPid = menusByPid
  }

  func isTrusted() -> Bool { trusted }

  func listMenus(pid: Int32, maxDepth: Int) throws -> [MenuItemDesc] {
    listCallCount += 1
    guard trusted else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    guard let menus = menusByPid[pid] else {
      throw HelperError(code: "notFound", msg: "application pid \(pid) not found", reason: "targetNotFound")
    }
    return MenuLimits.bound(menus, maxDepth: maxDepth)
  }

  func invokeMenu(pid: Int32, path: [String]) throws -> MenuInvokeResult {
    invokeCallCount += 1
    guard trusted else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    guard !path.isEmpty, path.allSatisfy({ !$0.isEmpty }) else {
      throw HelperError(code: "badRequest", msg: "path must be a non-empty array of menu titles", reason: "badParams")
    }
    guard let roots = menusByPid[pid] else {
      throw HelperError(code: "notFound", msg: "application pid \(pid) not found", reason: "targetNotFound")
    }

    var candidates = roots
    var current: MenuItemDesc?
    for segment in path {
      guard let match = candidates.first(where: { $0.title == segment }) else {
        throw HelperError(
          code: "notFound",
          msg: "menu item not found: \(path.joined(separator: " > "))",
          reason: "targetNotFound"
        )
      }
      guard match.enabled else {
        throw HelperError(
          code: "conflict",
          msg: "menu item is disabled: \(match.title)",
          reason: "wrongState"
        )
      }
      current = match
      candidates = match.children
    }

    guard let target = current else {
      throw HelperError(code: "notFound", msg: "menu item not found", reason: "targetNotFound")
    }
    invokedPaths.append((pid: pid, path: target.path))
    return MenuInvokeResult(invoked: true, path: target.path, title: target.title)
  }

  static func defaultMenusByPid() -> [Int32: [MenuItemDesc]] {
    let fileMenu = MenuItemDesc(
      title: "File",
      path: ["File"],
      enabled: true,
      shortcut: nil,
      children: [
        MenuItemDesc(title: "New", path: ["File", "New"], enabled: true, shortcut: "Cmd+N", children: []),
        MenuItemDesc(
          title: "Open Recent",
          path: ["File", "Open Recent"],
          enabled: true,
          shortcut: nil,
          children: [
            MenuItemDesc(
              title: "document.txt",
              path: ["File", "Open Recent", "document.txt"],
              enabled: true,
              shortcut: nil,
              children: []
            ),
            MenuItemDesc(
              title: "Clear Menu",
              path: ["File", "Open Recent", "Clear Menu"],
              enabled: true,
              shortcut: nil,
              children: []
            ),
          ]
        ),
        MenuItemDesc(title: "Save", path: ["File", "Save"], enabled: true, shortcut: "Cmd+S", children: []),
        MenuItemDesc(title: "Export...", path: ["File", "Export..."], enabled: false, shortcut: nil, children: []),
      ]
    )
    let editMenu = MenuItemDesc(
      title: "Edit",
      path: ["Edit"],
      enabled: true,
      shortcut: nil,
      children: [
        MenuItemDesc(title: "Undo", path: ["Edit", "Undo"], enabled: true, shortcut: "Cmd+Z", children: []),
        MenuItemDesc(title: "Redo", path: ["Edit", "Redo"], enabled: false, shortcut: "Shift+Cmd+Z", children: []),
        MenuItemDesc(title: "Copy", path: ["Edit", "Copy"], enabled: true, shortcut: "Cmd+C", children: []),
      ]
    )
    return [100: [fileMenu, editMenu]]
  }
}

private struct MenuTrustedResponse: Codable {
  let id: Int64
  let accessibility: Bool
}

private struct MenuListResponse: Codable {
  let id: Int64
  let menus: [MenuItemDesc]
}

private struct MenuInvokeResponse: Codable {
  let id: Int64
  let invoked: Bool
  let path: [String]
  let title: String
}

private struct MenuErrorResponse: Codable {
  let id: Int64?
  let error: String
  let reason: String?
  let msg: String
}

final class MenuRouter {
  private let backend: MenuBackend
  private let maxDepthCeiling: Int
  private let maxNodeCount: Int
  private let send: (Data) -> Void
  private let encoder: JSONEncoder

  init(
    backend: MenuBackend,
    maxDepthCeiling: Int = MenuLimits.maxDepthCeiling,
    maxNodeCount: Int = MenuLimits.maxNodeCount,
    send: @escaping (Data) -> Void = { _ in }
  ) {
    self.backend = backend
    self.maxDepthCeiling = maxDepthCeiling
    self.maxNodeCount = maxNodeCount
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
        return encode(MenuTrustedResponse(id: id, accessibility: backend.isTrusted()))
      case "list":
        let pid = try parsePid(obj["pid"])
        let requestedDepth = try parseMaxDepth(obj["maxDepth"])
        let effectiveDepth = min(requestedDepth, maxDepthCeiling)
        guard backend.isTrusted() else {
          throw HelperError(
            code: "consentNeeded",
            msg: "Accessibility is not granted to this helper; it never prompts",
            reason: "accessibilityNotGranted"
          )
        }
        let menus = try backend.listMenus(pid: pid, maxDepth: effectiveDepth)
        let bounded = MenuLimits.bound(menus, maxDepth: effectiveDepth, maxNodes: maxNodeCount)
        return encode(MenuListResponse(id: id, menus: bounded))
      case "invoke":
        let pid = try parsePid(obj["pid"])
        let path = try parsePath(obj["path"])
        guard backend.isTrusted() else {
          throw HelperError(
            code: "consentNeeded",
            msg: "Accessibility is not granted to this helper; it never prompts",
            reason: "accessibilityNotGranted"
          )
        }
        let res = try backend.invokeMenu(pid: pid, path: path)
        return encode(MenuInvokeResponse(id: id, invoked: res.invoked, path: res.path, title: res.title))
      default:
        throw HelperError(code: "unsupported", msg: "unknown command")
      }
    } catch let e as HelperError {
      return encodeError(id: id, code: e.code, reason: e.reason, msg: e.msg)
    } catch {
      return encodeError(id: id, code: "internal", reason: nil, msg: "menu operation failed")
    }
  }

  private func parsePid(_ raw: Any?) throws -> Int32 {
    guard let n = parseInt64(raw), n > 0, n <= Int64(Int32.max) else {
      throw HelperError(code: "badRequest", msg: "pid must be a positive integer", reason: "badParams")
    }
    return Int32(n)
  }

  private func parseMaxDepth(_ raw: Any?) throws -> Int {
    guard let raw, !(raw is NSNull) else {
      return min(MenuLimits.defaultMaxDepth, maxDepthCeiling)
    }
    guard let n = parseInt64(raw), n >= 1, n <= Int64(Int.max) else {
      throw HelperError(code: "badRequest", msg: "maxDepth must be a positive integer", reason: "badParams")
    }
    return min(Int(n), maxDepthCeiling)
  }

  private func parsePath(_ raw: Any?) throws -> [String] {
    guard let arr = raw as? [String], !arr.isEmpty, arr.allSatisfy({ !$0.isEmpty }) else {
      throw HelperError(
        code: "badRequest",
        msg: "path must be a non-empty array of non-empty menu titles",
        reason: "badParams"
      )
    }
    return arr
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
    encode(MenuErrorResponse(id: id, error: code, reason: reason, msg: msg))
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
