// monio-approver: the per-session and per-target approval dialog.
// Session mode: `monio-host --approval-cmd <this>` runs:
//   monio-approver <client label> <capability>...
//   Prints {"allow":[...]} on stdout and exits 0 when the user allows, exits 1 otherwise.
// Target mode: `monio-host --target-approval-cmd <this>` runs:
//   monio-approver --mode target
//   Reads JSON request on stdin; prints {"allow":true,"nonce":"...","targetKey":"..."} and exits 0
//   on Allow, exits 1 on Deny, close, or timeout (default 55 s, below host's 60 s kill timeout).
//
// Security hardening (R2.1 §2.2.4):
// - Window level strictly above `.screenSaver` (A1) in both modes.
// - Allow is a custom `AllowDecisionView` firing only from a validated real hardware HID `mouseUp`
//   matching a recent in-bounds `mouseDown`; accessibility press and keyboard activation fail closed (A2).
// - 1.2 s arm delay, Return = Deny, bidi/control character stripping.
import AppKit
import Foundation
import MonioPermissionGuide

func describe(_ c: String) -> (String, Bool) {  // (text, checked by default)
  switch c {
  case "metadata.list":
    return (GuideText.t("See the list of open windows and their titles", "查看已打开窗口的列表和标题"), true)
  case "target.select":
    return (GuideText.t("Choose which window to look at", "选择要查看的窗口"), true)
  case "screen.read":
    return (GuideText.t("See the content of the windows you approve", "查看你批准的窗口的画面"), true)
  case "ui.read":
    return (GuideText.t("Read the interface of other apps", "读取其他应用的界面内容"), false)
  case "ui.act", "input.control":
    return (GuideText.t("Click and type in other apps (control your computer)", "在其他应用里点击和输入（控制你的电脑）"), false)
  case "input.observe", "input.grab":
    return (GuideText.t("Watch your keyboard and mouse", "监听你的键盘和鼠标"), false)
  default:
    return (c, false)
  }
}

enum ApproverMode {
  case session(label: String, caps: [String])
  case target(TargetPromptRequest)
}

@MainActor
final class Approver: NSObject, NSWindowDelegate {
  let window: NSWindow
  let mode: ApproverMode
  var boxes: [(String, NSButton)] = []
  var decided = false
  var allowView: AllowDecisionView?

