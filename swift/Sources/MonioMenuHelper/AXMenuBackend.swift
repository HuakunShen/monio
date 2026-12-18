// Real macOS Accessibility menu traversal and invocation (G6).
// Uses read-only AXIsProcessTrusted() preflight only and never prompts for permissions.
import ApplicationServices
import Foundation

final class AXMenuBackend: MenuBackend {
  private static let messagingTimeoutSeconds: Float = 1.0

  func isTrusted() -> Bool {
    AXIsProcessTrusted()
  }

  func listMenus(pid: Int32, maxDepth: Int) throws -> [MenuItemDesc] {
    guard isTrusted() else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    let menuBar = try applicationMenuBar(pid: pid)
    let depthLimit = min(max(1, maxDepth), MenuLimits.maxDepthCeiling)
    var remaining = MenuLimits.maxNodeCount
    var visited = Set<AXUIElement>()
    let topItems = menuChildren(of: menuBar, visited: &visited)
    var result: [MenuItemDesc] = []
    for item in topItems {
      if remaining <= 0 { break }
      if let desc = buildMenuItem(
        item,
        parentPath: [],
        depth: 1,
        maxDepth: depthLimit,
        remaining: &remaining,
        visited: &visited
      ) {
        result.append(desc)
      }
    }
    return result
  }

  func invokeMenu(pid: Int32, path: [String]) throws -> MenuInvokeResult {
    guard isTrusted() else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    guard !path.isEmpty, path.allSatisfy({ !$0.isEmpty }) else {
      throw HelperError(
        code: "badRequest",
        msg: "path must be a non-empty array of non-empty menu titles",
        reason: "badParams"
      )
    }

    let menuBar = try applicationMenuBar(pid: pid)
    var visited = Set<AXUIElement>()
    var container: AXUIElement = menuBar
    var matchedPath: [String] = []
    var currentItem: AXUIElement?

    for segment in path {
      let children = menuChildren(of: container, visited: &visited)
      var found: AXUIElement?
      var foundTitle = ""
      for candidate in children {
        let title = itemTitle(candidate)
        if !title.isEmpty && title == segment {
          found = candidate
          foundTitle = title
          break
        }
      }
      guard let item = found else {
        throw HelperError(
          code: "notFound",
          msg: "menu item not found: \(path.joined(separator: " > "))",
          reason: "targetNotFound"
        )
      }
      guard isEnabled(item) else {
        throw HelperError(
          code: "conflict",
          msg: "menu item is disabled: \(foundTitle)",
          reason: "wrongState"
        )
      }
      matchedPath.append(foundTitle)
      currentItem = item
      container = item
    }

    guard let target = currentItem else {
      throw HelperError(code: "notFound", msg: "menu item not found", reason: "targetNotFound")
    }

    let pressErr = AXUIElementPerformAction(target, kAXPressAction as CFString)
    switch pressErr {
    case .success:
      return MenuInvokeResult(
        invoked: true,
        path: matchedPath,
        title: matchedPath.last ?? path.last ?? ""
      )
    case .apiDisabled:
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    case .cannotComplete, .invalidUIElement:
      throw HelperError(
        code: "notFound",
        msg: "menu item is no longer reachable",
        reason: "targetNotFound"
      )
    case .actionUnsupported, .notImplemented:
      throw HelperError(
        code: "conflict",
        msg: "menu item cannot be invoked (AXError \(pressErr.rawValue))",
        reason: "wrongState"
      )
    default:
      throw HelperError(
        code: "internal",
        msg: "AXPress failed with AXError \(pressErr.rawValue)"
      )
    }
  }

