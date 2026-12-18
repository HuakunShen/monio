// Real macOS window management and app lifecycle backend (AXUIElement + NSWorkspace/NSRunningApplication).
// Uses read-only AXIsProcessTrusted() preflight only and never prompts for permissions.
// Deliberately omits CGWindowListCopyWindowInfo, AVAssetWriter, SCScreenshotManager, and CGRequestScreenCaptureAccess.
import AppKit
import ApplicationServices
import Foundation

// Private but long-stable HIServices call mapping an AX window to its CGWindowID.
@_silgen_name("_AXUIElementGetWindow")
private func _AXUIElementGetWindow(_ element: AXUIElement, _ wid: UnsafeMutablePointer<CGWindowID>) -> AXError

final class AXWindowManageBackend: WindowManageBackend {
  private static let messagingTimeoutSeconds: Float = 1.0

  func isTrusted() -> Bool {
    AXIsProcessTrusted()
  }

  func focusWindow(windowId: String?, pid: Int32?) throws -> WindowManageResult {
    guard isTrusted() else {
      throw WindowManageError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }

    if let windowId {
      let (win, resolvedPid) = try findWindow(windowId: windowId, pid: pid)
      let runningApp = NSRunningApplication(processIdentifier: resolvedPid)
      var activated = runningApp?.activate() ?? false
      if !activated && !(runningApp?.isActive ?? false) {
        let appEl = AXUIElementCreateApplication(resolvedPid)
        AXUIElementSetMessagingTimeout(appEl, Self.messagingTimeoutSeconds)
        if AXUIElementSetAttributeValue(appEl, kAXFrontmostAttribute as CFString, kCFBooleanTrue) == .success {
          activated = true
        }
      }
      let mainErr = AXUIElementSetAttributeValue(win, kAXMainAttribute as CFString, kCFBooleanTrue)
      let raiseErr = AXUIElementPerformAction(win, kAXRaiseAction as CFString)
      let raiseUnsupported = raiseErr == .actionUnsupported || raiseErr == .attributeUnsupported
      let toleratedUnsupported =
        raiseUnsupported
        && (activated || (runningApp?.isActive ?? false) || mainErr == .success)
      if raiseErr != .success && !toleratedUnsupported {
        try checkAXError(raiseErr, action: "AXRaise")
      }
      return WindowManageResult(
        op: "focus",
        ok: true,
        windowId: windowId,
        pid: resolvedPid,
        bundleId: runningApp?.bundleIdentifier,
        frame: nil,
        launched: nil,
        terminated: nil
      )
    }

    guard let pid else {
      throw WindowManageError(code: "badRequest", msg: "focus requires windowId or pid", reason: "badParams")
    }
    guard let app = NSRunningApplication(processIdentifier: pid), !app.isTerminated else {
      throw WindowManageError(code: "notFound", msg: "application pid \(pid) not found", reason: "targetNotFound")
    }
    _ = app.activate()
    let appEl = AXUIElementCreateApplication(pid)
    AXUIElementSetMessagingTimeout(appEl, Self.messagingTimeoutSeconds)
    if let mainWin = copyAXElement(appEl, kAXMainWindowAttribute) ?? copyAXWindows(appEl).first {
      _ = AXUIElementPerformAction(mainWin, kAXRaiseAction as CFString)
    }
    return WindowManageResult(
      op: "focus",
      ok: true,
      windowId: nil,
      pid: pid,
      bundleId: app.bundleIdentifier,
      frame: nil,
      launched: nil,
      terminated: nil
    )
  }

