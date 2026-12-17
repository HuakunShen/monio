// Capture additions: which frames a pick uses, and the annotate view over the kept shot (rectangle and arrow, export PNG).
// The annotate model and renderer follow templates/screenshot/AnnotateView.swift (copied, not imported): they work in
// IMAGE PIXELS with a top-left origin, so an exported PNG matches what was drawn.

import AppKit
import CoreGraphics
import ImageIO
import MonioDesignKit
import SwiftUI

/// Real ScreenCaptureKit frames only when Screen Recording is granted AND the user did not ask for synthetic frames.
enum CaptureSourcePlan: Equatable {
  case screenCaptureKit
  case synthetic(String)

  static func decide(forceSynthetic: Bool, screenGranted: Bool) -> CaptureSourcePlan {
    if forceSynthetic { return .synthetic("synthetic frames chosen") }
    if !screenGranted { return .synthetic("Screen Recording is not allowed for this build") }
    return .screenCaptureKit
  }

  var isReal: Bool { self == .screenCaptureKit }
  var badge: String { isReal ? "ScreenCaptureKit" : "SIMULATED: synthetic frames" }
}

enum ShotAnnotationTool: String, CaseIterable, Identifiable {
  case rectangle, arrow
  var id: String { rawValue }
  var title: String { self == .rectangle ? "Rectangle" : "Arrow" }
}

enum ShotAnnotation: Equatable {
  case rectangle(CGRect)
  case arrow(from: CGPoint, to: CGPoint)
}

/// Draws the shapes onto the shot's PNG and returns new PNG bytes. No UI: testable.
enum AnnotationRenderer {
  static let color = (r: 1.0, g: 0.18, b: 0.18)

  static func cgImage(png: Data) -> CGImage? {
    guard let source = CGImageSourceCreateWithData(png as CFData, nil) else { return nil }
    return CGImageSourceCreateImageAtIndex(source, 0, nil)
  }

  static func renderPNG(png: Data, shapes: [ShotAnnotation], lineWidth: CGFloat = 4) -> Data? {
    guard let base = cgImage(png: png),
      let ctx = CGContext(
        data: nil, width: base.width, height: base.height, bitsPerComponent: 8, bytesPerRow: base.width * 4,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)
    else { return nil }
    ctx.draw(base, in: CGRect(x: 0, y: 0, width: base.width, height: base.height))
    ctx.translateBy(x: 0, y: CGFloat(base.height))
    ctx.scaleBy(x: 1, y: -1)  // from here y grows downward, like the picker's pixel rows
    ctx.setStrokeColor(CGColor(colorSpace: CGColorSpaceCreateDeviceRGB(), components: [color.r, color.g, color.b, 1])!)
    ctx.setLineWidth(lineWidth)
    ctx.setLineCap(.butt)
    for shape in shapes {
      switch shape {
      case .rectangle(let rect):
        ctx.stroke(rect.standardized)
      case .arrow(let from, let to):
        ctx.beginPath()
        ctx.move(to: from)
        ctx.addLine(to: to)
        let angle = atan2(to.y - from.y, to.x - from.x)
        let head = max(12, lineWidth * 4)
        for side in [CGFloat.pi * 0.85, -CGFloat.pi * 0.85] {
          ctx.move(to: to)
          ctx.addLine(to: CGPoint(x: to.x + head * cos(angle + side), y: to.y + head * sin(angle + side)))
        }
        ctx.strokePath()
      }
    }
    guard let image = ctx.makeImage() else { return nil }
    let data = NSMutableData()
    guard let destination = CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(destination, image, nil)
    return CGImageDestinationFinalize(destination) ? data as Data : nil
  }
}

/// Where the image sits inside a container when scaled to fit, and the mapping both ways.
struct FitMapping: Equatable {
  let scale: CGFloat
  let origin: CGPoint

  init(imageSize: CGSize, container: CGSize) {
    let s = min(container.width / max(imageSize.width, 1), container.height / max(imageSize.height, 1))
    scale = s
    origin = CGPoint(x: (container.width - imageSize.width * s) / 2, y: (container.height - imageSize.height * s) / 2)
  }
  func toImage(_ p: CGPoint) -> CGPoint { CGPoint(x: (p.x - origin.x) / scale, y: (p.y - origin.y) / scale) }
  func toView(_ p: CGPoint) -> CGPoint { CGPoint(x: p.x * scale + origin.x, y: p.y * scale + origin.y) }
}

