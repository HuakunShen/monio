// monio-fixture-window: two solid-color windows in one process (A red, B blue) so capture
// tests never touch real user content. Prints "A=<windowNumber> B=<windowNumber>" then runs.
// `--controls`: window A also holds a "Press" button, a "Name" text field and a "Password" secure field (input-control
// tests). The fixture prints what it observes: "clicked N", "text=<value>", "secure-changed" (never the secret),
// "active=<bool>" when its activation changes, so a test can tell what landed and whether it was raised.
// `--first-mouse` (with --controls): the button accepts the first click of an inactive window.
import AppKit

// `--big`: 700x500 windows (fits a laptop screen) whose background is incompressible noise (a PNG of several MB) with a
// solid 200x200 centre block, so full-resolution frames must use the data channel.
let big = CommandLine.arguments.contains("--big")
let animate = CommandLine.arguments.contains("--animate")

let app = NSApplication.shared
app.setActivationPolicy(.regular)

final class SolidView: NSView {
  let color: NSColor
  var tick: Int = 0
  init(frame: NSRect, color: NSColor) { self.color = color; super.init(frame: frame) }
  required init?(coder: NSCoder) { fatalError() }
  /// Random pixels, generated once (drawing noise every frame would be slow).
  lazy var noise: NSImage? = {
    guard big, let r = NSBitmapImageRep(bitmapDataPlanes: nil, pixelsWide: 2000, pixelsHigh: 1400, bitsPerSample: 8, samplesPerPixel: 4, hasAlpha: true, isPlanar: false, colorSpaceName: .deviceRGB, bytesPerRow: 0, bitsPerPixel: 0) else { return nil }
    arc4random_buf(r.bitmapData!, r.bytesPerRow * 1400)  // one call: per-byte random is far too slow in debug
    for i in stride(from: 3, to: r.bytesPerRow * 1400, by: 4) { r.bitmapData![i] = 255 }
    let img = NSImage(size: NSSize(width: 700, height: 500)); img.addRepresentation(r); return img
  }()
  override func draw(_ dirtyRect: NSRect) {
    color.setFill()
    bounds.fill()
    if big, let n = noise {
      n.draw(in: bounds)
      color.setFill()
      NSRect(x: bounds.midX - 100, y: bounds.midY - 100, width: 200, height: 200).fill()
    }
    if animate {
      ((tick % 2 == 0) ? NSColor.white : NSColor.black).setFill()
      NSRect(x: 4, y: 4, width: 6, height: 6).fill()
    }
  }
}

func make(_ title: String, _ color: NSColor, x: CGFloat) -> NSWindow {
  let w = NSWindow(
    contentRect: NSRect(x: x, y: big ? 100 : 300, width: big ? 700 : 320, height: big ? 500 : 240), styleMask: [.titled, .closable],
    backing: .buffered, defer: false)
  w.title = title
  w.isReleasedWhenClosed = false
  w.contentView = SolidView(frame: w.contentView!.bounds, color: color)
  w.orderFrontRegardless()
  return w
}
let a = make("Monio Fixture A", NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1), x: 80)
let controls = CommandLine.arguments.contains("--controls")

final class Target: NSObject {
  var clicks = 0
  @objc func pressed(_ sender: Any?) {
    clicks += 1
    print("clicked \(clicks)")
    fflush(stdout)
  }
}
let target = Target()
/// `--first-mouse`: the button takes the click that would otherwise only activate an inactive window (AppKit's
/// acceptsFirstMouse), to tell "event never arrived" from "arrived and swallowed by the first-click rule".
final class FirstMouseButton: NSButton {
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
}
final class InteractivePadView: NSView {
  let firstMouse: Bool
  private var dragStart: CGPoint?

  init(frame: NSRect, firstMouse: Bool) {
    self.firstMouse = firstMouse
    super.init(frame: frame)
  }
  required init?(coder: NSCoder) { fatalError() }

  override var acceptsFirstResponder: Bool { true }
  override func acceptsFirstMouse(for event: NSEvent?) -> Bool { firstMouse }