  private func applicationMenuBar(pid: Int32) throws -> AXUIElement {
    let app = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(app, Self.messagingTimeoutSeconds)
    var value: CFTypeRef?
    let err = AXUIElementCopyAttributeValue(app, kAXMenuBarAttribute as CFString, &value)
    if err == .apiDisabled {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    guard err == .success, let ref = value, CFGetTypeID(ref) == AXUIElementGetTypeID() else {
      throw HelperError(
        code: "notFound",
        msg: "application or menu bar not reachable for pid \(pid)",
        reason: "targetNotFound"
      )
    }
    return ref as! AXUIElement
  }

  private func buildMenuItem(
    _ element: AXUIElement,
    parentPath: [String],
    depth: Int,
    maxDepth: Int,
    remaining: inout Int,
    visited: inout Set<AXUIElement>
  ) -> MenuItemDesc? {
    guard remaining > 0 else { return nil }
    guard visited.insert(element).inserted else { return nil }

    let title = itemTitle(element)
    let rawChildren = depth < maxDepth ? menuChildren(of: element, visited: &visited) : []

    // Separators have empty titles and no submenu children; skip them so budget goes to real items.
    if title.isEmpty && rawChildren.isEmpty {
      return nil
    }

    remaining -= 1
    let currentTitle = title.isEmpty ? role(element) : title
    let currentPath = parentPath + [currentTitle]
    let enabled = isEnabled(element)
    let shortcut = formatShortcut(element)

    var childDescs: [MenuItemDesc] = []
    if depth < maxDepth && remaining > 0 {
      for child in rawChildren {
        if remaining <= 0 { break }
        if let desc = buildMenuItem(
          child,
          parentPath: currentPath,
          depth: depth + 1,
          maxDepth: maxDepth,
          remaining: &remaining,
          visited: &visited
        ) {
          childDescs.append(desc)
        }
      }
    }

    return MenuItemDesc(
      title: currentTitle,
      path: currentPath,
      enabled: enabled,
      shortcut: shortcut,
      children: childDescs
    )
  }

  /// Expands intermediate `AXMenu` wrapper containers so `MenuItemDesc.path` contains menu item titles directly.
  private func menuChildren(of element: AXUIElement, visited: inout Set<AXUIElement>) -> [AXUIElement] {
    guard let children = copyChildren(element) else { return [] }
    var items: [AXUIElement] = []
    for child in children {
      if role(child) == (kAXMenuRole as String) {
        if visited.insert(child).inserted, let nested = copyChildren(child) {
          items.append(contentsOf: nested)
        }
      } else {
        items.append(child)
      }
    }
    return items
  }

  private func copyChildren(_ element: AXUIElement) -> [AXUIElement]? {
    var value: CFTypeRef?
    guard AXUIElementCopyAttributeValue(element, kAXChildrenAttribute as CFString, &value) == .success else {
      return nil
    }
    return value as? [AXUIElement]
  }

  private func copyAttribute(_ element: AXUIElement, _ name: String) -> CFTypeRef? {
    var value: CFTypeRef?
    return AXUIElementCopyAttributeValue(element, name as CFString, &value) == .success ? value : nil
  }

  private func role(_ element: AXUIElement) -> String {
    (copyAttribute(element, kAXRoleAttribute) as? String) ?? "AXUnknown"
  }

  private func itemTitle(_ element: AXUIElement) -> String {
    if let title = copyAttribute(element, kAXTitleAttribute) as? String, !title.isEmpty {
      return title
    }
    if let desc = copyAttribute(element, kAXDescriptionAttribute) as? String, !desc.isEmpty {
      return desc
    }
    return ""
  }

  private func isEnabled(_ element: AXUIElement) -> Bool {
    guard let num = copyAttribute(element, kAXEnabledAttribute) as? NSNumber else {
      return true
    }
    return num.boolValue
  }

  private func formatShortcut(_ element: AXUIElement) -> String? {
    guard let rawChar = copyAttribute(element, kAXMenuItemCmdCharAttribute) as? String, !rawChar.isEmpty else {
      return nil
    }
    let keyName: String
    switch rawChar {
    case "\u{0008}": keyName = "Delete"
    case "\u{007F}": keyName = "ForwardDelete"
    case "\r", "\n": keyName = "Return"
    case "\t": keyName = "Tab"
    case "\u{001B}": keyName = "Escape"
    case " ": keyName = "Space"
    default: keyName = rawChar
    }
    let rawMods = (copyAttribute(element, kAXMenuItemCmdModifiersAttribute) as? NSNumber)?.uint32Value ?? 0
    let mods = AXMenuItemModifiers(rawValue: rawMods)
    var parts: [String] = []
    if mods.contains(.control) { parts.append("Ctrl") }
    if mods.contains(.option) { parts.append("Opt") }
    if mods.contains(.shift) { parts.append("Shift") }
    if !mods.contains(.noCommand) { parts.append("Cmd") }
    parts.append(keyName)
    return parts.joined(separator: "+")
  }
}