  init(mode: ApproverMode) {
    self.mode = mode
    let w: CGFloat = 520
    let h: CGFloat
    switch mode {
    case .session(_, let caps):
      h = 230 + 30 * CGFloat(caps.count)
    case .target:
      h = 330
    }
    window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: w, height: h),
      styleMask: [.titled, .closable],
      backing: .buffered,
      defer: false
    )
    super.init()
    window.title = GuideText.t("Allow access?", "允许访问？")
    window.level = approverWindowLevel()  // strictly above .screenSaver (A1)
    window.delegate = self
    window.isReleasedWhenClosed = false
    let root = window.contentView!

    switch mode {
    case .session(let label, let caps):
      let peerPath = cleanText(ProcessInfo.processInfo.environment["MONIO_PEER_PATH"] ?? "")
      let peerPid = cleanText(ProcessInfo.processInfo.environment["MONIO_PEER_PID"] ?? "")
      let head = NSTextField(
        wrappingLabelWithString: GuideText.t(
          "“\(label)” wants to use Monio:", "“\(label)” 请求使用 Monio："))
      head.font = .systemFont(ofSize: 16, weight: .semibold)
      head.frame = NSRect(x: 24, y: h - 62, width: w - 48, height: 40)
      root.addSubview(head)
      let who =
        peerPath.isEmpty
        ? GuideText.t("The program asking could not be identified.", "无法确认发起请求的程序。")
        : GuideText.t("Program: \(peerPath) (pid \(peerPid)).", "程序：\(peerPath)（pid \(peerPid)）。")
      let hint = NSTextField(
        wrappingLabelWithString: who + "\n"
          + GuideText.t(
            "The name above is chosen by that program and is not verified. Allow only what you expect.",
            "上面的名称由该程序自己填写，未经验证。只允许你预期的内容。"))
      hint.font = .systemFont(ofSize: 12)
      hint.textColor = .secondaryLabelColor
      hint.frame = NSRect(x: 24, y: h - 124, width: w - 48, height: 58)
      root.addSubview(hint)
      var y = h - 136 - 30
      for c in caps {
        let (text, on) = describe(c)
        let b = NSButton(checkboxWithTitle: text, target: nil, action: nil)
        b.state = on ? .on : .off
        b.frame = NSRect(x: 28, y: y, width: w - 56, height: 24)
        root.addSubview(b)
        boxes.append((c, b))
        y -= 30
      }
    case .target(let req):
      let (action, headline, details) = describeTargetSubject(req)
      let actionLabel = NSTextField(labelWithString: action)
      actionLabel.font = .systemFont(ofSize: 16, weight: .bold)
      actionLabel.frame = NSRect(x: 24, y: h - 42, width: w - 48, height: 24)
      root.addSubview(actionLabel)

      let head = NSTextField(wrappingLabelWithString: headline)
      head.font = .systemFont(ofSize: 13, weight: .medium)
      head.textColor = .secondaryLabelColor
      head.frame = NSRect(x: 24, y: h - 68, width: w - 48, height: 22)
      root.addSubview(head)

      let detailLabel = NSTextField(wrappingLabelWithString: details)
      detailLabel.font = .monospacedSystemFont(ofSize: 12, weight: .regular)
      detailLabel.frame = NSRect(x: 24, y: h - 184, width: w - 48, height: 108)
      root.addSubview(detailLabel)

      let peerPidStr = req.peerPid.map(String.init) ?? "?"
      let who =
        req.peerPath.isEmpty
        ? GuideText.t("The program asking could not be identified.", "无法确认发起请求的程序。")
        : GuideText.t(
          "Program: \(elideMiddle(req.peerPath, maxChars: 70)) (pid \(peerPidStr)).",
          "程序：\(elideMiddle(req.peerPath, maxChars: 70))（pid \(peerPidStr)）。")
      let hint = NSTextField(
        wrappingLabelWithString: who + "\n"
          + GuideText.t(
            "Details above were resolved by the host. The requester name is self-declared and unverified.",
            "上面的目标信息由宿主解析。请求方名称由该程序自行填写，未经验证。"))
      hint.font = .systemFont(ofSize: 12)
      hint.textColor = .secondaryLabelColor
      hint.frame = NSRect(x: 24, y: h - 254, width: w - 48, height: 62)
      root.addSubview(hint)
    }

    let allow = AllowDecisionView(
      title: GuideText.t("Allow", "允许"),
      frame: NSRect(x: w - 24 - 100, y: 18, width: 100, height: 32)
    )
    allow.onAllow = { [weak self] in self?.handleAllow() }
    self.allowView = allow
    let deny = NSButton(
      title: GuideText.t("Deny", "拒绝"),
      target: self,
      action: #selector(denyClicked)
    )
    deny.keyEquivalent = "\r"  // Return = Deny; there is no default-allow key
    deny.frame = NSRect(x: w - 24 - 100 - 112, y: 18, width: 100, height: 32)
    root.addSubview(allow)
    root.addSubview(deny)
    window.center()
  }

  func armAllow() { allowView?.isArmed = true }

  func handleAllow() {
    guard !decided else { return }
    decided = true
    switch mode {
    case .session:
      let allowed = boxes.filter { $0.1.state == .on }.map { $0.0 }
      let data = try! JSONSerialization.data(withJSONObject: ["allow": allowed])
      FileHandle.standardOutput.write(data + Data([10]))
      exit(allowed.isEmpty ? 1 : 0)
    case .target(let req):
      guard let data = encodeTargetReply(nonce: req.nonce, targetKey: req.targetKey) else {
        exit(1)
      }
      FileHandle.standardOutput.write(data)
      exit(0)
    }
  }

  @objc func denyClicked() {
    decided = true
    exit(1)
  }

  func windowWillClose(_ n: Notification) {
    if !decided { exit(1) }
  }
}

let args = Array(CommandLine.arguments.dropFirst())
let mode: ApproverMode
if args == ["--mode", "target"] {
  var stdinData = Data()
  while stdinData.count <= maxTargetRequestBytes {
    let chunk = FileHandle.standardInput.readData(ofLength: 4096)
    if chunk.isEmpty { break }
    stdinData.append(chunk)
  }
  guard let req = parseTargetRequest(stdinData) else {
    FileHandle.standardError.write(Data("invalid target approval request JSON on stdin\n".utf8))
    exit(2)
  }
  mode = .target(req)
} else if args.count >= 2 && args[0] != "--mode" {
  let label = cleanText(String(args[0].prefix(80)))
  let caps = Array(args.dropFirst())
  mode = .session(label: label, caps: caps)
} else {
  FileHandle.standardError.write(
    Data("usage: monio-approver <client label> <capability>... | --mode target\n".utf8))
  exit(2)
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)  // a dialog, not a Dock app
MainActor.assumeIsolated {
  let a = Approver(mode: mode)
  a.window.makeKeyAndOrderFront(nil)
  app.activate(ignoringOtherApps: true)
  Timer.scheduledTimer(withTimeInterval: 1.2, repeats: false) { _ in
    MainActor.assumeIsolated { a.armAllow() }
  }
  let secs = Double(ProcessInfo.processInfo.environment["MONIO_APPROVER_TIMEOUT"] ?? "") ?? 55
  Timer.scheduledTimer(withTimeInterval: secs, repeats: false) { _ in exit(1) }
  withExtendedLifetime(a) { app.run() }
}
