// Shared testable security logic for MonioApprover (both session and target modes).
// Implements A1 (window level above .screenSaver) and A2 (custom Allow view firing only
// from a validated real hardware HID mouseUp matching a recent in-bounds mouseDown).
import AppKit
import CoreGraphics
import Foundation
import MonioPermissionGuide

/// Maximum stdin JSON payload accepted in `--mode target`.
public let maxTargetRequestBytes = 16 * 1024

/// Maximum allowed interval (seconds) between `mouseDown` and `mouseUp` on Allow.
public let maxAllowClickDuration: TimeInterval = 3.0

/// Window level strictly above `.screenSaver` so click-through agent overlays cannot
/// obscure the consent dialog text or Deny button (A1).
public func approverWindowLevel() -> NSWindow.Level {
  NSWindow.Level(rawValue: Int(CGWindowLevelForKey(.screenSaverWindow)) + 1)
}

/// Strip control, format, line/paragraph separator, and bidi-override characters so
/// untrusted strings cannot forge or reorder dialog text.
public func cleanText(_ x: String) -> String {
  String(
    x.unicodeScalars.filter { u in
      !(u.properties.generalCategory == .control
        || u.properties.generalCategory == .format
        || (0x2028...0x2029).contains(u.value)
        || (0x202A...0x202E).contains(u.value)
        || (0x2066...0x2069).contains(u.value))
    }.prefix(300)
  )
}

/// Parsed request received on stdin in `--mode target`.
public struct TargetPromptRequest: Equatable, Sendable {
  public let nonce: String
  public let targetKey: String
  public let kind: String
  public let clientLabel: String
  public let peerPid: Int?
  public let peerPath: String
  public let subject: [String: String]

  public init(
    nonce: String,
    targetKey: String,
    kind: String,
    clientLabel: String,
    peerPid: Int?,
    peerPath: String,
    subject: [String: String]
  ) {
    self.nonce = nonce
    self.targetKey = targetKey
    self.kind = kind
    self.clientLabel = clientLabel
    self.peerPid = peerPid
    self.peerPath = peerPath
    self.subject = subject
  }
}

/// Strictly parse the stdin JSON sent by `monio-host --target-approval-cmd` (F8).
public func parseTargetRequest(_ data: Data) -> TargetPromptRequest? {
  guard !data.isEmpty, data.count <= maxTargetRequestBytes else { return nil }
  guard let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any] else {
    return nil
  }
  guard obj["mode"] as? String == "target" else { return nil }
  guard let nonce = obj["nonce"] as? String, !nonce.isEmpty,
    let targetKey = obj["targetKey"] as? String, !targetKey.isEmpty,
    let kind = obj["kind"] as? String, !kind.isEmpty
  else {
    return nil
  }
  let allowedKinds: Set<String> = ["window", "display", "processFocus", "appLaunch", "appKill"]
  guard allowedKinds.contains(kind) else { return nil }
  let rawLabel = obj["clientLabel"] as? String ?? ""
  let clientLabel = cleanText(String(rawLabel.prefix(80)))
  let peerPid = obj["peerPid"] as? Int
  let peerPath = cleanText(obj["peerPath"] as? String ?? "")
  var subject: [String: String] = [:]
  if let rawSub = obj["subject"] as? [String: Any] {
    for (k, v) in rawSub {
      if let s = v as? String {
        subject[k] = cleanText(s)
      } else if let b = v as? Bool {
        subject[k] = b ? "true" : "false"
      } else if let n = v as? NSNumber {
        subject[k] = n.stringValue
      } else if let d = v as? [String: Any], let w = d["w"], let h = d["h"] {
        subject[k] = "\(w)x\(h)"
      }
    }
  }
  return TargetPromptRequest(
    nonce: nonce,
    targetKey: targetKey,
    kind: kind,
    clientLabel: clientLabel.isEmpty ? "(unnamed client)" : clientLabel,
    peerPid: peerPid,
    peerPath: peerPath,
    subject: subject
  )
}

/// Encode the strict target-approval stdout reply (`allow` is a JSON boolean, never an array).
public func encodeTargetReply(nonce: String, targetKey: String) -> Data? {
  let obj: [String: Any] = [
    "allow": true,
    "nonce": nonce,
    "targetKey": targetKey,
  ]
  guard let data = try? JSONSerialization.data(withJSONObject: obj) else { return nil }
  return data + Data([10])
}

