// Annotation playground: a standalone Studio page that drives AnnotationCanvas on this machine. It is not
// linked from StudioPage yet. Everything it draws is local demo content; nothing is sent anywhere.

import AppKit
import MonioAgentCursor
import MonioDesignKit
import SwiftUI

/// One step of the simulated AI narration: a label for the status line and the mark it draws.
private struct NarrationStep: Sendable {
  let label: String
  let kind: AnnotationShapeKind
  let geometry: AnnotationGeometry
  let colorHex: String
}

@MainActor
final class AnnotationPlaygroundModel: ObservableObject {
  private static let session = "playground"
  private static let layer = "demo"
  private static let narration: [NarrationStep] = [
    NarrationStep(label: "Locate the toolbar", kind: .rectangle,
                  geometry: .rect(AnnotationRect(x: 0.05, y: 0.02, width: 0.9, height: 0.07)), colorHex: "#7EAFFF"),
    NarrationStep(label: "Point at Record", kind: .arrow,
                  geometry: .segment(from: AnnotationPoint(0.25, 0.6), to: AnnotationPoint(0.42, 0.12)), colorHex: "#FF7246"),
    NarrationStep(label: "Circle the output", kind: .ellipse,
                  geometry: .rect(AnnotationRect(x: 0.55, y: 0.35, width: 0.25, height: 0.3)), colorHex: "#38C98B"),
    NarrationStep(label: "Underline the setting", kind: .underline,
                  geometry: .segment(from: AnnotationPoint(0.1, 0.8), to: AnnotationPoint(0.5, 0.8)), colorHex: "#FFBB2E"),
    NarrationStep(label: "Sketch a note", kind: .freehand,
                  geometry: .polyline((0...24).map { i in
                    let t = Double(i) / 24
                    return AnnotationPoint(0.6 + 0.3 * t, 0.7 + 0.08 * sin(t * .pi * 4))
                  }), colorHex: "#B58AFF"),
  ]

  /// Off by default: no canvas, no overlay panel, nothing on screen.
  @Published private(set) var isLive = false
  /// How long each demo mark stays before it fades, in seconds.
  @Published var ttlSeconds: Double = 6
  @Published private(set) var status = "Canvas off"
  @Published private(set) var lastError: String?
  @Published private(set) var isNarrating = false
  @Published private(set) var isBrushMode = false

  private var canvas: AnnotationCanvas?
  private var counter: UInt64 = 0
  private var narrationTask: Task<Void, Never>?

  func setLive(_ on: Bool) {
    if on {
      if canvas == nil { canvas = AnnotationCanvas() }
      status = "Live canvas on"
    } else {
      stopNarration()
      isBrushMode = false
      canvas?.setBrushMode(false)
      canvas?.tearDown()
      canvas = nil
      status = "Canvas off"
    }
    isLive = on
    lastError = nil
  }

  func setBrushMode(_ enabled: Bool) {
    if enabled && !isLive {
      setLive(true)
    }
    isBrushMode = enabled
    canvas?.setBrushMode(
      enabled,
      sessionId: Self.session,
      layerId: "brush",
      style: AnnotationStyle(colorHex: "#FF453A", strokePt: 4, opacity: 0.92),
      ttlSeconds: ttlSeconds,
      onStrokeUpdated: { [weak self] in
        guard let self, let count = self.canvas?.itemCount else { return }
        self.status = "Brush drawing (\(count) marks)"
      }
    )
    status = enabled
      ? "Interactive brush ON — drag on display to draw (turning off restores click-through)"
      : (isLive ? "Brush OFF — click-through restored" : "Canvas off")
  }

  func drawRect() {
    draw(.rectangle, .rect(AnnotationRect(x: 0.2, y: 0.25, width: 0.3, height: 0.2)), colorHex: "#7EAFFF")
  }

  func drawArrow() {
    draw(.arrow, .segment(from: AnnotationPoint(0.25, 0.7), to: AnnotationPoint(0.5, 0.5)), colorHex: "#FF7246")
  }

  func drawEllipse() {
    draw(.ellipse, .rect(AnnotationRect(x: 0.55, y: 0.3, width: 0.2, height: 0.25)), colorHex: "#38C98B")
  }

  func clearDemo() {
    guard let canvas else { return }
    let removed = canvas.clear(sessionId: Self.session, layerId: Self.layer)
    status = "Cleared \(removed) demo mark\(removed == 1 ? "" : "s")"
    lastError = nil
  }

  /// Replays the narration steps one after another, each with its own mark. Re-running cancels nothing: it is a no-op
  /// while a run is already going.
  func narrate() {
    guard canvas != nil, narrationTask == nil else { return }
    isNarrating = true
    narrationTask = Task { [weak self] in
      for (index, step) in Self.narration.enumerated() {
        guard let self, !Task.isCancelled, self.canvas != nil else { break }
        self.status = "Narration \(index + 1)/\(Self.narration.count): \(step.label)"
        self.draw(step.kind, step.geometry, colorHex: step.colorHex)
        try? await Task.sleep(nanoseconds: 1_200_000_000)
      }
      self?.isNarrating = false
      self?.narrationTask = nil
    }
  }

