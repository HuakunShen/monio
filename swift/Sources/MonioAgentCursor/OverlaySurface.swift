// OverlaySurface: one transparent, borderless, non-activating NSPanel that hosts a root CALayer. It is the shared
// overlay primitive for on-screen marks. It never takes focus, never receives clicks (clicks fall through to the
// app underneath), and sits above normal windows on every Space, including over full-screen apps.
//
// The panel is created lazily on the first show and destroyed on hide. An empty overlay therefore holds no window
// and no display link, which matters because a static scene must cost nothing per frame.
//
// Coordinates: monio speaks global top-left, y-down points everywhere (see `Pt` in CursorMotion). Cocoa window
// frames are bottom-left, y-up, anchored at the primary screen. `OverlayCoordinates` converts between the two.
#if canImport(AppKit)
import AppKit
import QuartzCore

/// Pure conversions between monio's global top-left points, normalized display rects and Cocoa y-up frames.
/// Functions that need the primary screen height take it as a parameter, so they are testable without a display.
public enum OverlayCoordinates {
  /// Height of the primary screen. Global top-left space is anchored on it, and Cocoa's origin is its bottom-left.
  @MainActor
  public static var primaryScreenHeight: CGFloat {
    primaryScreen?.frame.height ?? 0
  }

  /// The primary screen: the one whose Cocoa frame starts at (0, 0). Falls back to the first screen.
  @MainActor
  public static var primaryScreen: NSScreen? {
    NSScreen.screens.first(where: { $0.frame.origin == .zero }) ?? NSScreen.screens.first
  }

  public static func cocoaPoint(fromGlobal p: CGPoint, primaryHeight h: CGFloat) -> CGPoint {
    CGPoint(x: p.x, y: h - p.y)
  }

  public static func globalPoint(fromCocoa p: CGPoint, primaryHeight h: CGFloat) -> CGPoint {
    CGPoint(x: p.x, y: h - p.y)
  }

  /// A global top-left rect (its `minY` is the top edge) as a Cocoa frame (its `minY` is the bottom edge).
  public static func cocoaRect(fromGlobal r: CGRect, primaryHeight h: CGFloat) -> CGRect {
    CGRect(x: r.minX, y: h - r.maxY, width: r.width, height: r.height)
  }

  public static func globalRect(fromCocoa r: CGRect, primaryHeight h: CGFloat) -> CGRect {
    CGRect(x: r.minX, y: h - r.maxY, width: r.width, height: r.height)
  }

  /// A global rect in a display's normalized space: (0,0) is the display's top-left, (1,1) its bottom-right.
  /// A degenerate display (zero width or height) maps to `.zero` rather than dividing by zero.
  public static func normalizedRect(_ r: CGRect, in display: CGRect) -> CGRect {
    guard display.width > 0, display.height > 0 else { return .zero }
    return CGRect(
      x: (r.minX - display.minX) / display.width,
      y: (r.minY - display.minY) / display.height,
      width: r.width / display.width,
      height: r.height / display.height)
  }

  public static func globalRect(fromNormalized n: CGRect, in display: CGRect) -> CGRect {
    CGRect(
      x: display.minX + n.minX * display.width,
      y: display.minY + n.minY * display.height,
      width: n.width * display.width,
      height: n.height * display.height)
  }

  /// A normalized point (y down) as a point in a root layer of `size` (Cocoa layer space, y up).
  public static func layerPoint(fromNormalized p: CGPoint, size: CGSize) -> CGPoint {
    CGPoint(x: p.x * size.width, y: (1 - p.y) * size.height)
  }

  /// A normalized rect (y down) as a rect in a root layer of `size` (Cocoa layer space, y up).
  public static func layerRect(fromNormalized n: CGRect, size: CGSize) -> CGRect {
    CGRect(
      x: n.minX * size.width,
      y: (1 - n.maxY) * size.height,
      width: n.width * size.width,
      height: n.height * size.height)
  }

  /// The global top-left frame of a screen, in the same space as every other monio point.
  @MainActor
  public static func globalFrame(of screen: NSScreen) -> CGRect {
    globalRect(fromCocoa: screen.frame, primaryHeight: primaryScreenHeight)
  }

  /// The screen that contains the global point, or nil when the point is off every display.
  @MainActor
  public static func screen(containing p: CGPoint) -> NSScreen? {
    let cocoa = cocoaPoint(fromGlobal: p, primaryHeight: primaryScreenHeight)
    return NSScreen.screens.first(where: { $0.frame.contains(cocoa) })
  }

