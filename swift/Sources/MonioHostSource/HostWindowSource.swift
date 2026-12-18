// MediaSource backed by a running monio-host (which must run with --helper-jpeg): the Sample consumes the host's
// window capture instead of opening its own SCStream. Never prompts or approves; a host denial is permissionDenied.
import Foundation
import ImageIO
import UniformTypeIdentifiers
import MonioMediaCore
import MonioHostClient

public final class HostWindowSource: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private let runtimeDir: String
  private let targetID: String?
  private let match: (app: String, title: String?)?
  private let maxFps: Int
  private let lock = NSLock()
  private var client: MonioHostClient?
  private var running = false
  private let queue = DispatchQueue(label: "monio.hostsource")

  /// `targetID` nil picks the first target the host lists.
  /// Target refs are minted per host session, so a ref from another session is stale. `match` (app + title) is resolved
  /// inside this source's own session instead; `targetID` is only for a ref minted by the same session.
  public init(id: String = "host-window", label: String = "Host window", runtimeDir: String, targetID: String? = nil,
              match: (app: String, title: String?)? = nil, maxFps: Int = 30) {
    self.info = TrackInfo(id: id, kind: .video, label: label)
    self.runtimeDir = runtimeDir; self.targetID = targetID; self.match = match; self.maxFps = maxFps
  }

  static func mapDenied(_ e: Error) -> Error {
    if let h = e as? MonioHostError, ["denied", "notAuthorized", "consentNeeded"].contains(h.code) {
      return MediaError.permissionDenied("host: \(h.description)")
    }
    return e
  }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    let c: MonioHostClient, ch: HostDataChannel, sub: String
    do {
      c = try MonioHostClient.connect(runtimeDir: runtimeDir, name: "monio-host-source")
      _ = try c.openSession()
      let tid: String
      if let m = match {
        let all = try c.targets()
        guard let t = all.first(where: { $0.app == m.app && $0.title == m.title }) ?? all.first(where: { $0.app == m.app }) else {
          c.close(); throw MediaError.deviceUnavailable("host target \(m.app) is gone")
        }
        tid = t.target
      } else if let t = targetID { tid = t } else {
        guard let first = try c.targets().first else { c.close(); throw MediaError.deviceUnavailable("host lists no targets") }
        tid = first.target
      }
      // Ask the host to approve the target: the host's own policy decides (we never approve or prompt).
      try c.pick(tid)
      sub = try c.subscribe(target: tid, maxFps: maxFps)
      ch = try c.openDataChannel(subscription: sub)
    } catch { throw Self.mapDenied(error) }
    lock.lock(); client = c; running = true; lock.unlock()
    queue.async { [weak self] in
      while let self, self.isRunning {
        do {
          let f = try ch.next(timeoutMs: 250)
          guard let jpeg = Self.toJPEG(f) else { continue }
          video(VideoFrame(seq: f.meta.seq, ptsNs: f.meta.captureMonotonicNs, width: f.meta.width, height: f.meta.height,
                           format: "image/jpeg", data: jpeg))
        } catch let e as MonioHostError where e.code == "freshUnavailable" || e.code == "staleFrame" {
          continue
        } catch { break }
      }
      ch.close()
    }
  }

  private var isRunning: Bool { lock.lock(); defer { lock.unlock() }; return running }

  public func stop() {
    lock.lock(); running = false; let c = client; client = nil; lock.unlock()
    c?.stopSession(); c?.close()
  }

  /// JPEG passes through; PNG is converted with ImageIO. Other formats are dropped.
  static func toJPEG(_ f: HostFrame) -> Data? {
    switch f.meta.format {
    case "image/jpeg": return f.payload
    case "image/png":
      guard let src = CGImageSourceCreateWithData(f.payload as CFData, nil), let img = CGImageSourceCreateImageAtIndex(src, 0, nil) else { return nil }
      let out = NSMutableData()
      guard let dst = CGImageDestinationCreateWithData(out, UTType.jpeg.identifier as CFString, 1, nil) else { return nil }
      CGImageDestinationAddImage(dst, img, [kCGImageDestinationLossyCompressionQuality: 0.7] as CFDictionary)
      return CGImageDestinationFinalize(dst) ? out as Data : nil
    default: return nil
    }
  }
}
