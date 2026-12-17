// Window track: adapter from MonioCapture's single-window SCStream to a MediaSource. MonioCapture itself gains no
// media dependency; this target is the only bridge, so a screenshot-only consumer links neither.
import Foundation
import MonioCapture
import MonioConsent
import MonioMediaCore

public final class WindowSource: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private let windowID: UInt32
  private let stream = MonioWindowStream()
  private let enc = JPEGEncoder(quality: 0.7, maxWidth: 1920)
  private let fps: Int
  private var task: Task<Void, Never>?
  public private(set) var lastError: String?

  public init(window: MonioWindowInfo, fps: Int = 30) {
    windowID = window.windowID; self.fps = fps
    info = TrackInfo(id: "window:\(window.windowID)", kind: .video, label: "\(window.app) — \(window.title)",
                     width: Int(window.frame.width), height: Int(window.frame.height))
  }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    guard MonioConsent.check("screen.read").state == .granted else { throw MediaError.permissionDenied("screen.read") }
    let enc = self.enc, id = windowID, fps = fps, stream = stream
    task = Task {
      do {
        try await stream.start(windowID: id, maxFps: fps) { f in
          guard let j = enc.encode(f.buffer) else { return }
          video(VideoFrame(seq: f.seq, ptsNs: f.receivedMonotonicNs, width: j.width, height: j.height, format: "image/jpeg", data: j.data))
        }
      } catch { self.lastError = "\(error)" }
    }
  }
  public func stop() {
    let s = stream, t = task; task = nil
    Task { t?.cancel(); await s.stop() }
  }
}
