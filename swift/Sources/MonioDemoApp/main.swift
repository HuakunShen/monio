// Monio demo app: the permission guide (open the right Settings pane, drag this app into the list).
// `--render-icon <png>` writes the app icon and exits (used by scripts/build-demo-app.sh).
// `--open <capability>` opens that pane's guide on launch (for scripted checks).
import AppKit
import MonioPermissionGuide

let args = CommandLine.arguments

func icon(_ size: CGFloat) -> NSImage {
  NSImage(size: NSSize(width: size, height: size), flipped: false) { r in
    let path = NSBezierPath(roundedRect: r.insetBy(dx: size * 0.06, dy: size * 0.06), xRadius: size * 0.22, yRadius: size * 0.22)
    NSGradient(colors: [NSColor(srgbRed: 0.20, green: 0.45, blue: 1.0, alpha: 1), NSColor(srgbRed: 0.45, green: 0.25, blue: 0.95, alpha: 1)])!
      .draw(in: path, angle: -60)
    let s = "M" as NSString
    let attrs: [NSAttributedString.Key: Any] = [
      .font: NSFont.systemFont(ofSize: size * 0.56, weight: .heavy), .foregroundColor: NSColor.white,
    ]
    let sz = s.size(withAttributes: attrs)
    s.draw(at: NSPoint(x: (r.width - sz.width) / 2, y: (r.height - sz.height) / 2), withAttributes: attrs)
    return true
  }
}

if let i = args.firstIndex(of: "--render-icon"), i + 1 < args.count {
  let img = icon(1024)
  let rep = NSBitmapImageRep(data: img.tiffRepresentation!)!
  try! rep.representation(using: .png, properties: [:])!.write(to: URL(fileURLWithPath: args[i + 1]))
  exit(0)
}

let app = NSApplication.shared
app.setActivationPolicy(.regular)
app.applicationIconImage = icon(512)

MainActor.assumeIsolated {
  let name = Bundle.main.object(forInfoDictionaryKey: "CFBundleName") as? String ?? "Monio Demo"
  let guide = PermissionGuideController(
    appName: name,
    items: [
      GuideItem(
        capability: "screen.read",
        title: GuideText.t("Screen & System Audio Recording", "录屏与系统录音"),
        detail: GuideText.t("Lets \(name) see the content of the windows you choose.", "授权后重启 \(name)，即可查看你选择的窗口画面。")),
      GuideItem(
        capability: "ui.read",
        title: GuideText.t("Accessibility", "辅助功能"),
        detail: GuideText.t("Lets \(name) read and operate other apps' windows.", "授权后，才能读取并操作其他应用的窗口。")),
    ])
  guide.show()
  if let i = args.firstIndex(of: "--open"), i + 1 < args.count { guide.openSettings(for: args[i + 1]) }
  app.activate(ignoringOtherApps: true)
  withExtendedLifetime(guide) { app.run() }
}
