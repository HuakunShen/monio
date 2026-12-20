// REAL capture sources (slice R5). NOT RUN by `swift test` (they need Screen Recording / Microphone); the owner-run checks are in
// README.md. Nothing in this file asks for a permission: `PermissionGate` already refused the `start` when a grant was missing.
// Nothing starts by itself: a source is created only inside a valid `start` command, whose spec names the target.
import AVFoundation
import CoreGraphics
import CoreMedia
import Foundation
import ScreenCaptureKit

/// One SCStream for one display or one window (the host approved the target; the helper only checks that the id exists).
/// BGRA pixel buffers go to the sink untouched; system audio (excluding this process) arrives as sample buffers too.
final class SCKFrameSource: NSObject, FrameSource, SCStreamOutput, SCStreamDelegate, @unchecked Sendable {
  private let plan: SourcePlan
  private let queue = DispatchQueue(label: "monio.recordhelper.sck")
  private let lock = NSLock()
  private var stream: SCStream?
  private var sink: FrameSink?
  private var stopping = false

  init(plan: SourcePlan) { self.plan = plan }

  /// The screen's pixel scale, lowered so the long edge stays within what the H.264 encoder accepts.
  static func nativeScale(_ native: Double, width: Double, height: Double) -> Double {
    min(native, max(1, 4096 / max(width, height, 1)))
  }

  static func evenPixels(_ points: Double, scale: Double) -> Int {
    let v = Int((points * scale).rounded())
    return max(2, min(8192, v)) & ~1
  }

  func start(sink: FrameSink) throws {
    lock.lock(); self.sink = sink; lock.unlock()
    var failure: Error?
    let sem = DispatchSemaphore(value: 0)
    Task {
      do { try await self.startAsync() } catch { failure = error }
      sem.signal()
    }
    sem.wait()
    if let failure { throw failure }
  }

  private func startAsync() async throws {
    guard let kind = plan.targetKind, let id = plan.targetId else { throw HelperError(code: "badRequest", msg: "no capture target") }
    // Ensure CoreGraphics WindowServer connection is initialized before ScreenCaptureKit calls (avoids CGS_REQUIRE_INIT in headless CLI tools).
    _ = CGMainDisplayID()
    let content = try await SCShareableContent.excludingDesktopWindows(false, onScreenWindowsOnly: true)
    let filter: SCContentFilter
    let size: (Double, Double)
    switch kind {
    case .display:
      guard let d = content.displays.first(where: { $0.displayID == id }) else { throw HelperError(code: "targetNotFound", msg: "no display with id \(id)") }
      let excluded = plan.excludedWindowIDs.isEmpty
        ? []
        : content.windows.filter { plan.excludedWindowIDs.contains($0.windowID) }
      filter = SCContentFilter(display: d, excludingWindows: excluded)
      size = (Double(d.width), Double(d.height))
    case .window:
      guard let w = content.windows.first(where: { $0.windowID == id }) else { throw HelperError(code: "targetNotFound", msg: "no window with id \(id)") }
      filter = SCContentFilter(desktopIndependentWindow: w)   // never falls back to a display crop
      size = (Double(w.frame.width), Double(w.frame.height))
    }
    let cfg = SCStreamConfiguration()
    cfg.pixelFormat = kCVPixelFormatType_32BGRA
    var scale = plan.pixelScale
    if scale == 0 {
      var native = 1.0
      if #available(macOS 14.0, *) { native = Double(filter.pointPixelScale) }
      scale = Self.nativeScale(native, width: size.0, height: size.1)
    }
    cfg.width = Self.evenPixels(size.0, scale: scale)
    cfg.height = Self.evenPixels(size.1, scale: scale)
    cfg.minimumFrameInterval = CMTime(value: 1, timescale: CMTimeScale(max(1, plan.fps)))
    cfg.showsCursor = plan.showsCursor
    cfg.queueDepth = 5
    if plan.systemAudio {
      cfg.capturesAudio = true
      cfg.excludesCurrentProcessAudio = true
      cfg.sampleRate = SampleIngest.audioRate
      cfg.channelCount = 2
    }
    let s = SCStream(filter: filter, configuration: cfg, delegate: self)
    try s.addStreamOutput(self, type: .screen, sampleHandlerQueue: queue)
    if plan.systemAudio { try s.addStreamOutput(self, type: .audio, sampleHandlerQueue: queue) }
    setStream(s)
    try await s.startCapture()
  }

