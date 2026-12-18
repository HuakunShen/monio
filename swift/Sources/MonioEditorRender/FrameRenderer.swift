// Per-frame look: crop, zoom/pan, annotation overlay, then fit into a decorated canvas (padding, rounded corners,
// shadow, background). CoreImage coordinates are y-up; every normalized value in the edit project is top-left based,
// so the flip happens here and only here. Design reference: Xross XrossRecordCore/DemoComposition.swift (the idea of a
// per-frame CoreImage pass); written fresh.
import CoreGraphics
import CoreImage
import CoreText
import Foundation
import MonioEditorCore

final class FrameRenderer: @unchecked Sendable {
  let srcSize: CGSize
  let contentSize: CGSize       // size after crop, before zoom (zoom keeps this size)
  let canvas: CGSize
  let contentRect: CGRect       // where the content sits in the canvas (y-up)
  let crop: NormRect?
  let keyframes: [ZoomKeyframe]
  let annotations: [Annotation]
  let settings: RenderSettings
  private let backdrop: CIImage
  private let mask: CIImage?
  private let space = CGColorSpace(name: CGColorSpace.sRGB)!

  static func even(_ v: Double) -> Int { max(2, Int((v / 2).rounded()) * 2) }

  /// Pixel size of the output canvas for a project over a source of `srcSize`.
  static func canvasSize(source: CGSize, project: EditProject) -> CGSize {
    var cw = source.width, ch = source.height
    if let c = project.crop { cw = (c.w * source.width).rounded(); ch = (c.h * source.height).rounded() }
    let r = project.render
    if let w = r.width, let h = r.height { return CGSize(width: even(Double(w)), height: even(Double(h))) }
    return CGSize(width: even(cw + 2 * r.padding), height: even(ch + 2 * r.padding))
  }

