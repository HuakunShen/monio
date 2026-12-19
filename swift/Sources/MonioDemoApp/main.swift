// Monio demo app: the permission guide (open the right Settings pane, drag this app into the list).
// `--render-icon <png>` writes the app icon and exits (used by scripts/build-demo-app.sh).
// `--open <capability>` opens that pane's guide on launch (for scripted checks).
import AppKit
import MonioPermissionGuide

let args = CommandLine.arguments

// Icon: dark navy rounded square with one soft, glowing, tilted arrowhead (white rim, blue-violet core).
func icon(_ size: CGFloat) -> NSImage {
  NSImage(size: NSSize(width: size, height: size), flipped: false) { r in
    let bg = NSBezierPath(roundedRect: r.insetBy(dx: size * 0.06, dy: size * 0.06), xRadius: size * 0.22, yRadius: size * 0.22)
    NSGradient(colors: [NSColor(srgbRed: 0.13, green: 0.22, blue: 0.42, alpha: 1), NSColor(srgbRed: 0.05, green: 0.09, blue: 0.22, alpha: 1)])!
      .draw(in: bg, angle: -90)
    let c = NSPoint(x: r.midX, y: r.midY)
    let t = size * 0.2
    let ang = CGFloat(35) * .pi / 180  // counter-clockwise rotation of the arrowhead
    func rot(_ x: CGFloat, _ y: CGFloat) -> NSPoint {
      NSPoint(x: c.x + size * 0.02 + x * cos(ang) - y * sin(ang), y: c.y + x * sin(ang) + y * cos(ang))
    }
    func arrow() -> NSBezierPath {
      let p = NSBezierPath()
      p.move(to: rot(-t * 0.75, t * 1.0))
      p.line(to: rot(t * 1.15, 0))
      p.line(to: rot(-t * 0.75, -t * 1.0))
      p.close()
      p.lineJoinStyle = .round
      return p
    }
    NSGraphicsContext.saveGraphicsState()
    bg.addClip()
    // Glow plus white rim: a fat white stroke with a blue shadow.
    let glow = NSShadow()
    glow.shadowColor = NSColor(srgbRed: 0.35, green: 0.55, blue: 1, alpha: 0.95)
    glow.shadowBlurRadius = size * 0.08
    glow.set()
    let rim = arrow()
    rim.lineWidth = size * 0.13
    NSColor.white.setFill()
    NSColor.white.setStroke()
    rim.fill()
    rim.stroke()
    NSGraphicsContext.restoreGraphicsState()
    // Core: blue at the edge, violet in the middle; slightly thinner so the white rim shows.
    let core = arrow()
    core.lineWidth = size * 0.075
    NSGraphicsContext.saveGraphicsState()
    core.addClip()
    NSGradient(colors: [
      NSColor(srgbRed: 0.42, green: 0.35, blue: 0.98, alpha: 1), NSColor(srgbRed: 0.45, green: 0.62, blue: 1.0, alpha: 1),
    ], atLocations: [0, 1], colorSpace: .sRGB)!.draw(in: core.bounds.insetBy(dx: -size * 0.1, dy: -size * 0.1), relativeCenterPosition: .zero)
    NSGraphicsContext.restoreGraphicsState()
    // The clip above only covers the fill; stroke the same path with the gradient's edge colour for soft corners.
    NSColor(srgbRed: 0.45, green: 0.62, blue: 1.0, alpha: 1).setStroke()
    core.stroke()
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
