// MediaSource for the host's system audio (monio-host --grant audio.system, ScreenCaptureKit helper). The host
// runs ONE audio capture for every client; this source only subscribes. It never approves or prompts: a host
// that does not grant audio.system, or a helper without Screen Recording, is permissionDenied.
import Foundation
import MonioMediaCore
import MonioHostClient

public final class HostAudioSource: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private let runtimeDir: String
  private let lock = NSLock()
  private var client: MonioHostClient?
  private var running = false
  private let queue = DispatchQueue(label: "monio.hostaudio")

  public init(id: String = "host-audio", label: String = "Host system audio", runtimeDir: String) {
    self.info = TrackInfo(id: id, kind: .audio, label: label, sampleRate: 48000, channels: 2)
    self.runtimeDir = runtimeDir
  }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    let c: MonioHostClient, ch: HostAudioChannel
    var made: MonioHostClient?
    do {
      c = try MonioHostClient.connect(runtimeDir: runtimeDir, name: "monio-host-audio")
      made = c
      let opened = try c.openSessionGranted(request: ["audio.system"])
      guard opened.granted.contains("audio.system") else { throw MediaError.permissionDenied("host did not grant audio.system") }
      let sub = try c.audioSubscribe()
      ch = try c.openAudioChannel(subscription: sub)
    } catch { made?.close(); throw HostWindowSource.mapDenied(error) }
    lock.lock(); client = c; running = true; lock.unlock()
    queue.async { [weak self] in
      while let self, self.isRunning {
        do {
          let k = try ch.next(timeoutMs: 250)
          guard k.format == "audio/f32le-interleaved" else { continue }
          audio(AudioChunk(seq: k.seq, ptsNs: k.ptsNs, sampleRate: k.sampleRate, channels: k.channels, frames: k.frames, data: k.payload))
        } catch let e as MonioHostError where e.code == "freshUnavailable" {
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
}
