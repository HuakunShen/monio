// monio-fixture-window: two solid-color windows in one process (A red, B blue) so capture
// tests never touch real user content. Prints "A=<windowNumber> B=<windowNumber>" then runs.
import AppKit

// `--big`: 700x500 windows (fits a laptop screen) whose background is incompressible noise (a PNG of several MB) with a
// solid 200x200 centre block, so full-resolution frames must use the data channel.
let big = CommandLine.arguments.contains("--big")

let app = NSApplication.shared
app.setActivationPolicy(.regular)

final class SolidView: NSView {
  let color: NSColor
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
let b = make("Monio Fixture B", NSColor(srgbRed: 0, green: 0, blue: 1, alpha: 1), x: big ? 740 : 440)
print("A=\(a.windowNumber) B=\(b.windowNumber)")
fflush(stdout)
app.run()
