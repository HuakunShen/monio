// A visible "agent cursor": a click-through overlay that shows where an agent is acting, without touching the real
// pointer, focus or z-order of any app. Same technique as computer-use drivers:
//   * one borderless, non-activating NSPanel per cursor, level above normal windows, `ignoresMouseEvents = true`
//     (clicks fall through), on every Space and over full-screen apps (`canJoinAllSpaces`, `fullScreenAuxiliary`);
//   * the panel is just sprite-sized and is moved each display frame along a planned trajectory (CursorMotion);
//   * the arrow is a Core Animation layer: rounded tilted arrowhead, soft halo, heading rotation while it travels,
//     a slow idle float, a click ripple ring and a small press (squish) on each click.
// It is a visual aid only; it is never an authorization signal and never delivers input.
#if canImport(AppKit)
import AppKit
import QuartzCore

public struct CursorStyle: Sendable {
  public var color: NSColor = NSColor(calibratedRed: 0.30, green: 0.62, blue: 1.0, alpha: 1)
  public var size: CGFloat = 30
  public var halo = true
  public var float = true
  public var rotateWithHeading = true
  public var ripple = true
  public var squish = true
  public var idleHideSeconds: Double? = 4
  public init() {}
}

@MainActor
public final class AgentCursor {
  public var style: CursorStyle { didSet { rebuildSprite() } }
  public var motion = MotionParams()
  private let panel: NSPanel
  private let root = CALayer()
  private let arrow = CAShapeLayer()
  private let halo = CAShapeLayer()
  private var timer: Timer?
  private var tip = Pt(0, 0)  // current tip, y-down global points
  private var visible = false
  private var floatClock: Double = 0
  private var floatGain: Double = 1  // 0 while pressing, eases back to 1
  private var lastActivity = CACurrentMediaTime()
  private var traj: Trajectory?
  private var trajStart = 0.0
  private var onArrive: (() -> Void)?
  private var onFinish: (() -> Void)?
  private let pad: CGFloat = 70  // room for halo, ripple and float around the sprite

  public init(style: CursorStyle = CursorStyle()) {
    self.style = style
    let side = style.size + 2 * 70
    panel = NSPanel(
      contentRect: NSRect(x: 0, y: 0, width: side, height: side),
      styleMask: [.borderless, .nonactivatingPanel], backing: .buffered, defer: false)
    panel.isOpaque = false
    panel.backgroundColor = .clear
    panel.hasShadow = false
    panel.ignoresMouseEvents = true
    panel.level = .screenSaver
    panel.collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
    panel.hidesOnDeactivate = false
    panel.isReleasedWhenClosed = false
    let v = NSView(frame: panel.contentRect(forFrameRect: panel.frame))
    v.wantsLayer = true
    v.layer = root
    root.addSublayer(halo)
    root.addSublayer(arrow)
    panel.contentView = v
    rebuildSprite()
  }

  // MARK: geometry helpers (global y-down <-> Cocoa y-up on the primary screen)
  private var primaryHeight: CGFloat { NSScreen.screens.first?.frame.height ?? 0 }
  private func cocoa(_ p: Pt) -> NSPoint { NSPoint(x: p.x, y: primaryHeight - p.y) }

  private func spritePath(_ s: CGFloat) -> CGPath {
    // Rounded, slightly tilted arrowhead (not the system cursor shape): three rounded corners, tip at (0,0),
    // pointing up-left like a pointer, defined in a y-up layer space with the tip at the layer origin.
    let p = CGMutablePath()
    let tipPt = CGPoint(x: 0, y: 0)
    let a = CGPoint(x: s * 0.62, y: -s * 0.30)
    let b = CGPoint(x: s * 0.28, y: -s * 0.34)
    let c = CGPoint(x: s * 0.30, y: -s * 0.78)
    let r = s * 0.12
    p.move(to: CGPoint(x: tipPt.x + r * 0.4, y: tipPt.y - r * 0.8))
    p.addArc(tangent1End: tipPt, tangent2End: a, radius: r)
    p.addArc(tangent1End: a, tangent2End: b, radius: r)
    p.addArc(tangent1End: b, tangent2End: c, radius: r * 1.4)
    p.addArc(tangent1End: c, tangent2End: tipPt, radius: r)
    p.closeSubpath()
    return p
  }

  private func rebuildSprite() {
    let s = style.size
    let center = CGPoint(x: panel.frame.width / 2, y: panel.frame.height / 2)
    // Layers cover the whole panel with the anchor (and so the rotation centre) at the tip, which sits at the
    // panel centre; the path is drawn relative to the tip.
    for l in [arrow, halo] {
      l.bounds = CGRect(x: 0, y: 0, width: panel.frame.width, height: panel.frame.height)
      l.anchorPoint = CGPoint(x: 0.5, y: 0.5)
      l.position = center
    }
    var move = CGAffineTransform(translationX: center.x, y: center.y)
    arrow.path = spritePath(s).copy(using: &move)
    arrow.fillColor = style.color.cgColor
    arrow.strokeColor = NSColor.white.withAlphaComponent(0.92).cgColor
    arrow.lineWidth = 2.2
    arrow.lineJoin = .round
    arrow.shadowColor = NSColor.black.cgColor
    arrow.shadowOpacity = 0.35
    arrow.shadowRadius = 3
    arrow.shadowOffset = CGSize(width: 0, height: -1.5)
    halo.path = CGPath(ellipseIn: CGRect(x: -s * 0.2, y: -s * 0.9, width: s * 1.1, height: s * 1.1), transform: &move)
    halo.fillColor = style.color.withAlphaComponent(0.20).cgColor
    halo.isHidden = !style.halo
    halo.shadowColor = style.color.cgColor
    halo.shadowOpacity = 0.6
    halo.shadowRadius = 10
  }

