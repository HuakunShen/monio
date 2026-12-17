// monio-fixture-window: two solid-color windows in one process (A red, B blue) so capture
// tests never touch real user content. Prints "A=<windowNumber> B=<windowNumber>" then runs.
import AppKit

let app = NSApplication.shared
app.setActivationPolicy(.regular)

final class SolidView: NSView {
  let color: NSColor
  init(frame: NSRect, color: NSColor) { self.color = color; super.init(frame: frame) }
  required init?(coder: NSCoder) { fatalError() }
  override func draw(_ dirtyRect: NSRect) {
    color.setFill()
    bounds.fill()
  }
}

func make(_ title: String, _ color: NSColor, x: CGFloat) -> NSWindow {
  let w = NSWindow(
    contentRect: NSRect(x: x, y: 300, width: 320, height: 240), styleMask: [.titled, .closable],
    backing: .buffered, defer: false)
  w.title = title
  w.isReleasedWhenClosed = false
  w.contentView = SolidView(frame: w.contentView!.bounds, color: color)
  w.orderFrontRegardless()
  return w
}
let a = make("Monio Fixture A", NSColor(srgbRed: 1, green: 0, blue: 0, alpha: 1), x: 80)
let b = make("Monio Fixture B", NSColor(srgbRed: 0, green: 0, blue: 1, alpha: 1), x: 440)
print("A=\(a.windowNumber) B=\(b.windowNumber)")
fflush(stdout)
app.run()