  func setWindowFrame(windowId: String, pid: Int32?, frame: WindowManageFrame) throws -> WindowManageResult {
    guard isTrusted() else {
      throw WindowManageError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    }
    let (win, resolvedPid) = try findWindow(windowId: windowId, pid: pid)
    var origin = CGPoint(x: frame.x, y: frame.y)
    var size = CGSize(width: frame.w, height: frame.h)
    guard let posVal = AXValueCreate(.cgPoint, &origin), let sizeVal = AXValueCreate(.cgSize, &size) else {
      throw WindowManageError(code: "internal", msg: "failed to construct AXValue")
    }
    let posErr = AXUIElementSetAttributeValue(win, kAXPositionAttribute as CFString, posVal)
    try checkAXError(posErr, action: "AXPosition")
    let currentFrame = readFrame(win)
    var sizeSettable: DarwinBoolean = false
    let canCheckSettable = AXUIElementIsAttributeSettable(win, kAXSizeAttribute as CFString, &sizeSettable) == .success
    let sizeUnchanged = currentFrame.map { abs($0.w - frame.w) <= 1.0 && abs($0.h - frame.h) <= 1.0 } ?? false
    if !canCheckSettable || sizeSettable.boolValue || !sizeUnchanged {
      let sizeErr = AXUIElementSetAttributeValue(win, kAXSizeAttribute as CFString, sizeVal)
      try checkAXError(sizeErr, action: "AXSize")
    }

    let actual = readFrame(win) ?? frame
    let runningApp = NSRunningApplication(processIdentifier: resolvedPid)
    return WindowManageResult(
      op: "setFrame",
      ok: true,
      windowId: windowId,
      pid: resolvedPid,
      bundleId: runningApp?.bundleIdentifier,
      frame: actual,
      launched: nil,
      terminated: nil
    )
  }

  func launchApp(bundleId: String?, appPath: String?) throws -> WindowManageResult {
    let url: URL
    if let appPath {
      guard FileManager.default.fileExists(atPath: appPath) else {
        throw WindowManageError(code: "notFound", msg: "application not found at \(appPath)", reason: "targetNotFound")
      }
      url = URL(fileURLWithPath: appPath)
    } else if let bundleId {
      guard let found = NSWorkspace.shared.urlForApplication(withBundleIdentifier: bundleId) else {
        throw WindowManageError(code: "notFound", msg: "application \(bundleId) not found", reason: "targetNotFound")
      }
      url = found
    } else {
      throw WindowManageError(code: "badRequest", msg: "launchApp requires bundleId or appPath", reason: "badParams")
    }

    let config = NSWorkspace.OpenConfiguration()
    let sem = DispatchSemaphore(value: 0)
    var launchedApp: NSRunningApplication?
    var launchErr: Error?
    NSWorkspace.shared.openApplication(at: url, configuration: config) { app, err in
      launchedApp = app
      launchErr = err
      sem.signal()
    }
    if sem.wait(timeout: .now() + 10) == .timedOut {
      throw WindowManageError(code: "unsupported", msg: "launching application timed out", reason: "backendUnavailable")
    }
    if let launchErr {
      throw WindowManageError(code: "conflict", msg: "failed to launch application: \(launchErr.localizedDescription)", reason: "wrongState")
    }
    return WindowManageResult(
      op: "launchApp",
      ok: true,
      windowId: nil,
      pid: launchedApp?.processIdentifier,
      bundleId: launchedApp?.bundleIdentifier ?? bundleId,
      frame: nil,
      launched: true,
      terminated: nil
    )
  }

  func killApp(pid: Int32?, bundleId: String?, force: Bool) throws -> WindowManageResult {
    let selfPid = ProcessInfo.processInfo.processIdentifier
    let targets: [NSRunningApplication]
    if let pid {
      if pid == selfPid {
        throw WindowManageError(code: "badRequest", msg: "cannot kill helper process", reason: "badParams")
      }
      guard let app = NSRunningApplication(processIdentifier: pid), !app.isTerminated else {
        throw WindowManageError(code: "notFound", msg: "process \(pid) not found", reason: "targetNotFound")
      }
      if let bundleId, app.bundleIdentifier != bundleId {
        throw WindowManageError(code: "notFound", msg: "pid \(pid) does not match bundleId", reason: "targetNotFound")
      }
      targets = [app]
    } else if let bundleId {
      let matches = NSRunningApplication.runningApplications(withBundleIdentifier: bundleId).filter {
        !$0.isTerminated && $0.processIdentifier != selfPid
      }
      guard !matches.isEmpty else {
        throw WindowManageError(code: "notFound", msg: "application \(bundleId) is not running", reason: "targetNotFound")
      }
      targets = matches
    } else {
      throw WindowManageError(code: "badRequest", msg: "killApp requires pid or bundleId", reason: "badParams")
    }

    var anySucceeded = false
    for app in targets {
      let ok = force ? app.forceTerminate() : app.terminate()
      if ok { anySucceeded = true }
    }
    guard anySucceeded else {
      throw WindowManageError(code: "conflict", msg: "application refused termination", reason: "wrongState")
    }
    let first = targets.first
    return WindowManageResult(
      op: "killApp",
      ok: true,
      windowId: nil,
      pid: first?.processIdentifier ?? pid,
      bundleId: first?.bundleIdentifier ?? bundleId,
      frame: nil,
      launched: nil,
      terminated: true
    )
  }

