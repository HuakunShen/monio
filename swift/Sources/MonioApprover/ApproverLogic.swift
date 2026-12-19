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
/// untrusted strings cannot forge or reorder dialog text. Preserves paths up to 1200 scalars (P2-2).
public func cleanText(_ x: String, maxScalars: Int = 1200) -> String {
  String(
    x.unicodeScalars.filter { u in
      !(u.properties.generalCategory == .control
        || u.properties.generalCategory == .format
        || (0x2028...0x2029).contains(u.value)
        || (0x202A...0x202E).contains(u.value)
        || (0x2066...0x2069).contains(u.value))
    }.prefix(maxScalars)
  )
}

/// Shorten a very long path by eliding the middle while keeping the directory prefix and the
/// trailing filename/bundle intact (P2-2).
public func elideMiddle(_ s: String, maxChars: Int = 110) -> String {
  guard s.count > maxChars, maxChars >= 16 else { return s }
  let tailLen = max(maxChars / 2, 24)
  let headLen = max(maxChars - tailLen - 1, 8)
  guard headLen + tailLen + 1 < s.count else { return s }
  return "\(s.prefix(headLen))…\(s.suffix(tailLen))"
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
      if v is NSNull {
        continue
      } else if let s = v as? String {
        subject[k] = cleanText(s, maxScalars: 1200)
      } else if CFGetTypeID(v as AnyObject) == CFBooleanGetTypeID(), let b = v as? Bool {
        // P3-5: check CFBoolean type BEFORE NSNumber/Bool bridging so 0 and 1 stay "0" and "1".
        subject[k] = b ? "true" : "false"
      } else if let n = v as? NSNumber {
        subject[k] = n.stringValue
      } else if let arr = v as? [String] {
        subject[k] = arr.map { cleanText($0, maxScalars: 1200) }.joined(separator: "\n")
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
/// Returns `(action, headline, details)` where `action` sits on its own line ahead of
/// the bounded `clientLabel` so a long label can never push the action out of view (P3-4).
public func describeTargetSubject(_ req: TargetPromptRequest) -> (
  action: String, headline: String, details: String
) {
  let s = req.subject
  let shortClient =
    req.clientLabel.count > 40 ? "\(req.clientLabel.prefix(39))…" : req.clientLabel
  switch req.kind {
  case "window":
    let app = s["app"] ?? "Unknown"
    let title = s["title"] ?? "(no title)"
    let ref = s["targetRef"] ?? ""
    let inc = s["incarnation"] ?? ""
    return (
      GuideText.t("ACCESS WINDOW", "访问窗口"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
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
      GuideText.t("CAPTURE DISPLAY", "截取屏幕"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
      GuideText.t(
        "Display: \(id)\(primary)\nSize: \(size) px\nLayout generation: \(gen)",
        "显示器：\(id)\(primary)\n分辨率：\(size) 像素\n布局世代：\(gen)"
      )
    )
  case "processFocus":
    let pid = s["pid"] ?? "?"
    let app = s["appName"] ?? "Unknown"
    let exe = elideMiddle(s["exePath"] ?? "")
    return (
      GuideText.t("FOCUS PROCESS", "聚焦进程"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
      GuideText.t(
        "App: \(app) (pid \(pid))\nExecutable: \(exe)",
        "应用：\(app)（pid \(pid)）\n可执行文件：\(exe)"
      )
    )
  case "appLaunch":
    let path = elideMiddle(s["resolvedAppPath"] ?? "")
    let appName = s["appName"] ?? URL(fileURLWithPath: s["resolvedAppPath"] ?? "").lastPathComponent
    var lines = [
      GuideText.t("App: \(appName)", "应用：\(appName)"),
      GuideText.t("Path: \(path)", "路径：\(path)"),
    ]
    if let bid = s["bundleId"], !bid.isEmpty {
      lines.append(GuideText.t("Bundle ID: \(bid)", "Bundle ID：\(bid)"))
    }
    return (
      GuideText.t("LAUNCH APPLICATION", "启动应用"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
      lines.joined(separator: "\n")
    )
  case "appKill":
    let isForce = s["force"] == "true"
    var lines: [String] = []
    if let pid = s["pid"], !pid.isEmpty {
      lines.append("PID: \(pid)")
    }
    if let bid = s["bundleId"], !bid.isEmpty {
      lines.append("Bundle ID: \(bid)")
    }
    if let exe = s["exePath"], !exe.isEmpty {
      lines.append(GuideText.t("Executable: \(elideMiddle(exe))", "可执行文件：\(elideMiddle(exe))"))
    }
    if let targets = s["resolvedTargets"], !targets.isEmpty {
      lines.append(GuideText.t("Processes:\n\(targets)", "进程：\n\(targets)"))
    }
    return (
      isForce
        ? GuideText.t("FORCE KILL APPLICATION", "强制终止应用")
        : GuideText.t("TERMINATE APPLICATION", "终止应用"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
      lines.joined(separator: "\n")
    )
  default:
    return (
      GuideText.t("APPROVAL REQUEST", "批准请求"),
      GuideText.t("Requester: “\(shortClient)”", "请求方：“\(shortClient)”"),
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
