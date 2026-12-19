// AnnotationCanvas: draws live annotations on one display through an OverlaySurface.
//
// Each mark is one CAShapeLayer with a vector path. There is no animation loop and no display link: a static scene
// costs nothing per frame. When the last mark goes, the overlay panel is released too, so an empty canvas owns no
// window at all.
//
// Revisions: an update applies only when its revision is strictly newer than the stored one. A stale or duplicate
// revision is reported as `.ignoredStale`, not an error, because out-of-order delivery is normal.
// TTL: each mark with `expiresAt` gets its own one-shot timer, tagged with the revision it was scheduled for. When
// the timer fires it removes the mark only if that revision is still current, so it can never delete an update.
#if canImport(AppKit)
import AppKit
import QuartzCore

/// What an `upsert` did with the item.
public enum AnnotationUpsertOutcome: Equatable, Sendable {
  case inserted
  case replaced
  /// The stored revision is the same or newer. Nothing changed.
  case ignoredStale
}

@MainActor
public final class AnnotationCanvas {
  private struct Entry {
    var item: AnnotationItem
    /// When this revision was stored. Laser updates are rate-limited against it.
    var updatedAt: Date
    /// The TTL timer for this revision, if the item expires.
    var expiry: Timer?
    var layer: CAShapeLayer
  }

  private struct BrushState {
    var enabled = false
    var sessionId = "studio-brush"
    var layerId = "brush"
    var style = AnnotationStyle()
    var ttlSeconds: TimeInterval? = 5.0
    var strokeSeq = 0
    var activeStrokeId: String?
    var activeRevision: UInt64 = 0
    var activePoints: [AnnotationPoint] = []
    var onStrokeUpdated: (@MainActor () -> Void)?
  }

  private let surface: OverlaySurface
  private let now: @MainActor () -> Date
  private var entries: [AnnotationKey: Entry] = [:]
  private var brush = BrushState()

  /// - Parameters:
  ///   - displayFrame: the area to draw on, in global top-left points. Defaults to the primary screen.
  ///   - now: the clock. Tests inject a fake one; production uses the wall clock.
  public init(displayFrame: CGRect? = nil, now: @escaping @MainActor () -> Date = { Date() }) {
    let frame = displayFrame ?? OverlayCoordinates.primaryScreen.map(OverlayCoordinates.globalFrame(of:)) ?? .zero
    surface = OverlaySurface(globalFrame: frame)
    self.now = now
  }

  // MARK: queries

  /// Live marks, across every session and layer.
  public var itemCount: Int { entries.count }

  /// Shape layers currently attached to the overlay. Equals `itemCount` while the canvas is in use.
  public var renderedShapeCount: Int { surface.rootLayer.sublayers?.count ?? 0 }

  /// True while the overlay panel exists. False once the scene is empty.
  public var hasPanel: Bool { surface.hasPanel }

  public var panelIsVisible: Bool { surface.isVisible }

  /// True only while explicit interactive brush mode is capturing mouse drags on the overlay.
  public var isBrushModeEnabled: Bool { brush.enabled }

  /// Reflects whether mouse events pass through the overlay panel untouched.
  public var ignoresMouseEvents: Bool { surface.ignoresMouseEvents }

  /// The live marks of one session, optionally narrowed to one layer, ordered by id.
  public func items(sessionId: String, layerId: String? = nil) -> [AnnotationItem] {
    entries.values
      .map(\.item)
      .filter { $0.sessionId == sessionId && (layerId == nil || $0.layerId == layerId) }
      .sorted { $0.id < $1.id }
  }

  // MARK: updates

  /// Insert or update one mark. Throws when the mark would break the per-session shape cap, or when a laser mark
  /// is updated faster than `AnnotationSceneLimits.maxLaserHz`.
  @discardableResult
  public func upsert(_ item: AnnotationItem) throws -> AnnotationUpsertOutcome {
    let key = AnnotationKey(item)
    let existing = entries[key]
    if let existing, existing.item.revision >= item.revision {
      return .ignoredStale
    }
    let timestamp = now()
    if existing == nil {
      let sessionCount = entries.keys.filter { $0.sessionId == item.sessionId }.count
      guard sessionCount < AnnotationSceneLimits.maxShapesPerSession else {
        throw AnnotationValidationError.shapeLimitExceeded(limit: AnnotationSceneLimits.maxShapesPerSession)
      }
    }
    if item.kind == .laser, let existing, existing.item.kind == .laser {
      let minimumInterval = 1.0 / Double(AnnotationSceneLimits.maxLaserHz)
      guard timestamp.timeIntervalSince(existing.updatedAt) >= minimumInterval else {
        throw AnnotationValidationError.laserRateExceeded(maxHz: AnnotationSceneLimits.maxLaserHz)
      }
    }

    existing?.expiry?.invalidate()
    surface.show()
    let layer = existing?.layer ?? CAShapeLayer()
    if existing == nil {
      surface.rootLayer.addSublayer(layer)
    }
    Self.configure(layer, for: item, size: surface.globalFrame.size)
    entries[key] = Entry(
      item: item,
      updatedAt: timestamp,
      expiry: scheduleExpiry(key, revision: item.revision, expiresAt: item.expiresAt),
      layer: layer)
    return existing == nil ? .inserted : .replaced
  }