  private func findWindow(windowId: String, pid: Int32?) throws -> (AXUIElement, Int32) {
    guard let targetWid = CGWindowID(windowId) else {
      throw WindowManageError(code: "badRequest", msg: "windowId must be a numeric window id", reason: "badParams")
    }
    let candidatePids: [Int32]
    if let pid {
      candidatePids = [pid]
    } else {
      candidatePids = NSWorkspace.shared.runningApplications
        .filter { !$0.isTerminated && $0.processIdentifier > 0 }
        .map(\.processIdentifier)
    }

    for candidatePid in candidatePids {
      let appEl = AXUIElementCreateApplication(candidatePid)
      AXUIElementSetMessagingTimeout(appEl, Self.messagingTimeoutSeconds)
      var raw: CFTypeRef?
      let err = AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &raw)
      if err == .apiDisabled {
        throw WindowManageError(
          code: "consentNeeded",
          msg: "Accessibility is not granted to this helper; it never prompts",
          reason: "accessibilityNotGranted"
        )
      }
      guard err == .success, let windows = raw as? [AXUIElement] else { continue }
      for win in windows {
        var wid: CGWindowID = 0
        if _AXUIElementGetWindow(win, &wid) == .success, wid == targetWid {
          return (win, candidatePid)
        }
      }
    }
    throw WindowManageError(code: "notFound", msg: "window \(windowId) not found", reason: "targetNotFound")
  }

  private func checkAXError(_ err: AXError, action: String) throws {
    switch err {
    case .success:
      return
    case .apiDisabled:
      throw WindowManageError(
        code: "consentNeeded",
        msg: "Accessibility is not granted to this helper; it never prompts",
        reason: "accessibilityNotGranted"
      )
    case .cannotComplete, .invalidUIElement:
      throw WindowManageError(code: "notFound", msg: "window is no longer reachable", reason: "targetNotFound")
    case .attributeUnsupported, .actionUnsupported, .notImplemented, .failure:
      throw WindowManageError(
        code: "conflict",
        msg: "\(action) is not supported for this window (AXError \(err.rawValue))",
        reason: "wrongState"
      )
    default:
      throw WindowManageError(code: "unsupported", msg: "\(action) failed with AXError \(err.rawValue)")
    }
  }

  private func copyAXElement(_ el: AXUIElement, _ attr: String) -> AXUIElement? {
    var raw: CFTypeRef?
    guard AXUIElementCopyAttributeValue(el, attr as CFString, &raw) == .success,
      let v = raw, CFGetTypeID(v) == AXUIElementGetTypeID()
    else { return nil }
    return (v as! AXUIElement)
  }

  private func copyAXWindows(_ appEl: AXUIElement) -> [AXUIElement] {
    var raw: CFTypeRef?
    guard AXUIElementCopyAttributeValue(appEl, kAXWindowsAttribute as CFString, &raw) == .success,
      let ws = raw as? [AXUIElement]
    else { return [] }
    return ws
  }

  private func readFrame(_ win: AXUIElement) -> WindowManageFrame? {
    var p = CGPoint.zero
    var z = CGSize.zero
    var rawPos: CFTypeRef?
    var rawSize: CFTypeRef?
    guard AXUIElementCopyAttributeValue(win, kAXPositionAttribute as CFString, &rawPos) == .success,
      let posRef = rawPos, CFGetTypeID(posRef) == AXValueGetTypeID(),
      AXValueGetValue(posRef as! AXValue, .cgPoint, &p),
      AXUIElementCopyAttributeValue(win, kAXSizeAttribute as CFString, &rawSize) == .success,
      let sizeRef = rawSize, CFGetTypeID(sizeRef) == AXValueGetTypeID(),
      AXValueGetValue(sizeRef as! AXValue, .cgSize, &z)
    else { return nil }
    return WindowManageFrame(x: Double(p.x), y: Double(p.y), w: Double(z.width), h: Double(z.height))
  }
}