  func stopNarration() {
    narrationTask?.cancel()
    narrationTask = nil
    isNarrating = false
  }

  private func draw(_ kind: AnnotationShapeKind, _ geometry: AnnotationGeometry, colorHex: String = "#FF7246") {
    guard let canvas else { return }
    counter += 1
    do {
      let item = try AnnotationItem(
        id: "demo-\(counter)",
        sessionId: Self.session,
        layerId: Self.layer,
        revision: 1,
        kind: kind,
        geometry: geometry,
        style: AnnotationStyle(colorHex: colorHex, strokePt: 3, opacity: 1),
        expiresAt: Date().addingTimeInterval(ttlSeconds))
      try canvas.upsert(item)
      lastError = nil
      status = "Drew \(kind.rawValue)"
    } catch {
      lastError = "\(error)"
    }
  }
}

struct AnnotationPlaygroundPage: View {
  @ObservedObject var model: AnnotationPlaygroundModel

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.lg) {
        headerCard
        liveCard
        demoCard
        narrationCard
      }
      .frame(maxWidth: MonioTheme.contentMaxWidth, alignment: .leading)
      .padding(.horizontal, MonioTheme.Spacing.lg)
      .padding(.vertical, MonioTheme.Spacing.lg)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }

  private var headerCard: some View {
    MonioCard {
      HStack(alignment: .center, spacing: MonioTheme.Spacing.md) {
        Image(systemName: "pencil.and.scribble")
          .font(.system(size: 20, weight: .semibold))
          .foregroundStyle(.white)
          .frame(width: 40, height: 40)
          .background(MonioTheme.Brand.gradient, in: RoundedRectangle(cornerRadius: MonioTheme.Radius.md, style: .continuous))
        VStack(alignment: .leading, spacing: 2) {
          Text("Annotation Playground").font(.title2.weight(.bold))
          Text("Draw live marks on screen with the annotation canvas. Marks fade on their own timer.")
            .font(.callout).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
        }
        Spacer(minLength: 0)
        MonioPill(model.isLive ? "Live" : "Off",
                  systemImage: model.isLive ? "dot.radiowaves.left.and.right" : "moon",
                  tint: model.isLive ? .green : .secondary)
      }
    }
  }

  private var liveCard: some View {
    MonioSection("Live canvas", systemImage: "rectangle.dashed") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          Toggle("Show the live annotation canvas", isOn: Binding(
            get: { model.isLive },
            set: { model.setLive($0) }))
          Toggle("Interactive brush mode (drag to draw; off = click-through)", isOn: Binding(
            get: { model.isBrushMode },
            set: { model.setBrushMode($0) }))
            .disabled(!model.isLive && !model.isBrushMode)
          HStack(spacing: MonioTheme.Spacing.sm) {
            Text("Fade after").font(.callout)
            Slider(value: $model.ttlSeconds, in: 2...20, step: 1)
              .frame(maxWidth: 260)
              .disabled(!model.isLive)
            Text("\(Int(model.ttlSeconds)) s").font(.callout.monospacedDigit()).foregroundStyle(.secondary)
          }
          Text(model.status).font(.caption).foregroundStyle(.secondary)
          if let error = model.lastError {
            Label(error, systemImage: "exclamationmark.triangle.fill")
              .font(.caption).foregroundStyle(.orange)
              .fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
  }

  private var demoCard: some View {
    MonioSection("Demo marks", systemImage: "scribble") {
      MonioCard {
        HStack(spacing: MonioTheme.Spacing.sm) {
          Button { model.drawRect() } label: { Label("Draw Rect", systemImage: "rectangle") }
            .buttonStyle(.soft)
          Button { model.drawArrow() } label: { Label("Draw Arrow", systemImage: "arrow.up.right") }
            .buttonStyle(.soft)
          Button { model.drawEllipse() } label: { Label("Draw Ellipse", systemImage: "circle") }
            .buttonStyle(.soft)
          Button { model.clearDemo() } label: { Label("Clear", systemImage: "eraser") }
            .buttonStyle(.soft)
        }
        .disabled(!model.isLive)
      }
    }
  }

  private var narrationCard: some View {
    MonioSection("AI narration", systemImage: "waveform") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          Text("Simulates an agent narrating a screen: five steps, one mark each, about 1.2 s apart.")
            .font(.callout).foregroundStyle(.secondary)
            .fixedSize(horizontal: false, vertical: true)
          HStack(spacing: MonioTheme.Spacing.sm) {
            if model.isNarrating {
              Button { model.stopNarration() } label: { Label("Stop", systemImage: "stop.fill") }
                .buttonStyle(.soft)
            } else {
              Button { model.narrate() } label: { Label("Run narration", systemImage: "play.fill") }
                .buttonStyle(.brand)
                .disabled(!model.isLive)
            }
          }
        }
      }
    }
  }
}