  /// Remove one mark by session, layer, and id. Returns true if it was present.
  @discardableResult
  public func remove(sessionId: String, layerId: String, id: String) -> Bool {
    let key = AnnotationKey(sessionId: sessionId, layerId: layerId, id: id)
    guard entries[key] != nil else { return false }
    remove(key)
    return true
  }

  /// Remove every mark of one session and layer. Returns how many were removed. Other sessions and layers stay.
  @discardableResult
  public func clear(sessionId: String, layerId: String) -> Int {
    let keys = entries.keys.filter { $0.sessionId == sessionId && $0.layerId == layerId }
    keys.forEach(remove)
    return keys.count
  }

  /// Remove every mark of one session, across its layers. Returns how many were removed.
  @discardableResult
  public func clearSession(_ sessionId: String) -> Int {
    let keys = entries.keys.filter { $0.sessionId == sessionId }
    keys.forEach(remove)
    return keys.count
  }

  /// Toggle interactive mouse-drag freehand drawing. Exiting immediately restores click-through pass-through.
  public func setBrushMode(
    _ enabled: Bool,
    sessionId: String = "studio-brush",
    layerId: String = "brush",
    style: AnnotationStyle = AnnotationStyle(),
    ttlSeconds: TimeInterval? = 5.0,
    onStrokeUpdated: (@MainActor () -> Void)? = nil
  ) {
    brush.enabled = enabled
    brush.sessionId = sessionId
    brush.layerId = layerId
    brush.style = style
    brush.ttlSeconds = ttlSeconds
    brush.onStrokeUpdated = onStrokeUpdated
    if enabled {
      surface.onPointerDrag = { [weak self] point, phase in
        MainActor.assumeIsolated {
          self?.handleBrushDrag(normalizedPoint: point, phase: phase)
        }
      }
      surface.interactiveMouseEnabled = true
      surface.show()
    } else {
      brush.activeStrokeId = nil
      brush.activePoints.removeAll()
      surface.onPointerDrag = nil
      surface.interactiveMouseEnabled = false
      if entries.isEmpty {
        surface.hide()
      }
    }
  }

  /// Processes a normalized `[0...1]` top-left drag point into a bounded freehand stroke.
  public func handleBrushDrag(normalizedPoint p: CGPoint, phase: OverlayDragPhase) {
    guard brush.enabled else { return }
    let pt = AnnotationPoint(min(1, max(0, Double(p.x))), min(1, max(0, Double(p.y))))
    switch phase {
    case .began:
      brush.strokeSeq += 1
      brush.activeStrokeId = "brush-\(brush.strokeSeq)"
      brush.activeRevision = 1
      brush.activePoints = [pt, pt]
      commitActiveBrushStroke()
    case .changed:
      guard brush.activeStrokeId != nil else { return }
      if let prev = brush.activePoints.last {
        let dx = pt.x - prev.x, dy = pt.y - prev.y
        if (dx * dx + dy * dy) < 0.00001 { return }
      }
      if brush.activePoints.count >= AnnotationSceneLimits.maxFreehandPoints { return }
      brush.activePoints.append(pt)
      brush.activeRevision += 1
      commitActiveBrushStroke()
    case .ended, .cancelled:
      if brush.activeStrokeId != nil, brush.activePoints.count < AnnotationSceneLimits.maxFreehandPoints {
        if brush.activePoints.last != pt {
          brush.activePoints.append(pt)
          brush.activeRevision += 1
          commitActiveBrushStroke()
        }
      }
      brush.activeStrokeId = nil
      brush.activePoints.removeAll()
    }
  }

  private func commitActiveBrushStroke() {
    guard let id = brush.activeStrokeId, brush.activePoints.count >= AnnotationSceneLimits.minFreehandPoints else { return }
    let expiresAt = brush.ttlSeconds.map { now().addingTimeInterval($0) }
    guard let item = try? AnnotationItem(
      id: id,
      sessionId: brush.sessionId,
      layerId: brush.layerId,
      revision: brush.activeRevision,
      kind: .freehand,
      geometry: .polyline(brush.activePoints),
      style: brush.style,
      expiresAt: expiresAt) else { return }
    _ = try? upsert(item)
    brush.onStrokeUpdated?()
  }

