// Monio demo app: the permission guide (open the right Settings pane, drag this app into the list).
// `--render-icon <png>` writes the app icon and exits (used by scripts/build-demo-app.sh).
// `--open <capability>` opens that pane's guide on launch (for scripted checks).
import AppKit
import MonioPermissionGuide

let args = CommandLine.arguments

// Icon: dark navy rounded square, a glowing scalloped cloud (white rim, blue-violet core) and a play triangle.
func cloudPath(center c: NSPoint, size s: CGFloat) -> NSBezierPath {
  let p = NSBezierPath()
  let lobes = 9
  for i in 0..<lobes {
    let a = CGFloat(i) / CGFloat(lobes) * 2 * .pi + .pi / 2
    let cx = c.x + cos(a) * s * 0.27, cy = c.y + sin(a) * s * 0.27, r = s * 0.17
    p.append(NSBezierPath(ovalIn: NSRect(x: cx - r, y: cy - r, width: 2 * r, height: 2 * r)))
  }
  let r = s * 0.29
  p.append(NSBezierPath(ovalIn: NSRect(x: c.x - r, y: c.y - r, width: 2 * r, height: 2 * r)))
  p.windingRule = .nonZero
  return p
}

func icon(_ size: CGFloat) -> NSImage {
  NSImage(size: NSSize(width: size, height: size), flipped: false) { r in
    let bg = NSBezierPath(roundedRect: r.insetBy(dx: size * 0.06, dy: size * 0.06), xRadius: size * 0.22, yRadius: size * 0.22)
    NSGradient(colors: [NSColor(srgbRed: 0.13, green: 0.22, blue: 0.42, alpha: 1), NSColor(srgbRed: 0.05, green: 0.09, blue: 0.22, alpha: 1)])!
      .draw(in: bg, angle: -90)
    let c = NSPoint(x: r.midX, y: r.midY)
    let cs = size * 0.76  // cloud size: leaves a margin inside the tile
    NSGraphicsContext.saveGraphicsState()
    bg.addClip()  // the glow must not bleed past the tile
    // Outer glow plus white rim.
    let glow = NSShadow()
    glow.shadowColor = NSColor(srgbRed: 0.35, green: 0.55, blue: 1, alpha: 0.9)
    glow.shadowBlurRadius = size * 0.07
    glow.set()
    NSColor.white.setFill()
    cloudPath(center: c, size: cs).fill()
    NSGraphicsContext.restoreGraphicsState()
    // Core: light blue at the rim fading to violet at the centre.
    let inner = cloudPath(center: c, size: cs * 0.88)
    NSGradient(colors: [
      NSColor(srgbRed: 0.42, green: 0.35, blue: 0.98, alpha: 1), NSColor(srgbRed: 0.45, green: 0.62, blue: 1.0, alpha: 1),
      NSColor(srgbRed: 0.88, green: 0.94, blue: 1.0, alpha: 1),
    ], atLocations: [0, 0.55, 1], colorSpace: .sRGB)!.draw(in: inner, relativeCenterPosition: .zero)
    // Play triangle, slightly right of centre so it looks optically centred.
    let t = size * 0.105
    let tri = NSBezierPath()
    tri.move(to: NSPoint(x: c.x - t * 0.7, y: c.y + t * 1.05))
    tri.line(to: NSPoint(x: c.x + t * 1.25, y: c.y))
    tri.line(to: NSPoint(x: c.x - t * 0.7, y: c.y - t * 1.05))
    tri.close()
    tri.lineJoinStyle = .round
    tri.lineWidth = size * 0.03
    NSColor(srgbRed: 0.07, green: 0.10, blue: 0.28, alpha: 1).setFill()
    NSColor(srgbRed: 0.07, green: 0.10, blue: 0.28, alpha: 1).setStroke()
    tri.fill()
    tri.stroke()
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
