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

/// What the agent is doing. Each state has its own colour so a viewer can read the cursor at a glance.
/// (A visual aid only; colours are not an authorization signal.)
/// A small mark drawn inside the cursor body.
public enum CursorGlyph: String, CaseIterable, Sendable { case none, pause, exclamation, check, cross, question, dot }
/// A looping effect on the cursor.
public enum CursorAnimation: String, CaseIterable, Sendable {
  case none
  case pulse    // breathing opacity (thinking, waiting)
  case shake    // one shake (error)
  case rings    // expanding rings from the body (listening)
}

/// Everything that can vary about how the cursor looks right now. Build one yourself, or start from a
/// `CursorState` preset. Colour, status text, glyph and animation are independent parameters.
public struct CursorAppearance: Sendable {
  public var color: NSColor
  /// Status text shown in a small pill under the cursor; nil hides the pill.
  public var label: String?
  public var glyph: CursorGlyph
  public var animation: CursorAnimation
  public init(color: NSColor, label: String? = nil, glyph: CursorGlyph = .none, animation: CursorAnimation = .none) {
    self.color = color; self.label = label; self.glyph = glyph; self.animation = animation
  }
  public static func hex(_ v: UInt32) -> NSColor {
    NSColor(calibratedRed: CGFloat((v >> 16) & 255) / 255, green: CGFloat((v >> 8) & 255) / 255, blue: CGFloat(v & 255) / 255, alpha: 1)
  }
}

/// Convenience presets. Nothing in the cursor depends on these: they are just named `CursorAppearance`s.
public enum CursorState: String, CaseIterable, Sendable {
  case idle, moving, clicking, typing, scrolling, dragging, listening, thinking, paused, error, done
  public var appearance: CursorAppearance {
    let h = CursorAppearance.hex
    switch self {
    case .idle: return .init(color: h(0xFF7246))
    case .moving: return .init(color: h(0xFF7246), label: "Working")
    case .clicking: return .init(color: h(0x7EAFFF), label: "Clicking")
    case .typing: return .init(color: h(0xB58AFF), label: "Typing")
    case .scrolling: return .init(color: h(0x35C7C7), label: "Scrolling")
    case .dragging: return .init(color: h(0x7EAFFF), label: "Dragging")
    case .listening: return .init(color: h(0xFF7246), label: "Listening", animation: .rings)
    case .thinking: return .init(color: h(0xFF7246), label: "Thinking", animation: .pulse)
    case .paused: return .init(color: h(0xFFBB2E), label: "Paused", glyph: .pause)
    case .error: return .init(color: h(0xFF5577), label: "Can't find it", glyph: .exclamation, animation: .shake)
    case .done: return .init(color: h(0x38C98B), label: "Done", glyph: .check)
    }
  }
}

public struct CursorStyle: Sendable {
  public var color: NSColor = NSColor(calibratedRed: 0.28, green: 0.66, blue: 1.0, alpha: 1)
  public var size: CGFloat = 28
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
  private let gloss = CAShapeLayer()
  private let glyph = CAShapeLayer()
  private let halo = CAGradientLayer()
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
    panel = NSPanel(
      contentRect: NSRect(x: 0, y: 0, width: 360, height: style.size + 2 * 70),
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
    root.addSublayer(gloss)
    root.addSublayer(glyph)
    root.addSublayer(pill)
    pill.addSublayer(pillDot)
    pill.addSublayer(pillText)
    pill.isHidden = true
    panel.contentView = v
    rebuildSprite()
  }

  // MARK: geometry helpers (global y-down <-> Cocoa y-up on the primary screen)
  private var primaryHeight: CGFloat { NSScreen.screens.first?.frame.height ?? 0 }
  private func cocoa(_ p: Pt) -> NSPoint { NSPoint(x: p.x, y: primaryHeight - p.y) }