/// Format a host-resolved target subject for display inside the approval dialog.
public func describeTargetSubject(_ req: TargetPromptRequest) -> (headline: String, details: String) {
  let s = req.subject
  switch req.kind {
  case "window":
    let app = s["app"] ?? "Unknown"
    let title = s["title"] ?? "(no title)"
    let ref = s["targetRef"] ?? ""
    let inc = s["incarnation"] ?? ""
    return (
      GuideText.t("“\(req.clientLabel)” wants to access a window:", "“\(req.clientLabel)” 请求访问窗口："),
      GuideText.t(
        "App: \(app)\nTitle: \(title)\nTarget: \(ref) (incarnation \(inc))",
        "应用：\(app)\n标题：\(title)\n目标：\(ref)（世代 \(inc)）"
      )
    )
  case "display":
    let id = s["displayId"] ?? "?"
    let size = s["pixelSize"] ?? "?"
    let gen = s["layoutGeneration"] ?? "?"
    let primary = s["primary"] == "true" ? GuideText.t(" (primary)", "（主屏）") : ""
    return (
      GuideText.t("“\(req.clientLabel)” wants to capture a whole display:", "“\(req.clientLabel)” 请求截取整个屏幕："),
      GuideText.t(
        "Display: \(id)\(primary)\nSize: \(size) px\nLayout generation: \(gen)",
        "显示器：\(id)\(primary)\n分辨率：\(size) 像素\n布局世代：\(gen)"
      )
    )
  case "processFocus":
    let pid = s["pid"] ?? "?"
    let app = s["appName"] ?? "Unknown"
    let exe = s["exePath"] ?? ""
    return (
      GuideText.t("“\(req.clientLabel)” wants to focus a process:", "“\(req.clientLabel)” 请求聚焦进程："),
      GuideText.t(
        "App: \(app) (pid \(pid))\nExecutable: \(exe)",
        "应用：\(app)（pid \(pid)）\n可执行文件：\(exe)"
      )
    )
  case "appLaunch":
    let path = s["resolvedAppPath"] ?? ""
    let bid = s["bundleId"] ?? "(none)"
    return (
      GuideText.t("“\(req.clientLabel)” wants to launch an application:", "“\(req.clientLabel)” 请求启动应用："),
      GuideText.t(
        "Resolved path: \(path)\nBundle ID: \(bid)",
        "解析路径：\(path)\nBundle ID：\(bid)"
      )
    )
  case "appKill":
    let pid = s["pid"] ?? "(none)"
    let bid = s["bundleId"] ?? "(none)"
    let exe = s["exePath"] ?? "(none)"
    let force = s["force"] == "true" ? GuideText.t("FORCE KILL", "强制终止") : GuideText.t("Terminate", "终止")
    return (
      GuideText.t("“\(req.clientLabel)” wants to \(force) an application:", "“\(req.clientLabel)” 请求\(force)应用："),
      GuideText.t(
        "PID: \(pid)\nBundle ID: \(bid)\nExecutable: \(exe)",
        "PID：\(pid)\nBundle ID：\(bid)\n可执行文件：\(exe)"
      )
    )
  default:
    return (
      GuideText.t("“\(req.clientLabel)” requests approval:", "“\(req.clientLabel)” 请求批准："),
      req.targetKey
    )
  }
}

/// Custom Allow control (A2): NOT an `NSButton`. Fires `onAllow` ONLY from its own
/// `mouseUp(with:)` override after verifying the exact event is a real hardware HID
/// `leftMouseUp` inside bounds matching a recent in-bounds `leftMouseDown`.
/// Accessibility presses and keyboard activation are always rejected.
@MainActor
public final class AllowDecisionView: NSView {
  public var title: String {
    didSet { needsDisplay = true }
  }
  public var isArmed: Bool = false {
    didSet {
      if !isArmed {
        lastMouseDownTime = nil
        lastMouseDownInside = false
      }
      needsDisplay = true
    }
  }
  public var onAllow: (() -> Void)?
  private var lastMouseDownTime: TimeInterval?
  private var lastMouseDownInside: Bool = false

