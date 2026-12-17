import CoreMedia
import CoreVideo
import Foundation
import MonioConsent
import ScreenCaptureKit

public struct MonioWindowInfo: Sendable, Equatable {
  public let windowID: UInt32
  public let ownerPID: Int32
  public let app: String
  public let title: String
  public let frame: CGRect
}

public enum MonioCaptureError: Error, Equatable {
  /// Screen Recording is not granted. Nothing was requested and no prompt was shown.
  case consentNeeded
  case windowNotFound
  case startFailed(String)
}

public struct MonioFrame: @unchecked Sendable {
  public let seq: UInt64
  /// Host monotonic clock when the frame was delivered to us (ns).
  public let receivedMonotonicNs: UInt64
  public let pixelSize: (width: Int, height: Int)
  public let buffer: CVPixelBuffer
}

public enum MonioCapture {
  /// Lists on-screen windows. Refuses (never prompts) when Screen Recording is not granted.
  public static func listWindows() async throws -> [MonioWindowInfo] {
    guard MonioConsent.check("screen.read").state == .granted else {
      throw MonioCaptureError.consentNeeded
    }
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    return content.windows.map {
      MonioWindowInfo(
        windowID: $0.windowID, ownerPID: $0.owningApplication?.processID ?? 0,
        app: $0.owningApplication?.applicationName ?? "", title: $0.title ?? "", frame: $0.frame)
    }
  }
}

/// One SCStream for exactly one window (desktopIndependentWindow). Never falls back to a
/// display crop: if the window is gone, `start` throws `windowNotFound`.
public final class MonioWindowStream: NSObject, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
  private var stream: SCStream?
  private let queue = DispatchQueue(label: "monio.capture.window")
  private let lock = NSLock()
  private var seq: UInt64 = 0
  private var handler: (@Sendable (MonioFrame) -> Void)?
  public private(set) var stopReason: String?

  public override init() { super.init() }

  public func start(
    windowID: UInt32, maxFps: Int = 30, handler: @escaping @Sendable (MonioFrame) -> Void
  ) async throws {
    guard MonioConsent.check("screen.read").state == .granted else {
      throw MonioCaptureError.consentNeeded
    }
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    guard let window = content.windows.first(where: { $0.windowID == windowID }) else {
      throw MonioCaptureError.windowNotFound
    }
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let cfg = SCStreamConfiguration()
    cfg.width = Int(window.frame.width)
    cfg.height = Int(window.frame.height)
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(max(1, maxFps)))
    cfg.queueDepth = 3
    cfg.showsCursor = false
    cfg.pixelFormat = kCVPixelFormatType_32BGRA  // callers read BGRA; do not rely on the default
    self.handler = handler
    let s = SCStream(filter: filter, configuration: cfg, delegate: self)
    do {
      try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
      try await s.startCapture()
    } catch {
      throw MonioCaptureError.startFailed("\(error)")
    }
    stream = s
  }

  public func stop() async {
    handler = nil
    try? await stream?.stopCapture()
    stream = nil
  }

  public func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .screen, sb.isValid, let buf = CMSampleBufferGetImageBuffer(sb) else { return }
    // Only complete frames: idle/blank/suspended are not new pictures.
    guard
      let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
      let raw = arr.first?[.status] as? Int, SCFrameStatus(rawValue: raw) == .complete
    else { return }
    lock.lock()
    seq += 1
    let n = seq
    lock.unlock()
    handler?(
      MonioFrame(
        seq: n, receivedMonotonicNs: DispatchTime.now().uptimeNanoseconds,
        pixelSize: (CVPixelBufferGetWidth(buf), CVPixelBufferGetHeight(buf)), buffer: buf))
  }

  public func stream(_ s: SCStream, didStopWithError error: Error) {
    stopReason = "\(error)"
  }
}
