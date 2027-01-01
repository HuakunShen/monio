// REAL macOS window scrolling capture (G17): ScreenCaptureKit window screenshot +
// background-first AXScrollBar stepping (falling back to CGEventPostToPid). Never prompts for permissions.
import ApplicationServices
import CoreGraphics
import Foundation
import MonioAXPrivateWindow
import MonioAXRead
@preconcurrency import ScreenCaptureKit

private let kWindowUnderPointerField = CGEventField(rawValue: 91)!
private let kWindowThatCanHandleField = CGEventField(rawValue: 92)!

final class SCKWindowScroller: WindowScrollBackend {
  private let eventSource = CGEventSource(stateID: .privateState)
  private let maxCaptureWidth = 960

  func canCaptureAndScroll() -> (screen: Bool, input: Bool) {
    (
      screen: CGPreflightScreenCaptureAccess(),
      input: AXIsProcessTrusted() && CGPreflightPostEventAccess()
    )
  }

  func captureWindow(windowId: UInt32) throws -> RGBAImage {
    guard #available(macOS 14.0, *) else {
      throw HelperError(code: "unsupported", msg: "window scroll capture needs macOS 14 or newer")
    }
    var outcome: Result<CGImage, Error>?
    let sem = DispatchSemaphore(value: 0)
    Task {
      do {
        let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
        guard let scWin = content.windows.first(where: { $0.windowID == windowId }) else {
          throw HelperError(code: "notFound", msg: "window \(windowId) is gone")
        }
        let filter = SCContentFilter(desktopIndependentWindow: scWin)
        let srcW = max(1, Int(scWin.frame.width.rounded()))
        let srcH = max(1, Int(scWin.frame.height.rounded()))
        let outW = min(srcW, self.maxCaptureWidth)
        let outH = max(1, Int((Double(srcH) * (Double(outW) / Double(srcW))).rounded()))

        let cfg = SCStreamConfiguration()
        cfg.width = outW
        cfg.height = outH
        cfg.showsCursor = false
        cfg.pixelFormat = kCVPixelFormatType_32BGRA
        outcome = .success(try await SCScreenshotManager.captureImage(contentFilter: filter, configuration: cfg))
      } catch {
        outcome = .failure(error)
      }
      sem.signal()
    }
    if sem.wait(timeout: .now() + 8) == .timedOut {
      throw HelperError(code: "internal", msg: "window screenshot timed out")
    }
    let cg = try outcome!.get()
    return try Self.rgba(from: cg)
  }

  func scrollWindow(windowId: UInt32, deltaY: Int) throws {
    guard let win = owner(windowId) else {
      throw HelperError(code: "notFound", msg: "window \(windowId) is gone")
    }

    // Background-first: adjust the main vertical AXScrollBar directly when settable.
    if stepVerticalAXScrollBar(windowId: windowId, winHeight: win.bounds.height, deltaY: deltaY) {
      usleep(180_000)
      return
    }

    // Fallback for custom views without AXScrollBar: background scroll event posted to pid.
    guard let ev = CGEvent(
      scrollWheelEvent2Source: eventSource,
      units: .pixel,
      wheelCount: 2,
      wheel1: Int32(-deltaY),
      wheel2: 0,
      wheel3: 0
    ) else {
      throw HelperError(code: "unsupported", msg: "failed to create scroll event")
    }
    ev.location = CGPoint(x: win.bounds.minX + win.bounds.width * 0.65, y: win.bounds.midY)
    ev.setIntegerValueField(kWindowUnderPointerField, value: Int64(windowId))
    ev.setIntegerValueField(kWindowThatCanHandleField, value: Int64(windowId))
    ev.postToPid(win.pid)
    usleep(180_000)
  }

  private func stepVerticalAXScrollBar(windowId: CGWindowID, winHeight: CGFloat, deltaY: Int) -> Bool {
    guard let root = axWindow(windowId, windowIDLookup: privateAXWindowID) else { return false }
    var bestBar: AXUIElement?
    var bestHeight = 0.0
    walk(root, maxDepth: 24, deadline: Date().addingTimeInterval(2)) { el, _, _ in
      guard role(el) == "AXScrollBar" else { return true }
      guard let f = frameResult(el).value, f.count == 4 else { return true }
      guard f[3] > f[2], f[3] > bestHeight else { return true }
      var settable: DarwinBoolean = false
      guard AXUIElementIsAttributeSettable(el, kAXValueAttribute as CFString, &settable) == .success,
        settable.boolValue
      else { return true }
      bestBar = el
      bestHeight = f[3]
      return true
    }
    guard let sb = bestBar else { return false }
    let current = (attr(sb, kAXValueAttribute) as? NSNumber)?.doubleValue ?? 0.0
    let stepRatio = min(0.45, max(0.24, abs(Double(deltaY)) / max(320.0, Double(winHeight) * 0.7)))
    let signed = deltaY >= 0 ? stepRatio : -stepRatio
    let next = max(0.0, min(1.0, current + signed))
    if abs(next - current) < 0.001 {
      return true // already at boundary: let caller see duplicate frames
    }
    return AXUIElementSetAttributeValue(sb, kAXValueAttribute as CFString, NSNumber(value: next)) == .success
  }

  private static func rgba(from image: CGImage) throws -> RGBAImage {
    let w = image.width
    let h = image.height
    var px = [UInt8](repeating: 0, count: w * h * 4)
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
    let ok = px.withUnsafeMutableBytes { raw -> Bool in
      guard let ctx = CGContext(
        data: raw.baseAddress,
        width: w,
        height: h,
        bitsPerComponent: 8,
        bytesPerRow: w * 4,
        space: CGColorSpaceCreateDeviceRGB(),
        bitmapInfo: info.rawValue
      ) else {
        return false
      }
      ctx.draw(image, in: CGRect(x: 0, y: 0, width: w, height: h))
      return true
    }
    guard ok else {
      throw HelperError(code: "internal", msg: "failed to draw window bitmap")
    }
    return RGBAImage(width: w, height: h, data: Data(px))
  }
}