  public init(title: String, frame: NSRect = .zero) {
    self.title = title
    super.init(frame: frame)
  }

  @available(*, unavailable)
  required init?(coder: NSCoder) {
    fatalError("init(coder:) not supported")
  }

  /// Pure validation helper unit-tested directly without requiring synthetic HID injection.
  nonisolated public static func shouldAcceptAllow(
    isArmed: Bool,
    lastMouseDownTime: TimeInterval?,
    lastMouseDownInside: Bool,
    eventType: NSEvent.EventType,
    locationInside: Bool,
    timestamp: TimeInterval,
    hasCGEvent: Bool,
    sourceUnixPID: Int64,
    sourceStateID: Int64,
    hidStateID: Int64 = Int64(CGEventSourceStateID.hidSystemState.rawValue)
  ) -> Bool {
    guard isArmed else { return false }
    guard let downTime = lastMouseDownTime, lastMouseDownInside else { return false }
    guard eventType == .leftMouseUp, locationInside else { return false }
    let dt = timestamp - downTime
    guard dt >= 0 && dt <= maxAllowClickDuration else { return false }
    guard hasCGEvent else { return false }
    guard sourceUnixPID == 0 else { return false }
    guard sourceStateID == hidStateID else { return false }
    return true
  }

  public override var acceptsFirstResponder: Bool { false }

  public override func performKeyEquivalent(with event: NSEvent) -> Bool {
    false
  }

  public override func isAccessibilityElement() -> Bool {
    false
  }

  public override func accessibilityRole() -> NSAccessibility.Role? {
    .none
  }

  public override func accessibilityPerformPress() -> Bool {
    false
  }

  public override func mouseDown(with event: NSEvent) {
    guard isArmed, event.type == .leftMouseDown else {
      lastMouseDownTime = nil
      lastMouseDownInside = false
      return
    }
    let pt = convert(event.locationInWindow, from: nil)
    let inside = bounds.contains(pt)
    if inside, let cg = event.cgEvent,
      cg.getIntegerValueField(.eventSourceUnixProcessID) == 0,
      cg.getIntegerValueField(.eventSourceStateID) == Int64(CGEventSourceStateID.hidSystemState.rawValue)
    {
      lastMouseDownTime = event.timestamp
      lastMouseDownInside = true
    } else {
      lastMouseDownTime = nil
      lastMouseDownInside = false
    }
    needsDisplay = true
  }

  public override func mouseUp(with event: NSEvent) {
    defer {
      lastMouseDownTime = nil
      lastMouseDownInside = false
      needsDisplay = true
    }
    let pt = convert(event.locationInWindow, from: nil)
    let inside = bounds.contains(pt)
    let cg = event.cgEvent
    let sourcePID = cg?.getIntegerValueField(.eventSourceUnixProcessID) ?? -1
    let sourceState = cg?.getIntegerValueField(.eventSourceStateID) ?? -1
    let ok = Self.shouldAcceptAllow(
      isArmed: isArmed,
      lastMouseDownTime: lastMouseDownTime,
      lastMouseDownInside: lastMouseDownInside,
      eventType: event.type,
      locationInside: inside,
      timestamp: event.timestamp,
      hasCGEvent: cg != nil,
      sourceUnixPID: sourcePID,
      sourceStateID: sourceState
    )
    if ok {
      onAllow?()
    }
  }

  public override func draw(_ dirtyRect: NSRect) {
    let rect = bounds.insetBy(dx: 1, dy: 1)
    let path = NSBezierPath(roundedRect: rect, xRadius: 6, yRadius: 6)
    let fill = isArmed
      ? (lastMouseDownInside ? NSColor.controlAccentColor.shadow(withLevel: 0.15)! : NSColor.controlAccentColor)
      : NSColor.disabledControlTextColor.withAlphaComponent(0.35)
    fill.setFill()
    path.fill()
    let attrs: [NSAttributedString.Key: Any] = [
      .font: NSFont.systemFont(ofSize: 13, weight: .medium),
      .foregroundColor: isArmed ? NSColor.white : NSColor.secondaryLabelColor,
    ]
    let str = NSAttributedString(string: title, attributes: attrs)
    let sz = str.size()
    str.draw(at: NSPoint(x: (bounds.width - sz.width) / 2, y: (bounds.height - sz.height) / 2))
  }
}