  init(source: CGSize, project: EditProject) {
    srcSize = source
    crop = project.crop
    keyframes = project.zoomKeyframes
    annotations = project.annotations
    settings = project.render
    var cw = source.width, ch = source.height
    if let c = crop { cw = (c.w * source.width).rounded(); ch = (c.h * source.height).rounded() }
    contentSize = CGSize(width: cw, height: ch)
    canvas = Self.canvasSize(source: source, project: project)
    let pad = project.render.padding
    let avail = CGRect(x: pad, y: pad, width: max(2, canvas.width - 2 * pad), height: max(2, canvas.height - 2 * pad))
    let fit = min(avail.width / cw, avail.height / ch)
    let fw = cw * fit, fh = ch * fit
    contentRect = CGRect(x: avail.midX - fw / 2, y: avail.midY - fh / 2, width: fw, height: fh)

    let bg = settings.background
    let bgc = CGColor(colorSpace: space, components: [bg.r, bg.g, bg.b, 1])!
    let w = Int(canvas.width), h = Int(canvas.height)
    let info = CGImageAlphaInfo.premultipliedLast.rawValue
    let rr = min(settings.cornerRadius, min(fw, fh) / 2)
    let path = CGPath(roundedRect: contentRect, cornerWidth: rr, cornerHeight: rr, transform: nil)
    if let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: info) {
      ctx.setFillColor(bgc)
      ctx.fill(CGRect(x: 0, y: 0, width: w, height: h))
      if settings.shadow.isVisible {
        ctx.setShadow(offset: CGSize(width: 0, height: -settings.shadow.offsetY), blur: settings.shadow.radius,
                      color: CGColor(colorSpace: space, components: [0, 0, 0, settings.shadow.opacity])!)
        ctx.addPath(path); ctx.setFillColor(CGColor(colorSpace: space, components: [0, 0, 0, 1])!); ctx.fillPath()
      }
      backdrop = ctx.makeImage().map { CIImage(cgImage: $0) } ?? CIImage(color: CIColor(red: bg.r, green: bg.g, blue: bg.b)).cropped(to: CGRect(x: 0, y: 0, width: w, height: h))
    } else {
      backdrop = CIImage(color: CIColor(red: bg.r, green: bg.g, blue: bg.b)).cropped(to: CGRect(x: 0, y: 0, width: w, height: h))
    }
    if settings.cornerRadius > 0, let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space, bitmapInfo: info) {
      ctx.setFillColor(CGColor(colorSpace: space, components: [1, 1, 1, 1])!)
      ctx.addPath(path); ctx.fillPath()
      mask = ctx.makeImage().map { CIImage(cgImage: $0) }
    } else { mask = nil }
  }

  /// `source` is the decoded frame (extent at the origin); `sourceTime` is the recording's time of this frame.
  func render(source: CIImage, sourceTime: Double) -> CIImage {
    var img = source
    if let c = crop {
      let r = CGRect(x: c.x * srcSize.width, y: (1 - c.y - c.h) * srcSize.height, width: c.w * srcSize.width, height: c.h * srcSize.height).integral
      img = img.cropped(to: r).transformed(by: CGAffineTransform(translationX: -r.minX, y: -r.minY))
    }
    let cw = contentSize.width, ch = contentSize.height
    if !keyframes.isEmpty {
      let z = ZoomPan.state(at: sourceTime, keyframes: keyframes)
      if z.scale > 1.0001 {
        let vw = cw / z.scale, vh = ch / z.scale
        let x0 = min(max(z.cx * cw - vw / 2, 0), cw - vw)
        let y0 = min(max((1 - z.cy) * ch - vh / 2, 0), ch - vh)
        img = img.cropped(to: CGRect(x: x0, y: y0, width: vw, height: vh))
          .transformed(by: CGAffineTransform(translationX: -x0, y: -y0))
          .transformed(by: CGAffineTransform(scaleX: z.scale, y: z.scale))
      }
    }
    let active = annotations.filter { $0.start <= sourceTime && sourceTime < $0.end }
    if !active.isEmpty, let overlay = overlayImage(active) { img = CIImage(cgImage: overlay).composited(over: img) }
    img = img.cropped(to: CGRect(x: 0, y: 0, width: cw, height: ch))
    let fit = contentRect.width / cw
    img = img.transformed(by: CGAffineTransform(scaleX: fit, y: fit)).transformed(by: CGAffineTransform(translationX: contentRect.minX, y: contentRect.minY))
    if let mask {
      img = img.applyingFilter("CIBlendWithAlphaMask", parameters: [kCIInputBackgroundImageKey: backdrop, kCIInputMaskImageKey: mask])
    } else {
      img = img.composited(over: backdrop)
    }
    return img.cropped(to: CGRect(origin: .zero, size: canvas))
  }

  // MARK: annotations

  private func overlayImage(_ list: [Annotation]) -> CGImage? {
    let w = Int(contentSize.width), h = Int(contentSize.height)
    guard let ctx = CGContext(data: nil, width: w, height: h, bitsPerComponent: 8, bytesPerRow: 0, space: space,
                              bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue) else { return nil }
    let W = Double(w), H = Double(h)
    for a in list {
      let color = CGColor(colorSpace: space, components: [a.color.r, a.color.g, a.color.b, a.color.a])!
      ctx.setFillColor(color); ctx.setStrokeColor(color)
      ctx.setLineWidth(max(1, a.lineWidth * H)); ctx.setLineCap(.round)
      switch a.shape {
      case .rect:
        let r = CGRect(x: a.x * W, y: (1 - a.y - a.h) * H, width: a.w * W, height: a.h * H)
        if a.filled { ctx.fill(r) } else { ctx.stroke(r) }
      case .arrow:
        let p1 = CGPoint(x: a.x * W, y: (1 - a.y) * H), p2 = CGPoint(x: a.x2 * W, y: (1 - a.y2) * H)
        ctx.move(to: p1); ctx.addLine(to: p2)
        let ang = atan2(p2.y - p1.y, p2.x - p1.x), head = max(10, 0.03 * H)
        for d in [Double.pi * 5 / 6, -Double.pi * 5 / 6] {
          ctx.move(to: p2); ctx.addLine(to: CGPoint(x: p2.x + head * cos(ang + d), y: p2.y + head * sin(ang + d)))
        }
        ctx.strokePath()
      case .text:
        let font = CTFontCreateWithName("Helvetica" as CFString, max(6, a.h * H), nil)
        let attrs: [CFString: Any] = [kCTFontAttributeName: font, kCTForegroundColorAttributeName: color]
        let line = CTLineCreateWithAttributedString(NSAttributedString(string: a.text, attributes: attrs as [NSAttributedString.Key: Any]))
        ctx.textPosition = CGPoint(x: a.x * W, y: (1 - a.y) * H - CTFontGetAscent(font))
        CTLineDraw(line, ctx)
      }
    }
    return ctx.makeImage()
  }
}
