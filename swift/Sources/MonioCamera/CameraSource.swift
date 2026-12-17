// Camera track via AVCaptureVideoDataOutput (live frames; Xross only records camera to a file, so this is new code).
// Refuses (never prompts) unless Camera access is already authorized.
import AVFoundation
import CoreMedia
import Foundation
import MonioMediaCore

public final class CameraSource: NSObject, MediaSource, AVCaptureVideoDataOutputSampleBufferDelegate, @unchecked Sendable {
  public let info: TrackInfo
  private let deviceID: String?
  private let session = AVCaptureSession()
  private let queue = DispatchQueue(label: "monio.camera")
  private let enc = JPEGEncoder(quality: 0.7, maxWidth: 1920)
  private var seq: UInt64 = 0
  private var sink: (@Sendable (VideoFrame) -> Void)?

  public struct Device: Sendable { public let id: String; public let name: String }
  public static func devices() -> [Device] {
    var types: [AVCaptureDevice.DeviceType] = [.builtInWideAngleCamera]
    if #available(macOS 14.0, *) { types += [.external, .continuityCamera] } else { types += [.externalUnknown] }
    return AVCaptureDevice.DiscoverySession(deviceTypes: types, mediaType: .video, position: .unspecified)
      .devices.map { Device(id: $0.uniqueID, name: $0.localizedName) }
  }
  public static var authorization: AVAuthorizationStatus { AVCaptureDevice.authorizationStatus(for: .video) }
  public static func requestAccess() async -> Bool { await AVCaptureDevice.requestAccess(for: .video) }

  public init(deviceID: String? = nil, label: String = "Camera") {
    self.deviceID = deviceID
    info = TrackInfo(id: "camera:" + (deviceID ?? "default"), kind: .video, label: label, width: 1280, height: 720)
    super.init()
  }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    guard Self.authorization == .authorized else { throw MediaError.permissionDenied("camera") }
    let dev: AVCaptureDevice? = deviceID.flatMap { AVCaptureDevice(uniqueID: $0) } ?? AVCaptureDevice.default(for: .video)
    guard let dev, let input = try? AVCaptureDeviceInput(device: dev), session.canAddInput(input) else {
      throw MediaError.deviceUnavailable(deviceID ?? "default camera")
    }
    sink = video
    session.beginConfiguration()
    if session.canSetSessionPreset(.hd1280x720) { session.sessionPreset = .hd1280x720 }
    session.addInput(input)
    let out = AVCaptureVideoDataOutput()
    out.alwaysDiscardsLateVideoFrames = true  // never queue behind a slow consumer
    out.videoSettings = [kCVPixelBufferPixelFormatTypeKey as String: kCVPixelFormatType_32BGRA]
    out.setSampleBufferDelegate(self, queue: queue)
    guard session.canAddOutput(out) else { session.commitConfiguration(); throw MediaError.notSupported("video output") }
    session.addOutput(out)
    session.commitConfiguration()
    session.startRunning()
  }

  public func stop() {
    session.stopRunning()
    for i in session.inputs { session.removeInput(i) }
    for o in session.outputs { session.removeOutput(o) }
    sink = nil
  }

  public func captureOutput(_ output: AVCaptureOutput, didOutput sb: CMSampleBuffer, from connection: AVCaptureConnection) {
    guard let pb = CMSampleBufferGetImageBuffer(sb), let sink else { return }
    // Capture PTS is on the host clock (seconds) for AVCapture sessions.
    let pts = CMTimeGetSeconds(CMSampleBufferGetPresentationTimeStamp(sb))
    guard let j = enc.encode(pb) else { return }
    seq += 1
    sink(VideoFrame(seq: seq, ptsNs: UInt64(max(0, pts) * 1e9), width: j.width, height: j.height, format: "image/jpeg", data: j.data))
  }
}
