// The "drag this app into the list" helper that System Settings itself does not provide.
// After the user opens a Privacy pane from the guide, this floating panel sits at the bottom of the
// System Settings window and shows the app's icon; dragging it into the pane's app list authorizes
// the app (it is the same file drop the "+" button performs). It never touches TCC itself.
import AppKit

/// Draggable app icon: a drag session carrying the app bundle's file URL.
@MainActor
final class DraggableAppIcon: NSView, NSDraggingSource {
  let bundleURL: URL
  let image: NSImage
  init(bundleURL: URL, size: CGFloat) {
    self.bundleURL = bundleURL
    self.image = NSWorkspace.shared.icon(forFile: bundleURL.path)
    super.init(frame: NSRect(x: 0, y: 0, width: size, height: size))
    toolTip = bundleURL.lastPathComponent
  }
  required init?(coder: NSCoder) { fatalError() }
  override func draw(_ dirtyRect: NSRect) { image.draw(in: bounds) }
  override func mouseDown(with event: NSEvent) {}  // accept the click so mouseDragged arrives
  override func mouseDragged(with event: NSEvent) {
    let item = NSDraggingItem(pasteboardWriter: bundleURL as NSURL)
    item.setDraggingFrame(bounds, contents: image)
    beginDraggingSession(with: [item], event: event, source: self)
  }
  func draggingSession(_ s: NSDraggingSession, sourceOperationMaskFor c: NSDraggingContext) -> NSDragOperation { .copy }
  override func resetCursorRects() { addCursorRect(bounds, cursor: .openHand) }
}

@MainActor
public final class DragToAuthorizePanel {
  private var panel: NSPanel?
  private var follow: Timer?
  public init() {}

  /// `title` is the instruction line, `appName` the label next to the icon.
  public func show(title: String, appName: String, bundleURL: URL = Bundle.main.bundleURL) {
    close()
    let width: CGFloat = 560, height: CGFloat = 128
    let p = NSPanel(
      contentRect: NSRect(x: 0, y: 0, width: width, height: height),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    p.level = .floating
    p.isFloatingPanel = true
    p.hidesOnDeactivate = false
    p.isMovableByWindowBackground = false
    p.hasShadow = true
    p.backgroundColor = .clear
    p.isOpaque = false
    p.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary]

    let card = NSVisualEffectView(frame: NSRect(x: 0, y: 0, width: width, height: height))
    card.material = .popover
    card.state = .active
    card.wantsLayer = true
    card.layer?.cornerRadius = 16
    card.layer?.masksToBounds = true

    let arrow = NSImageView(frame: NSRect(x: 20, y: height - 52, width: 28, height: 28))
    arrow.image = NSImage(systemSymbolName: "arrow.up", accessibilityDescription: nil)
    arrow.contentTintColor = .systemBlue
    let label = NSTextField(labelWithString: title)
    label.font = .systemFont(ofSize: 15, weight: .medium)
    label.frame = NSRect(x: 58, y: height - 50, width: width - 120, height: 24)
    let close = NSButton(frame: NSRect(x: width - 40, y: height - 46, width: 24, height: 24))
    close.bezelStyle = .regularSquare
    close.isBordered = false
    close.image = NSImage(systemSymbolName: "xmark.circle.fill", accessibilityDescription: "Close")
    close.contentTintColor = .secondaryLabelColor
    close.target = self
    close.action = #selector(closeClicked)

    let row = NSView(frame: NSRect(x: 16, y: 14, width: width - 32, height: 56))
    row.wantsLayer = true
    row.layer?.backgroundColor = NSColor.controlBackgroundColor.withAlphaComponent(0.6).cgColor
    row.layer?.cornerRadius = 10
    let icon = DraggableAppIcon(bundleURL: bundleURL, size: 40)
    icon.frame.origin = NSPoint(x: 8, y: 8)
    let name = NSTextField(labelWithString: appName)
    name.font = .systemFont(ofSize: 15)
    name.frame = NSRect(x: 60, y: 18, width: width - 120, height: 20)
    row.addSubview(icon)
    row.addSubview(name)
    for v in [arrow, label, close, row] { card.addSubview(v) }
    p.contentView = card
    panel = p
    reposition()
    p.orderFrontRegardless()
    // Follow the Settings window if the user moves it.
    follow = Timer.scheduledTimer(withTimeInterval: 0.5, repeats: true) { [weak self] _ in
      MainActor.assumeIsolated { self?.reposition() }
    }
  }

  public var isShown: Bool { panel?.isVisible ?? false }

  @objc private func closeClicked() { close() }

  public func close() {
    follow?.invalidate()
    follow = nil
    panel?.orderOut(nil)
    panel = nil
  }

  /// Bottom-centre of the System Settings window (window bounds need no special permission);
  /// bottom-centre of the main screen when Settings is not on screen.
  private func reposition() {
    guard let p = panel else { return }
    let screen = NSScreen.main ?? NSScreen.screens[0]
    var origin = NSPoint(x: screen.visibleFrame.midX - p.frame.width / 2, y: screen.visibleFrame.minY + 24)
    if let r = Self.settingsWindowFrame(in: screen) {
      origin = NSPoint(x: r.midX - p.frame.width / 2, y: max(screen.visibleFrame.minY, r.minY + 12))
    }
    if p.frame.origin != origin { p.setFrameOrigin(origin) }
  }

  /// Frame (Cocoa coordinates) of the frontmost System Settings window, if any.
  static func settingsWindowFrame(in screen: NSScreen) -> NSRect? {
    guard
      let list = CGWindowListCopyWindowInfo([.optionOnScreenOnly, .excludeDesktopElements], kCGNullWindowID)
        as? [[String: Any]]
    else { return nil }
    let primaryHeight = NSScreen.screens.first?.frame.height ?? screen.frame.height
    for w in list where (w[kCGWindowOwnerName as String] as? String) == "System Settings" {
      guard (w[kCGWindowLayer as String] as? Int) == 0,
        let b = w[kCGWindowBounds as String] as? [String: CGFloat],
        let x = b["X"], let y = b["Y"], let wd = b["Width"], let ht = b["Height"], wd > 300, ht > 300
      else { continue }
      return NSRect(x: x, y: primaryHeight - y - ht, width: wd, height: ht)  // CG is top-left origin
    }
    return nil
  }
}
