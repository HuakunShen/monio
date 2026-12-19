// REAL display capture (G7): one ScreenCaptureKit screenshot per command. NOT RUN by `swift test`: it needs Screen
// Recording, and `swift test` only reaches it through the MONIO_REAL_SCK=1 owner-run test. DisplayHelperCore calls
// `capture` only AFTER CGPreflightScreenCaptureAccess() said yes; nothing in this file asks for a permission.
// Display enumeration uses CoreGraphics only (no permission, no prompt).
// Shape follows swift/Sources/MonioPickerUI/FrameProviders.swift (ScreenCaptureKitFrameProvider, preflight first).
import CoreGraphics
import Foundation
@preconcurrency import ScreenCaptureKit

/// Display enumeration with CoreGraphics only (no permission, no prompt).
enum CGDisplays {
  static func list() -> [DisplayDesc] {
    var count: UInt32 = 0
    guard CGGetActiveDisplayList(0, nil, &count) == .success, count > 0 else { return [] }
    var ids = [CGDirectDisplayID](repeating: 0, count: Int(count))
    guard CGGetActiveDisplayList(count, &ids, &count) == .success else { return [] }
    let main = CGMainDisplayID()
    return ids.prefix(Int(count)).map { id in
      let b = CGDisplayBounds(id)  // global points, top-left origin of the primary display
      let mode = CGDisplayCopyDisplayMode(id)
      let pw = mode?.pixelWidth ?? Int(b.width), ph = mode?.pixelHeight ?? Int(b.height)
      return DisplayDesc(id: id, x: b.origin.x, y: b.origin.y, w: b.width, h: b.height, pixelWidth: pw, pixelHeight: ph, primary: id == main)
    }
  }
}

/// macOS 13 has no SCScreenshotManager: lists displays, refuses captures (typed), never falls back to another API.
final class LegacyCapturer: DisplayCapturer {
  func displays() throws -> [DisplayDesc] { CGDisplays.list() }
  func capture(display: DisplayDesc, region: PixelRegion) throws -> RawImage {
    throw HelperError(code: "unsupported", msg: "display screenshots need macOS 14 or newer")
  }
}

func makeSystemCapturer() -> DisplayCapturer {
  if #available(macOS 14.0, *) { return SCKDisplayCapturer() }
  return LegacyCapturer()
}

@available(macOS 14.0, *)
final class SCKDisplayCapturer: DisplayCapturer {
  func displays() throws -> [DisplayDesc] { CGDisplays.list() }

  func capture(display: DisplayDesc, region: PixelRegion) throws -> RawImage {
    var result: Result<CGImage, Error>?
    let sem = DispatchSemaphore(value: 0)
    Task {
      do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let sc = content.displays.first(where: { $0.displayID == display.id }) else {
          throw HelperError(code: "notFound", msg: "no display with this id")
        }
        // Exclude by process id: this helper has no windows, but a second copy of anything must stay visible.
        let filter = SCContentFilter(display: sc, excludingApplications: [], exceptingWindows: [])
        let cfg = SCStreamConfiguration()
        let p = RegionMath.sourceRectPoints(region, scale: display.scale)
        cfg.sourceRect = CGRect(x: p.x, y: p.y, width: p.w, height: p.h)  // display-local points, top-left origin
        cfg.width = region.w
        cfg.height = region.h
        cfg.showsCursor = false
        cfg.pixelFormat = kCVPixelFormatType_32BGRA
        result = .success(try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg))
      } catch { result = .failure(error) }
      sem.signal()
    }
    if sem.wait(timeout: .now() + 8) == .timedOut { throw HelperError(code: "internal", msg: "capture timed out") }
    let cg = try result!.get()
    return try Self.bgra(cg, width: region.w, height: region.h)
  }

  /// Draw into a known BGRA layout of exactly the requested size.
  static func bgra(_ image: CGImage, width: Int, height: Int) throws -> RawImage {
    var px = [UInt8](repeating: 0, count: width * height * 4)
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue)
    let ok = px.withUnsafeMutableBytes { raw -> Bool in
      guard let ctx = CGContext(data: raw.baseAddress, width: width, height: height, bitsPerComponent: 8, bytesPerRow: width * 4,
                                space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: info.rawValue) else { return false }
      ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
      return true
    }
    guard ok else { throw HelperError(code: "internal", msg: "bitmap") }
    return RawImage(width: width, height: height, bgra: px)
  }
}