  private func setStream(_ s: SCStream) { lock.lock(); stream = s; lock.unlock() }

  func stop() {
    lock.lock(); stopping = true; let s = stream; stream = nil; lock.unlock()
    guard let s else { return }
    let sem = DispatchSemaphore(value: 0)
    Task { try? await s.stopCapture(); sem.signal() }
    _ = sem.wait(timeout: .now() + 5)
  }

  func stream(_ s: SCStream, didOutputSampleBuffer sb: CMSampleBuffer, of type: SCStreamOutputType) {
    lock.lock(); let k = sink; lock.unlock()
    switch type {
    case .screen: k?.video(sb)
    case .audio: k?.systemAudio(sb)
    default: break
    }
  }

  /// Display disconnected, window closed, SCStreamError: the recording is finalized as complete, reason `sourceEnded`.
  func stream(_ s: SCStream, didStopWithError error: Error) {
    lock.lock(); let own = stopping; let k = sink; lock.unlock()
    if !own { k?.ended("\(error)") }
  }
}

/// Microphone through AVCaptureSession, converted by the output to 48 kHz mono Float32. Status was checked read-only
/// before; this class never calls requestAccess.
final class MicFrameSource: NSObject, FrameSource, AVCaptureAudioDataOutputSampleBufferDelegate, @unchecked Sendable {
  private let session = AVCaptureSession()
  private let queue = DispatchQueue(label: "monio.recordhelper.mic")
  private let lock = NSLock()
  private var sink: FrameSink?
  private var observer: NSObjectProtocol?

  func start(sink: FrameSink) throws {
    guard let dev = AVCaptureDevice.default(for: .audio) else { throw HelperError(code: "sourceFailed", msg: "no microphone device") }
    let input = try AVCaptureDeviceInput(device: dev)
    let out = AVCaptureAudioDataOutput()
    out.audioSettings = [AVFormatIDKey: kAudioFormatLinearPCM, AVSampleRateKey: SampleIngest.audioRate, AVNumberOfChannelsKey: 1,
                         AVLinearPCMBitDepthKey: 32, AVLinearPCMIsFloatKey: true, AVLinearPCMIsBigEndianKey: false, AVLinearPCMIsNonInterleaved: false]
    lock.lock(); self.sink = sink; lock.unlock()
    out.setSampleBufferDelegate(self, queue: queue)
    session.beginConfiguration()
    guard session.canAddInput(input), session.canAddOutput(out) else { session.commitConfiguration(); throw HelperError(code: "sourceFailed", msg: "cannot configure the microphone session") }
    session.addInput(input); session.addOutput(out)
    session.commitConfiguration()
    observer = NotificationCenter.default.addObserver(forName: .AVCaptureSessionRuntimeError, object: session, queue: nil) { [weak self] n in
      self?.lock.lock(); let k = self?.sink; self?.lock.unlock()
      k?.ended("microphone: \(n.userInfo?[AVCaptureSessionErrorKey] ?? "runtime error")")
    }
    session.startRunning()
    guard session.isRunning else { throw HelperError(code: "sourceFailed", msg: "the microphone session did not start") }
  }

  func stop() {
    if let o = observer { NotificationCenter.default.removeObserver(o); observer = nil }
    lock.lock(); sink = nil; lock.unlock()
    if session.isRunning { session.stopRunning() }
  }

  func captureOutput(_ output: AVCaptureOutput, didOutput sb: CMSampleBuffer, from connection: AVCaptureConnection) {
    lock.lock(); let k = sink; lock.unlock()
    k?.mic(sb)
  }
}

/// Screen/window and microphone together: starts in order, stops all, and undoes the first when the second fails.
final class CompositeFrameSource: FrameSource, @unchecked Sendable {
  private let parts: [FrameSource]
  init(_ parts: [FrameSource]) { self.parts = parts }
  func start(sink: FrameSink) throws {
    var started: [FrameSource] = []
    do { for p in parts { try p.start(sink: sink); started.append(p) } }
    catch { started.reversed().forEach { $0.stop() }; throw error }
  }
  func stop() { parts.reversed().forEach { $0.stop() } }
}

let defaultSourceFactory: SourceFactory = { plan in
  var parts: [FrameSource] = []
  if plan.needsScreenRecording { parts.append(SCKFrameSource(plan: plan)) }
  if plan.mic { parts.append(MicFrameSource()) }
  return CompositeFrameSource(parts)
}