@MainActor
final class AnnotationModel: ObservableObject {
  @Published var tool: ShotAnnotationTool = .rectangle
  @Published private(set) var shapes: [ShotAnnotation] = []
  @Published private(set) var draft: ShotAnnotation?
  @Published var note = ""

  func drag(from a: CGPoint, to b: CGPoint) {
    draft = tool == .rectangle
      ? .rectangle(CGRect(x: min(a.x, b.x), y: min(a.y, b.y), width: abs(a.x - b.x), height: abs(a.y - b.y)))
      : .arrow(from: a, to: b)
  }
  func commitDraft() {
    if let draft { shapes.append(draft) }
    draft = nil
  }
  func undo() { _ = shapes.popLast() }
  func clear() { shapes = [] }

  /// The annotated PNG, or nil if the shot cannot be drawn on.
  func renderedPNG(from png: Data) -> Data? { AnnotationRenderer.renderPNG(png: png, shapes: shapes) }

  /// Export through a save panel. Never in an automated run: those have no one to answer a panel.
  func exportPNG(from png: Data) {
    guard !StudioLaunch.options.automated else { note = "Export is disabled in automated runs."; return }
    guard let data = renderedPNG(from: png) else { note = "Export failed"; return }
    let panel = NSSavePanel()
    panel.allowedContentTypes = [.png]
    panel.nameFieldStringValue = "annotated.png"
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do { try data.write(to: url); note = "Saved \(url.lastPathComponent)" } catch { note = "\(error)" }
  }
}

struct AnnotateView: View {
  let result: CaptureResult
  @StateObject private var model = AnnotationModel()
  @State private var dragStart: CGPoint?

  var body: some View {
    VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
      HStack(spacing: MonioTheme.Spacing.xs) {
        Picker("Tool", selection: $model.tool) {
          ForEach(ShotAnnotationTool.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.segmented).frame(width: 200).labelsHidden()
        Button("Undo") { model.undo() }.buttonStyle(.soft)
        Button("Clear") { model.clear() }.buttonStyle(.soft)
        Spacer()
        if !model.note.isEmpty { Text(model.note).font(.caption).foregroundStyle(.secondary) }
        Button("Export annotated PNG…") { model.exportPNG(from: result.png) }
          .buttonStyle(.brand)
          .disabled(StudioLaunch.options.automated)
      }
      GeometryReader { geo in
        let size = CGSize(width: result.pixelWidth, height: result.pixelHeight)
        let fit = FitMapping(imageSize: size, container: geo.size)
        ZStack(alignment: .topLeading) {
          if let image = AnnotationRenderer.cgImage(png: result.png) {
            Image(decorative: image, scale: 1).resizable().interpolation(.high)
              .frame(width: size.width * fit.scale, height: size.height * fit.scale)
              .offset(x: fit.origin.x, y: fit.origin.y)
          }
          Canvas { ctx, _ in
            for shape in model.shapes + (model.draft.map { [$0] } ?? []) { draw(shape, fit: fit, in: &ctx) }
          }
        }
        .contentShape(Rectangle())
        .gesture(
          DragGesture(minimumDistance: 2).onChanged { value in
            let start = dragStart ?? fit.toImage(value.startLocation)
            dragStart = start
            model.drag(from: start, to: fit.toImage(value.location))
          }.onEnded { _ in
            model.commitDraft()
            dragStart = nil
          })
      }
      .frame(height: 280)
      .clipShape(RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous))
    }
  }

  private func draw(_ shape: ShotAnnotation, fit: FitMapping, in ctx: inout GraphicsContext) {
    var path = Path()
    switch shape {
    case .rectangle(let r):
      path.addRect(CGRect(origin: fit.toView(r.origin), size: CGSize(width: r.width * fit.scale, height: r.height * fit.scale)))
    case .arrow(let a, let b):
      let from = fit.toView(a), to = fit.toView(b)
      let angle = atan2(to.y - from.y, to.x - from.x)
      path.move(to: from)
      path.addLine(to: to)
      for side in [CGFloat.pi * 0.85, -CGFloat.pi * 0.85] {
        path.move(to: to)
        path.addLine(to: CGPoint(x: to.x + 14 * cos(angle + side), y: to.y + 14 * sin(angle + side)))
      }
    }
    ctx.stroke(path, with: .color(.red), lineWidth: 3)
  }
}