  /// Remove every mark and release the overlay. Call this before dropping the last reference to the canvas.
  public func tearDown() {
    brush.enabled = false
    brush.activeStrokeId = nil
    brush.activePoints.removeAll()
    surface.onPointerDrag = nil
    surface.interactiveMouseEnabled = false
    entries.keys.forEach(remove)
    surface.hide()
  }

  // MARK: TTL

  /// Remove the mark only if it still carries the revision its timer was scheduled for.
  func expire(_ key: AnnotationKey, ifRevision revision: UInt64) {
    guard let entry = entries[key], entry.item.revision == revision else { return }
    remove(key)
  }

  private func scheduleExpiry(_ key: AnnotationKey, revision: UInt64, expiresAt: Date?) -> Timer? {
    guard let expiresAt else { return nil }
    let delay = max(0, expiresAt.timeIntervalSince(now()))
    let timer = Timer(timeInterval: delay, repeats: false) { [weak self] _ in
      MainActor.assumeIsolated { self?.expire(key, ifRevision: revision) }
    }
    RunLoop.main.add(timer, forMode: .common)
    return timer
  }

  // MARK: removal

  private func remove(_ key: AnnotationKey) {
    guard let entry = entries.removeValue(forKey: key) else { return }
    entry.expiry?.invalidate()
    entry.layer.removeFromSuperlayer()
    if entries.isEmpty {
      surface.hide()
    }
  }

  // MARK: drawing

  private static func configure(_ layer: CAShapeLayer, for item: AnnotationItem, size: CGSize) {
    let rgb = item.style.rgb24 ?? 0
    let color = CGColor(
      srgbRed: CGFloat((rgb >> 16) & 0xFF) / 255,
      green: CGFloat((rgb >> 8) & 0xFF) / 255,
      blue: CGFloat(rgb & 0xFF) / 255,
      alpha: CGFloat(item.style.opacity))
    let width = CGFloat(item.style.strokePt)

    layer.frame = CGRect(origin: .zero, size: size)
    layer.lineWidth = width
    layer.lineCap = .round
    layer.lineJoin = .round
    layer.path = path(for: item, size: size, strokeWidth: width)
    if item.kind == .laser {
      // A filled dot with a soft glow, no outline.
      layer.fillColor = color
      layer.strokeColor = nil
      layer.shadowColor = color
      layer.shadowOpacity = 0.9
      layer.shadowRadius = max(4, width * 2)
      layer.shadowOffset = .zero
    } else {
      layer.fillColor = nil
      layer.strokeColor = color
      layer.shadowOpacity = 0
    }
  }

  private static func path(for item: AnnotationItem, size: CGSize, strokeWidth: CGFloat) -> CGPath? {
    let path = CGMutablePath()
    switch item.geometry {
    case .rect(let r):
      let rect = OverlayCoordinates.layerRect(
        fromNormalized: CGRect(x: r.x, y: r.y, width: r.width, height: r.height), size: size)
      if item.kind == .ellipse {
        path.addEllipse(in: rect)
      } else {
        path.addRect(rect)
      }
    case .segment(let from, let to):
      let start = point(from, size: size)
      let end = point(to, size: size)
      path.move(to: start)
      path.addLine(to: end)
      if item.kind == .arrow {
        addArrowhead(to: path, from: start, tip: end, length: max(12, strokeWidth * 4))
      }
    case .point(let p):
      let c = point(p, size: size)
      let r = max(6, strokeWidth * 2)
      path.addEllipse(in: CGRect(x: c.x - r, y: c.y - r, width: r * 2, height: r * 2))
    case .polyline(let points):
      guard let first = points.first else { return nil }
      path.move(to: point(first, size: size))
      for p in points.dropFirst() {
        path.addLine(to: point(p, size: size))
      }
    }
    return path
  }

  private static func point(_ p: AnnotationPoint, size: CGSize) -> CGPoint {
    OverlayCoordinates.layerPoint(fromNormalized: CGPoint(x: p.x, y: p.y), size: size)
  }

  /// Two short wings at about 26 degrees off the shaft, pointing back from the tip.
  private static func addArrowhead(to path: CGMutablePath, from start: CGPoint, tip: CGPoint, length: CGFloat) {
    let shaft = atan2(tip.y - start.y, tip.x - start.x)
    let spread: CGFloat = 0.45
    for angle in [shaft + .pi - spread, shaft + .pi + spread] {
      path.move(to: tip)
      path.addLine(to: CGPoint(x: tip.x + length * cos(angle), y: tip.y + length * sin(angle)))
    }
  }
}
#endif
