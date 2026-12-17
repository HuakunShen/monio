import CoreMedia
import CoreVideo
import AppKit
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
  private var starting = false
  private var stopRequested = false
  // All mutable state below is guarded by `lock` (SCK calls back on its own queue).
  private var handler: (@Sendable (MonioFrame) -> Void)?
  private var idleHandler: (@Sendable () -> Void)?
  private var stopHandler: (@Sendable (String) -> Void)?
  private var _stopReason: String?
  public var stopReason: String? { lock.lock(); defer { lock.unlock() }; return _stopReason }

  public override init() { super.init() }
  // Sync helper so async code never calls NSLock.lock() directly (unavailable from async contexts).
  private func locked<T>(_ f: () -> T) -> T { lock.lock(); defer { lock.unlock() }; return f() }

  public func start(
    windowID: UInt32, maxFps: Int = 30,
    onIdle: (@Sendable () -> Void)? = nil, onStop: (@Sendable (String) -> Void)? = nil,
    handler: @escaping @Sendable (MonioFrame) -> Void
  ) async throws {
    let busy = locked { () -> Bool in
      let b = stream != nil || starting
      if !b { starting = true; stopRequested = false }
      return b
    }
    guard !busy else { throw MonioCaptureError.startFailed("stream already started") }
    defer { locked { starting = false } }
    guard MonioConsent.check("screen.read").state == .granted else {
      throw MonioCaptureError.consentNeeded
    }
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    guard let window = content.windows.first(where: { $0.windowID == windowID }) else {
      throw MonioCaptureError.windowNotFound
    }
    let filter = SCContentFilter(desktopIndependentWindow: window)
    let cfg = SCStreamConfiguration()
    // Pixels, not points: Retina windows are scale x larger (pointPixelScale, macOS 14+).
    var scale: CGFloat = 1
    if #available(macOS 14.0, *) { scale = max(1.0, CGFloat(filter.pointPixelScale)) }
    else { scale = NSScreen.main?.backingScaleFactor ?? 2 }
    cfg.width = Int((window.frame.width * scale).rounded())
    cfg.height = Int((window.frame.height * scale).rounded())
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(max(1, maxFps)))
    cfg.queueDepth = 3
    cfg.showsCursor = false
    cfg.pixelFormat = kCVPixelFormatType_32BGRA  // callers read BGRA; do not rely on the default
    locked { self.handler = handler; self.idleHandler = onIdle; self.stopHandler = onStop }
    let s = SCStream(filter: filter, configuration: cfg, delegate: self)
    do {
      try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
      try await s.startCapture()
    } catch {
      throw MonioCaptureError.startFailed("\(error)")
    }
    // A stop() that arrived while we were starting must win: do not leave a running stream behind.
    let cancelled = locked { () -> Bool in
      if stopRequested { return true }
      stream = s
      return false
    }
    if cancelled {
      try? await s.stopCapture()
      locked { self.handler = nil; self.idleHandler = nil; self.stopHandler = nil }
      throw MonioCaptureError.startFailed("stopped while starting")
    }
  }

  public func stop() async {
    let s = locked { () -> SCStream? in
      stopRequested = true
      handler = nil; idleHandler = nil; stopHandler = nil
      let s = stream
      stream = nil
      return s
    }
    try? await s?.stopCapture()
  }

  public func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    guard type == .screen, sb.isValid else { return }
    guard
      let arr = CMSampleBufferGetSampleAttachmentsArray(sb, createIfNecessary: false) as? [[SCStreamFrameInfo: Any]],
      let raw = arr.first?[.status] as? Int, let status = SCFrameStatus(rawValue: raw)
    else { return }
    if status == .idle {
      // Nothing changed since the last picture: a static window is still current, not stale.
      lock.lock(); let h = idleHandler; lock.unlock()
      h?()
      return
    }
    // Only complete frames are new pictures (blank/suspended/started are not).
    guard status == .complete, let buf = CMSampleBufferGetImageBuffer(sb) else { return }
    lock.lock()
    seq += 1
    let n = seq
    let h = handler
    lock.unlock()
    h?(
      MonioFrame(
        seq: n, receivedMonotonicNs: DispatchTime.now().uptimeNanoseconds,
        pixelSize: (CVPixelBufferGetWidth(buf), CVPixelBufferGetHeight(buf)), buffer: buf))
  }

  public func stream(_ s: SCStream, didStopWithError error: Error) {
    lock.lock(); _stopReason = "\(error)"; let h = stopHandler; lock.unlock()
    h?("\(error)")
  }
}