  override func draw(_ dirtyRect: NSRect) {
    NSColor.black.withAlphaComponent(0.22).setFill()
    bounds.fill()
    NSColor.white.withAlphaComponent(0.45).setStroke()
    NSBezierPath(rect: bounds.insetBy(dx: 0.5, dy: 0.5)).stroke()
  }

  override func mouseDown(with event: NSEvent) {
    window?.makeFirstResponder(self)
    dragStart = convert(event.locationInWindow, from: nil)
    if event.clickCount >= 2 {
      print("double-clicked")
      fflush(stdout)
    }
  }

  override func mouseUp(with event: NSEvent) {
    guard let start = dragStart else { return }
    dragStart = nil
    let end = convert(event.locationInWindow, from: nil)
    let dist = hypot(end.x - start.x, end.y - start.y)
    if dist >= 10 {
      print(String(format: "drag=%.0f,%.0f->%.0f,%.0f", start.x, start.y, end.x, end.y))
      fflush(stdout)
    }
  }

  override func keyDown(with event: NSEvent) {
    print("key=\(event.charactersIgnoringModifiers ?? "") mods=\(event.modifierFlags.rawValue)")
    fflush(stdout)
  }

  override func performKeyEquivalent(with event: NSEvent) -> Bool {
    let mods = event.modifierFlags.intersection([.command, .option, .control, .shift])
    if mods.contains(.command) || mods.contains(.control) || mods.contains(.option) {
      print("hotkey=\(event.charactersIgnoringModifiers ?? "") mods=\(event.modifierFlags.rawValue)")
      fflush(stdout)
      return true
    }
    return super.performKeyEquivalent(with: event)
  }
}

let firstMouse = CommandLine.arguments.contains("--first-mouse")
var observers: [Any] = []
if controls {
  let v = a.contentView!
  let button =
    firstMouse
    ? FirstMouseButton(title: "Press", target: target, action: #selector(Target.pressed(_:)))
    : NSButton(title: "Press", target: target, action: #selector(Target.pressed(_:)))
  button.frame = NSRect(x: 20, y: 180, width: 100, height: 30)
  let name = NSTextField(frame: NSRect(x: 20, y: 130, width: 200, height: 24))
  name.placeholderString = "Name"
  name.setAccessibilityTitle("Name")
  let secret = NSSecureTextField(frame: NSRect(x: 20, y: 90, width: 200, height: 24))
  secret.setAccessibilityTitle("Password")
  let pad = InteractivePadView(frame: NSRect(x: 20, y: 12, width: 280, height: 68), firstMouse: firstMouse)
  for c: NSView in [button, name, secret, pad] { v.addSubview(c) }
  // Poll: AX value changes do not send controlTextDidChange, and the poll sees both paths.
  final class Seen: @unchecked Sendable { var name = ""; var secret = "" }
  let seen = Seen()
  Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { _ in
    MainActor.assumeIsolated {
      let n = name.currentEditor()?.string ?? name.stringValue
      if n != seen.name { seen.name = n; print("text=\(n)"); fflush(stdout) }
      let s = secret.currentEditor()?.string ?? secret.stringValue
      if s != seen.secret { seen.secret = s; print("secure-changed"); fflush(stdout) }
    }
  }
  for (n, on) in [(NSApplication.didBecomeActiveNotification, true), (NSApplication.didResignActiveNotification, false)] {
    observers.append(NotificationCenter.default.addObserver(forName: n, object: nil, queue: .main) { _ in
      print("active=\(on)"); fflush(stdout)
    })
  }
}
let b = make("Monio Fixture B", NSColor(srgbRed: 0, green: 0, blue: 1, alpha: 1), x: big ? 740 : 440)
if animate {
  observers.append(Timer.scheduledTimer(withTimeInterval: 1.0 / 30.0, repeats: true) { _ in
    MainActor.assumeIsolated {
      for win in [a, b] {
        if let v = win.contentView as? SolidView {
          v.tick &+= 1
          v.needsDisplay = true
        }
      }
    }
  })
}
print("A=\(a.windowNumber) B=\(b.windowNumber)")
fflush(stdout)
app.run()
