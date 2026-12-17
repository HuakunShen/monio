// monio-approver: the per-session approval dialog. Run by `monio-host --approval-cmd <this>` as
//   monio-approver <client label> <capability>...
// Shows who is asking (the label is SELF-DECLARED by the client and not verified) and one checkbox per
// requested capability. Prints {"allow":[...]} on stdout and exits 0 when the user allows, exits 1 on
// Deny, on close, or after the timeout (default 55 s, so the host's 60 s limit never has to kill it).
// Control-type capabilities start unchecked. It never grants anything itself: the host intersects the
// answer with the request and its own ceiling.
import AppKit
import MonioPermissionGuide

let args = Array(CommandLine.arguments.dropFirst())
guard args.count >= 2 else {
  FileHandle.standardError.write(Data("usage: monio-approver <client label> <capability>...\n".utf8))
  exit(2)
}
let label = clean(String(args[0].prefix(80)))
let caps = Array(args.dropFirst())
// Kernel-observed requester (set by monio-host, not by the client). Empty when the host could not tell.
// Shown in a dialog, so strip control and bidirectional-override characters that could forge the text.
func clean(_ x: String) -> String {
  String(x.unicodeScalars.filter { u in
    !(u.properties.generalCategory == .control || u.properties.generalCategory == .format
      || (0x2028...0x2029).contains(u.value) || (0x202A...0x202E).contains(u.value) || (0x2066...0x2069).contains(u.value))
  }.prefix(300))
}
let peerPath = clean(ProcessInfo.processInfo.environment["MONIO_PEER_PATH"] ?? "")
let peerPid = clean(ProcessInfo.processInfo.environment["MONIO_PEER_PID"] ?? "")

func describe(_ c: String) -> (String, Bool) {  // (text, checked by default)
  switch c {
  case "metadata.list": return (GuideText.t("See the list of open windows and their titles", "查看已打开窗口的列表和标题"), true)
  case "target.select": return (GuideText.t("Choose which window to look at", "选择要查看的窗口"), true)
  case "screen.read": return (GuideText.t("See the content of the windows you approve", "查看你批准的窗口的画面"), true)
  case "ui.read": return (GuideText.t("Read the interface of other apps", "读取其他应用的界面内容"), false)
  case "ui.act", "input.control": return (GuideText.t("Click and type in other apps (control your computer)", "在其他应用里点击和输入（控制你的电脑）"), false)
  case "input.observe", "input.grab": return (GuideText.t("Watch your keyboard and mouse", "监听你的键盘和鼠标"), false)
  default: return (c, false)
  }
}

@MainActor
final class Approver: NSObject, NSWindowDelegate {
  let window: NSWindow
  var boxes: [(String, NSButton)] = []
  var decided = false
  var allowButton: NSButton?

  override init() {
    let w: CGFloat = 520, rowH: CGFloat = 30
    let h = 230 + rowH * CGFloat(caps.count)
    window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: w, height: h), styleMask: [.titled, .closable], backing: .buffered, defer: false)
    super.init()
    window.title = GuideText.t("Allow access?", "允许访问？")
    window.level = .floating
    window.delegate = self
    window.isReleasedWhenClosed = false
    let root = window.contentView!
    let head = NSTextField(wrappingLabelWithString: GuideText.t("“\(label)” wants to use Monio:", "“\(label)” 请求使用 Monio："))
    head.font = .systemFont(ofSize: 16, weight: .semibold)
    head.frame = NSRect(x: 24, y: h - 62, width: w - 48, height: 40)
    root.addSubview(head)
    let who = peerPath.isEmpty
      ? GuideText.t("The program asking could not be identified.", "无法确认发起请求的程序。")
      : GuideText.t("Program: \(peerPath) (pid \(peerPid)).", "程序：\(peerPath)（pid \(peerPid)）。")
    let hint = NSTextField(wrappingLabelWithString: who + "\n" + GuideText.t(
      "The name above is chosen by that program and is not verified. Allow only what you expect.",
      "上面的名称由该程序自己填写，未经验证。只允许你预期的内容。"))
    hint.font = .systemFont(ofSize: 12)
    hint.textColor = .secondaryLabelColor
    hint.frame = NSRect(x: 24, y: h - 124, width: w - 48, height: 58)
    root.addSubview(hint)
    var y = h - 136 - rowH
    for c in caps {
      let (text, on) = describe(c)
      let b = NSButton(checkboxWithTitle: text, target: nil, action: nil)
      b.state = on ? .on : .off
      b.frame = NSRect(x: 28, y: y, width: w - 56, height: rowH - 6)
      root.addSubview(b)
      boxes.append((c, b))
      y -= rowH
    }
    let allow = NSButton(title: GuideText.t("Allow", "允许"), target: self, action: #selector(allowClicked))
    allow.isEnabled = false  // a stray Return/click right as the dialog appears must not grant anything
    self.allowButton = allow
    allow.frame = NSRect(x: w - 24 - 100, y: 18, width: 100, height: 32)
    let deny = NSButton(title: GuideText.t("Deny", "拒绝"), target: self, action: #selector(denyClicked))
    deny.keyEquivalent = "\r"  // Return = Deny; there is no default-allow key
    deny.frame = NSRect(x: w - 24 - 100 - 112, y: 18, width: 100, height: 32)
    root.addSubview(allow)
    root.addSubview(deny)
    window.center()
  }

  func armAllow() { allowButton?.isEnabled = true }

  @objc func allowClicked() {
    decided = true
    let allowed = boxes.filter { $0.1.state == .on }.map { $0.0 }
    let data = try! JSONSerialization.data(withJSONObject: ["allow": allowed])
    FileHandle.standardOutput.write(data + Data([10]))
    exit(allowed.isEmpty ? 1 : 0)
  }
  @objc func denyClicked() { decided = true; exit(1) }
  func windowWillClose(_ n: Notification) { if !decided { exit(1) } }
}

let app = NSApplication.shared
app.setActivationPolicy(.accessory)  // a dialog, not a Dock app
MainActor.assumeIsolated {
  let a = Approver()
  a.window.makeKeyAndOrderFront(nil)
  app.activate(ignoringOtherApps: true)
  Timer.scheduledTimer(withTimeInterval: 1.2, repeats: false) { _ in MainActor.assumeIsolated { a.armAllow() } }
  let secs = Double(ProcessInfo.processInfo.environment["MONIO_APPROVER_TIMEOUT"] ?? "") ?? 55
  Timer.scheduledTimer(withTimeInterval: secs, repeats: false) { _ in exit(1) }
  withExtendedLifetime(a) { app.run() }
}