  /// The screen whose frame overlaps the global rect the most, or nil when nothing overlaps.
  @MainActor
  public static func screen(bestFor rect: CGRect) -> NSScreen? {
    let target = cocoaRect(fromGlobal: rect, primaryHeight: primaryScreenHeight)
    var best: (screen: NSScreen, area: CGFloat)?
    for screen in NSScreen.screens {
      let overlap = screen.frame.intersection(target)
      guard !overlap.isNull else { continue }
      let area = overlap.width * overlap.height
      if area > (best?.area ?? 0) { best = (screen, area) }
    }
    return best?.screen
  }
}

/// Mouse drag phase forwarded when `OverlaySurface.interactiveMouseEnabled` is turned on explicitly.
public enum OverlayDragPhase: Equatable, Sendable {
  case began, changed, ended, cancelled
}

private final class OverlayCanvasView: NSView {
  var dragHandler: ((CGPoint, OverlayDragPhase) -> Void)?

  private func normalizedPoint(for event: NSEvent) -> CGPoint? {
    let w = bounds.width, h = bounds.height
    guard w > 0, h > 0 else { return nil }
    let local = convert(event.locationInWindow, from: nil)
    let nx = min(1, max(0, local.x / w))
    let ny = min(1, max(0, 1 - (local.y / h)))
    return CGPoint(x: nx, y: ny)
  }

  override func mouseDown(with event: NSEvent) {
    if let p = normalizedPoint(for: event) { dragHandler?(p, .began) }
  }

  override func mouseDragged(with event: NSEvent) {
    if let p = normalizedPoint(for: event) { dragHandler?(p, .changed) }
  }

  override func mouseUp(with event: NSEvent) {
    if let p = normalizedPoint(for: event) { dragHandler?(p, .ended) }
  }
}

/// A click-through overlay window that hosts a root layer. The owner adds sublayers to `rootLayer`.
@MainActor
public final class OverlaySurface {
  /// The layer hosted by the panel. Its bounds are the overlay's size, in Cocoa layer space (y up).
  public let rootLayer = CALayer()
  /// The area the overlay covers, as a global top-left, y-down frame.
  public private(set) var globalFrame: CGRect
  private var panel: NSPanel?
  /// Default `false` (strict click-through pass-through). Set `true` only during explicit brush capture.
  public var interactiveMouseEnabled = false {
    didSet {
      panel?.ignoresMouseEvents = !interactiveMouseEnabled
    }
  }
  public var onPointerDrag: ((CGPoint, OverlayDragPhase) -> Void)? {
    didSet {
      (panel?.contentView as? OverlayCanvasView)?.dragHandler = onPointerDrag
    }
  }

  public init(globalFrame: CGRect) {
    self.globalFrame = globalFrame
  }

  /// True while the NSPanel exists. A hidden (released) surface reports false.
  public var hasPanel: Bool { panel != nil }

  public var isVisible: Bool { panel?.isVisible ?? false }

  /// Expose panel click-through state for tests without leaking NSPanel.
  public var ignoresMouseEvents: Bool { panel?.ignoresMouseEvents ?? !interactiveMouseEnabled }

  /// Show the overlay. The panel is created on the first call; later calls only bring it forward if needed.
  public func show() {
    if panel == nil {
      panel = makePanel()
      apply(globalFrame, to: panel)
    }
    panel?.ignoresMouseEvents = !interactiveMouseEnabled
    guard let panel, !panel.isVisible else { return }
    panel.orderFrontRegardless()
  }

  /// Hide the overlay and release its panel. Restores click-through state before releasing.
  public func hide() {
    guard let released = panel else { return }
    interactiveMouseEnabled = false
    released.ignoresMouseEvents = true
    panel = nil
    released.orderOut(nil)
    released.contentView = nil
  }

  /// Move or resize the overlay. Applied immediately when a panel exists.
  public func setGlobalFrame(_ frame: CGRect) {
    globalFrame = frame
    apply(frame, to: panel)
  }

  private func apply(_ frame: CGRect, to panel: NSPanel?) {
    guard let panel else { return }
    let cocoa = OverlayCoordinates.cocoaRect(fromGlobal: frame, primaryHeight: OverlayCoordinates.primaryScreenHeight)
    panel.setFrame(cocoa, display: true)
    rootLayer.bounds = CGRect(origin: .zero, size: frame.size)
  }

  private func makePanel() -> NSPanel {
    let panel = NSPanel(
      contentRect: .zero,
      styleMask: [.borderless, .nonactivatingPanel],
      backing: .buffered,
      defer: false)
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = false
    panel.ignoresMouseEvents = !interactiveMouseEnabled
    panel.level = .screenSaver
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
    panel.hidesOnDeactivate = false
    panel.isReleasedWhenClosed = false
    let view = OverlayCanvasView(frame: NSRect(origin: .zero, size: globalFrame.size))
    view.autoresizingMask = [.width, .height]
    view.wantsLayer = true
    view.layer = rootLayer
    view.dragHandler = onPointerDrag
    panel.contentView = view
    return panel
  }
}
#endif