  private func spritePath(_ s: CGFloat) -> CGPath {
    // Teardrop: a round body with a sharp tip at the origin (pointing up in a y-up layer space), like the
    // companion cursors of voice-driven agents. The tip is softened by the round stroke join.
    let R = s * 0.36, d = s * 0.66
    let t = (d * d - R * R).squareRoot()              // tip -> tangent point distance
    let a = asin(R / d)                               // half-angle at the tip
    let rightT = CGPoint(x: t * sin(a), y: -t * cos(a))
    let leftT = CGPoint(x: -t * sin(a), y: -t * cos(a))
    let c = CGPoint(x: 0, y: -d)
    let p = CGMutablePath()
    p.move(to: .zero)
    p.addLine(to: rightT)
    // arc the long way round the body from the right tangent point to the left one (through the bottom)
    let a0 = atan2(rightT.y - c.y, rightT.x - c.x), a1 = atan2(leftT.y - c.y, leftT.x - c.x)
    p.addArc(center: c, radius: R, startAngle: a0, endAngle: a1, clockwise: true)
    p.closeSubpath()
    return p
  }
  private func glyphPath(for st: CursorGlyph, at c: CGPoint, s: CGFloat) -> CGPath? {
    let p = CGMutablePath()
    switch st {
    case .pause:
      for dx in [-s * 0.07, s * 0.07] { p.move(to: CGPoint(x: c.x + dx, y: c.y - s * 0.09)); p.addLine(to: CGPoint(x: c.x + dx, y: c.y + s * 0.09)) }
    case .exclamation:
      p.move(to: CGPoint(x: c.x, y: c.y + s * 0.10)); p.addLine(to: CGPoint(x: c.x, y: c.y - s * 0.02))
      p.move(to: CGPoint(x: c.x, y: c.y - s * 0.10)); p.addLine(to: CGPoint(x: c.x, y: c.y - s * 0.105))
    case .check:
      p.move(to: CGPoint(x: c.x - s * 0.10, y: c.y)); p.addLine(to: CGPoint(x: c.x - s * 0.02, y: c.y - s * 0.08)); p.addLine(to: CGPoint(x: c.x + s * 0.11, y: c.y + s * 0.09))
    case .cross:
      p.move(to: CGPoint(x: c.x - s * 0.08, y: c.y - s * 0.08)); p.addLine(to: CGPoint(x: c.x + s * 0.08, y: c.y + s * 0.08))
      p.move(to: CGPoint(x: c.x - s * 0.08, y: c.y + s * 0.08)); p.addLine(to: CGPoint(x: c.x + s * 0.08, y: c.y - s * 0.08))
    case .question:
      p.addArc(center: CGPoint(x: c.x, y: c.y + s * 0.04), radius: s * 0.07, startAngle: .pi, endAngle: -.pi / 2, clockwise: true)
      p.addLine(to: CGPoint(x: c.x, y: c.y - s * 0.04))
      p.move(to: CGPoint(x: c.x, y: c.y - s * 0.12)); p.addLine(to: CGPoint(x: c.x, y: c.y - s * 0.125))
    case .dot:
      p.addEllipse(in: CGRect(x: c.x - s * 0.03, y: c.y - s * 0.03, width: s * 0.06, height: s * 0.06))
    default: return nil
    }
    // The sprite leans by `restTilt`; pre-rotate the glyph the other way about the body centre so it reads upright.
    var t = CGAffineTransform(translationX: c.x, y: c.y).rotated(by: CGFloat(-restTilt)).translatedBy(x: -c.x, y: -c.y)
    return p.copy(using: &t)
  }
  private let restTilt: Double = 0.78  // radians counter-clockwise (tip leans up-left)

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
    // Solid session-colour arrowhead with a thin white rim (round joins give the rounded corners) and a tight glow.
    arrow.fillColor = style.color.cgColor
    arrow.strokeColor = NSColor.white.withAlphaComponent(0.95).cgColor
    arrow.lineWidth = s * 0.13
    arrow.lineJoin = .round
    arrow.shadowColor = style.color.cgColor
    arrow.shadowOpacity = 0.9
    arrow.shadowRadius = s * 0.28
    arrow.shadowOffset = .zero
    // Soft radial halo centred on the body of the arrow (about 0.45 s below the tip, before tilt).
    // Gloss highlight and a state glyph, both drawn inside the teardrop body (body centre = 0.66 s below the tip).
    for l in [gloss, glyph] {
      l.bounds = arrow.bounds; l.anchorPoint = CGPoint(x: 0.5, y: 0.5); l.position = center
    }
    let bodyC = CGPoint(x: center.x, y: center.y - s * 0.66)
    gloss.path = CGPath(ellipseIn: CGRect(x: bodyC.x - s * 0.20, y: bodyC.y + s * 0.04, width: s * 0.22, height: s * 0.15), transform: nil)
    gloss.fillColor = NSColor.white.withAlphaComponent(0.42).cgColor
    glyph.strokeColor = NSColor.white.cgColor
    glyph.fillColor = nil
    glyph.lineWidth = s * 0.075
    glyph.lineCap = .round
    glyph.lineJoin = .round
    glyph.path = glyphPath(for: appearance.glyph, at: bodyC, s: s)
    halo.type = .radial
    let r = s * 1.05
    let cyUnit = (center.y - s * 0.45) / panel.frame.height
    halo.startPoint = CGPoint(x: 0.5, y: cyUnit)
    halo.endPoint = CGPoint(x: 0.5 + r / panel.frame.width, y: cyUnit + r / panel.frame.height)
    halo.colors = [style.color.withAlphaComponent(0.34).cgColor, style.color.withAlphaComponent(0.12).cgColor, style.color.withAlphaComponent(0).cgColor]
    halo.locations = [0, 0.45, 1]
    halo.isHidden = !style.halo
  }

  // MARK: public API
  public private(set) var state: CursorState = .idle
  public private(set) var appearance = CursorState.idle.appearance
  public var isVisible: Bool { visible }
  private let pill = CALayer()
  private let pillText = CATextLayer()
  private let pillDot = CALayer()

  /// Apply a preset.
  public func set(state new: CursorState) { state = new; apply(new.appearance) }

  /// Apply any appearance: colour, status text, glyph and animation are independent.
  public func apply(_ a: CursorAppearance) {
    appearance = a
    style.color = a.color            // rebuilds the sprite
    lastActivity = CACurrentMediaTime()
    arrow.removeAnimation(forKey: "state")
    root.sublayers?.filter { $0.name == "listen" }.forEach { $0.removeFromSuperlayer() }
    let sz = style.size
    let bc = CGPoint(x: panel.frame.width / 2, y: panel.frame.height / 2 - sz * 0.66)
    glyph.path = glyphPath(for: a.glyph, at: bc, s: sz)
    switch a.animation {
    case .none: break
    case .shake:
      let k = CAKeyframeAnimation(keyPath: "transform.translation.x")
      k.values = [0, -7, 7, -5, 5, 0]; k.duration = 0.4
      arrow.add(k, forKey: "state")
    case .pulse:
      let k = CABasicAnimation(keyPath: "opacity")
      k.fromValue = 1; k.toValue = 0.45; k.duration = 0.7; k.autoreverses = true; k.repeatCount = .infinity
      arrow.add(k, forKey: "state")
    case .rings:
      for i in 0..<2 {
        let ring = CAShapeLayer(); ring.name = "listen"
        let small = CGPath(ellipseIn: CGRect(x: bc.x - sz * 0.4, y: bc.y - sz * 0.4, width: sz * 0.8, height: sz * 0.8), transform: nil)
        let big = CGPath(ellipseIn: CGRect(x: bc.x - sz * 0.95, y: bc.y - sz * 0.95, width: sz * 1.9, height: sz * 1.9), transform: nil)
        ring.path = small; ring.fillColor = nil; ring.strokeColor = a.color.cgColor; ring.lineWidth = 2
        root.insertSublayer(ring, below: arrow)
        let g = CABasicAnimation(keyPath: "path"); g.fromValue = small; g.toValue = big
        let f = CABasicAnimation(keyPath: "opacity"); f.fromValue = 0.8; f.toValue = 0
        let grp = CAAnimationGroup(); grp.animations = [g, f]; grp.duration = 1.4; grp.repeatCount = .infinity
        grp.beginTime = CACurrentMediaTime() + Double(i) * 0.7; grp.fillMode = .backwards
        ring.add(grp, forKey: "listen")
      }
    }
    updatePill()
  }

  private func updatePill() {
    CATransaction.begin(); CATransaction.setDisableActions(true)
    defer { CATransaction.commit() }
    guard let text = appearance.label, !text.isEmpty else { pill.isHidden = true; return }
    let font = NSFont.systemFont(ofSize: 12, weight: .semibold)
    let w = ceil((text as NSString).size(withAttributes: [.font: font]).width)
    let padX: CGFloat = 10, dotW: CGFloat = 14, h: CGFloat = 24
    let total = w + padX * 2 + dotW
    pill.bounds = CGRect(x: 0, y: 0, width: total, height: h)
    pill.cornerRadius = h / 2
    pill.backgroundColor = NSColor(calibratedWhite: 0.08, alpha: 0.88).cgColor
    pill.borderColor = NSColor(calibratedWhite: 1, alpha: 0.14).cgColor
    pill.borderWidth = 1
    // fixed position under the cursor, never rotating (y-up panel space)
    pill.position = CGPoint(x: panel.frame.width / 2 + total / 2 - 14, y: panel.frame.height / 2 - style.size * 1.12 - h)
    pillDot.bounds = CGRect(x: 0, y: 0, width: 8, height: 8); pillDot.cornerRadius = 4
    pillDot.backgroundColor = appearance.color.cgColor
    pillDot.position = CGPoint(x: padX + 4, y: h / 2)
    pillText.string = NSAttributedString(string: text, attributes: [.font: font, .foregroundColor: NSColor.white])
    pillText.contentsScale = 2
    pillText.bounds = CGRect(x: 0, y: 0, width: w + 2, height: 16)
    pillText.anchorPoint = CGPoint(x: 0, y: 0.5)
    pillText.position = CGPoint(x: padX + dotW - 2, y: h / 2)
    pill.isHidden = false
  }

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
      }, completionHandler: { [weak self] in
        MainActor.assumeIsolated {
          guard let self, !self.visible else { return }
          self.panel.orderOut(nil)
        }
      })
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
      let small = CGPath(ellipseIn: CGRect(x: -6, y: -6, width: 12, height: 12), transform: nil)
      let big = CGPath(ellipseIn: CGRect(x: -34, y: -34, width: 68, height: 68), transform: nil)
      ring.path = small
      ring.position = c
      ring.fillColor = nil
      ring.strokeColor = style.color.cgColor
      ring.lineWidth = 2.2
      root.insertSublayer(ring, below: arrow)
      let grow = CABasicAnimation(keyPath: "path")
      grow.fromValue = small; grow.toValue = big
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
    if !visible || !panel.isVisible {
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
    gloss.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(-(heading + floatTilt) + restTilt)))
    glyph.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(-(heading + floatTilt) + restTilt)))
    // layer rotation is counter-clockwise in a y-up layer; our heading is clockwise from "up".
    let rot = -(heading + floatTilt) + restTilt
    arrow.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(rot)))
    halo.setAffineTransform(CGAffineTransform(rotationAngle: CGFloat(rot)))
    CATransaction.commit()
  }
}
#endif