  // MARK: public API
  /// Show the cursor at `p` (global y-down points) without animating.
  public func show(at p: Pt) {
    tip = p
    ensureVisible()
    render(heading: 0, floatTilt: 0, floatOffset: (0, 0), scale: 1)
  }

  public func hide(animated: Bool = true) {
    guard visible else { return }
    visible = false
    stopTimer()
    if animated {
      NSAnimationContext.runAnimationGroup({ ctx in
        ctx.duration = 0.25
        panel.animator().alphaValue = 0
      }, completionHandler: { [panel] in MainActor.assumeIsolated { panel.orderOut(nil) } })
    } else {
      panel.orderOut(nil)
    }
  }

  /// Glide to `p`. `targetWidth` shrinks/lengthens the approach (Fitts). Calls `completion` once settled.
  public func move(to p: Pt, targetWidth: Double? = nil, completion: (() -> Void)? = nil) {
    ensureVisible()
    var m = motion
    if let w = targetWidth { m.targetWidth = w }
    traj = MotionPlanner.plan(from: tip, to: p, params: m)
    trajStart = CACurrentMediaTime()
    onFinish = completion
    lastActivity = trajStart
    startTimer()
  }

  /// Glide to `p`, then show a click: the float settles to zero, the arrow presses and a ripple ring expands.
  public func click(at p: Pt, completion: (() -> Void)? = nil) {
    move(to: p) { [weak self] in
      guard let self else { return }
      self.pulse()
      DispatchQueue.main.asyncAfter(deadline: .now() + 0.32) { completion?() }
    }
  }

  /// The click effect alone: press (squish) and ripple at the current tip.
  public func pulse() {
    lastActivity = CACurrentMediaTime()
    floatGain = 0
    if style.squish {
      let a = CAKeyframeAnimation(keyPath: "transform.scale")
      a.values = [1.0, 0.82, 1.06, 1.0]
      a.keyTimes = [0, 0.3, 0.7, 1]
      a.duration = 0.28
      a.timingFunction = CAMediaTimingFunction(name: .easeOut)
      arrow.add(a, forKey: "squish")
    }
    if style.ripple {
      let ring = CAShapeLayer()
      let c = CGPoint(x: panel.frame.width / 2, y: panel.frame.height / 2)
      ring.path = CGPath(ellipseIn: CGRect(x: -1, y: -1, width: 2, height: 2), transform: nil)
      ring.position = c
      ring.fillColor = nil
      ring.strokeColor = style.color.cgColor
      ring.lineWidth = 2.5
      root.insertSublayer(ring, below: arrow)
      let grow = CABasicAnimation(keyPath: "transform.scale")
      grow.fromValue = 4; grow.toValue = 30
      let fade = CABasicAnimation(keyPath: "opacity")
      fade.fromValue = 0.9; fade.toValue = 0
      let g = CAAnimationGroup()
      g.animations = [grow, fade]; g.duration = 0.5
      g.timingFunction = CAMediaTimingFunction(name: .easeOut)
      g.isRemovedOnCompletion = false; g.fillMode = .forwards
      CATransaction.begin()
      CATransaction.setCompletionBlock { ring.removeFromSuperlayer() }
      ring.add(g, forKey: "ripple")
      CATransaction.commit()
    }
  }

  // MARK: frame loop
  private func ensureVisible() {
    if !visible {
      visible = true
      panel.alphaValue = 1
      panel.orderFrontRegardless()
    }
  }
  private func startTimer() {
    guard timer == nil else { return }
    let t = Timer(timeInterval: 1.0 / 60.0, repeats: true) { [weak self] _ in
      MainActor.assumeIsolated { self?.tick() }
    }
    RunLoop.main.add(t, forMode: .common)
    timer = t
  }
  private func stopTimer() { timer?.invalidate(); timer = nil }

  private func tick() {
    let now = CACurrentMediaTime()
    var heading = 0.0
    var moving = false
    if let tr = traj {
      let s = tr.sample(at: now - trajStart)
      tip = s.pos
      heading = style.rotateWithHeading ? s.heading : 0
      moving = !s.finished
      if s.arrived, let cb = onArrive { onArrive = nil; cb() }
      if s.finished {
        traj = nil
        let cb = onFinish; onFinish = nil
        cb?()
      }
    }
    // Slow idle float (4 s loop). It has its own clock and eases to zero around clicks.
    floatClock += 1.0 / 60.0
    floatGain = min(1, floatGain + 1.0 / 30.0)
    var off = (0.0, 0.0), tilt = 0.0
    if style.float {
      let ph = floatClock / 4.0 * 2 * .pi
      off = (sin(ph) * 3.3 * floatGain, sin(2 * ph) * 3.9 * floatGain)
      tilt = sin(2 * ph) * (2.5 * .pi / 180) * floatGain
    }
    render(heading: heading, floatTilt: tilt, floatOffset: off, scale: 1)
    if !moving, let idle = style.idleHideSeconds, now - lastActivity > idle, traj == nil {
      hide()
    }
  }

  private func render(heading: Double, floatTilt: Double, floatOffset: (Double, Double), scale: CGFloat) {
    let p = cocoa(Pt(tip.x + floatOffset.0, tip.y + floatOffset.1))
    panel.setFrameOrigin(NSPoint(x: p.x - panel.frame.width / 2, y: p.y - panel.frame.height / 2))
    CATransaction.begin()
    CATransaction.setDisableActions(true)
    // layer rotation is counter-clockwise in a y-up layer; our heading is clockwise from "up".
    let rot = -(heading + floatTilt)
    arrow.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(rot)))
    halo.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(rot)))
    CATransaction.commit()
  }
}
#endif
