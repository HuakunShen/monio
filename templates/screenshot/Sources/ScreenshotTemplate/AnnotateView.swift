// Consumer 1 (optional UI): the shot with a rectangle and an arrow tool drawn over it, export as PNG.
// The model works in IMAGE PIXELS with a top-left origin, so a saved PNG matches what you drew.
import AppKit
import CoreGraphics
import MonioDesignKit
import MonioPickerUI
import SwiftUI

enum AnnotationShape: Equatable {
  case rectangle(CGRect)
  case arrow(from: CGPoint, to: CGPoint)
}

enum AnnotationTool: String, CaseIterable, Identifiable {
  case rectangle, arrow
  var id: String { rawValue }
  var title: String { self == .rectangle ? "Rectangle" : "Arrow" }
}

/// Draws the shapes onto the shot and returns PNG bytes. No UI, no window: testable.
enum AnnotationRenderer {
  static let defaultColor = (r: 1.0, g: 0.18, b: 0.18)

  static func renderPNG(shot: StoredShot, shapes: [AnnotationShape],
                        color: (r: Double, g: Double, b: Double) = defaultColor,
                        lineWidth: CGFloat = 4) -> Data? {
    guard let base = shot.cgImage,
          let ctx = CGContext(
            data: nil, width: shot.pixelWidth, height: shot.pixelHeight, bitsPerComponent: 8,
            bytesPerRow: shot.pixelWidth * 4, space: CGColorSpaceCreateDeviceRGB(),
            bitmapInfo: CGBitmapInfo.byteOrder32Little.rawValue | CGImageAlphaInfo.premultipliedFirst.rawValue)
    else { return nil }
    ctx.draw(base, in: CGRect(x: 0, y: 0, width: shot.pixelWidth, height: shot.pixelHeight))
    // From here on y grows downward, like the picker's pixel rows.
    ctx.translateBy(x: 0, y: CGFloat(shot.pixelHeight))
    ctx.scaleBy(x: 1, y: -1)
    // Device RGB colour in a device RGB context: no colour conversion, so the stroke bytes are exact.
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
    return PNGCodec.encode(ctx.makeImage())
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
  @Published var tool: AnnotationTool = .rectangle
  @Published private(set) var shapes: [AnnotationShape] = []
  @Published private(set) var draft: AnnotationShape?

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
}

struct AnnotateView: View {
  let shot: StoredShot
  @StateObject private var model = AnnotationModel()
  @State private var dragStart: CGPoint?
  @State private var exportNote: String?

  var body: some View {
    VStack(spacing: MonioTheme.Spacing.md) {
      HStack(spacing: 10) {
        Picker("Tool", selection: $model.tool) {
          ForEach(AnnotationTool.allCases) { Text($0.title).tag($0) }
        }
        .pickerStyle(.segmented).frame(width: 220).labelsHidden()
        Button("Undo") { model.undo() }.buttonStyle(.soft)
        Button("Clear") { model.clear() }.buttonStyle(.soft)
        Spacer()
        if let exportNote { Text(exportNote).font(.caption).foregroundStyle(.secondary) }
        Button("Export PNG…") { export() }.buttonStyle(.brand)
      }
      GeometryReader { geo in
        let size = CGSize(width: shot.pixelWidth, height: shot.pixelHeight)
        let fit = FitMapping(imageSize: size, container: geo.size)
        ZStack(alignment: .topLeading) {
          if let image = shot.cgImage {
            Image(decorative: image, scale: 1).resizable().interpolation(.high)
              .frame(width: size.width * fit.scale, height: size.height * fit.scale)
              .offset(x: fit.origin.x, y: fit.origin.y)
          }
          Canvas { ctx, _ in
            for shape in model.shapes + (model.draft.map { [$0] } ?? []) { draw(shape, fit: fit, in: &ctx) }
          }
        }
        .contentShape(Rectangle())
        .gesture(DragGesture(minimumDistance: 2).onChanged { value in
          let start = dragStart ?? fit.toImage(value.startLocation)
          dragStart = start
          model.drag(from: start, to: fit.toImage(value.location))
        }.onEnded { _ in
          model.commitDraft()
          dragStart = nil
        })
      }
    }
  }

  private func draw(_ shape: AnnotationShape, fit: FitMapping, in ctx: inout GraphicsContext) {
    var path = Path()
    switch shape {
    case .rectangle(let r):
      path.addRect(CGRect(origin: fit.toView(r.origin), size: CGSize(width: r.width * fit.scale, height: r.height * fit.scale)))
    case .arrow(let a, let b):
      let from = fit.toView(a), to = fit.toView(b)
      let angle = atan2(to.y - from.y, to.x - from.x)
      path.move(to: from); path.addLine(to: to)
      for side in [CGFloat.pi * 0.85, -CGFloat.pi * 0.85] {
        path.move(to: to)
        path.addLine(to: CGPoint(x: to.x + 14 * cos(angle + side), y: to.y + 14 * sin(angle + side)))
      }
    }
    ctx.stroke(path, with: .color(.red), lineWidth: 3)
  }

  private func export() {
    guard let png = AnnotationRenderer.renderPNG(shot: shot, shapes: model.shapes) else {
      exportNote = "Export failed"
      return
    }
    let panel = NSSavePanel()
    panel.allowedContentTypes = [.png]
    panel.nameFieldStringValue = "annotated.png"
    guard panel.runModal() == .OK, let url = panel.url else { return }
    do { try png.write(to: url); exportNote = "Saved \(url.lastPathComponent)" } catch { exportNote = "\(error)" }
  }
}
