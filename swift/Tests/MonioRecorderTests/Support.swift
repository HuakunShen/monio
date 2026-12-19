import XCTest
import AVFoundation
@testable import MonioRecorder
import MonioRecordManifest

/// A host clock the test drives by hand, so recordings are fast and deterministic while the encoder stays real.
final class FakeNow: @unchecked Sendable {
  private let lock = NSLock()
  private var ns: UInt64 = 5_000_000_000
  var value: UInt64 { lock.lock(); defer { lock.unlock() }; return ns }
  func advance(sec: Double) { lock.lock(); ns += UInt64(sec * 1e9); lock.unlock() }
}

func makeTempDir(_ name: String = #function) throws -> URL {
  let base = URL(fileURLWithPath: "/Users/hk/.xross-tmp", isDirectory: true)
  let d = base.appendingPathComponent("rec-r3-test-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true)
  return d
}

struct AssetInfo { var readable: Bool; var duration: Double; var video: Int; var audio: Int }
func assetInfo(_ url: URL) -> AssetInfo {
  let i = PartialInspector.inspect(url)
  return AssetInfo(readable: i.readable, duration: i.durationSec, video: i.videoTracks, audio: i.audioTracks)
}

/// Drive `seconds` of synthetic video (and system audio / mic) through a session at `fps`, advancing the fake clock.
func drive(_ s: RecordSession, now: FakeNow, seconds: Double, fps: Int = 30, system: Int? = nil, mic: Int? = nil, video: Bool = true, startIndex: Int = 0) {
  let frames = Int(seconds * Double(fps))
  for i in 0..<frames {
    if video, let pb = SyntheticFrames.gradient(width: 320, height: 180, index: startIndex + i) { s.appendVideo(pb) }
    let n = system.map { $0 / fps } ?? 0
    if let sr = system { s.appendSystemAudio(AudioChunk.tone(sampleRate: sr, channels: 2, frames: n, startFrame: (startIndex + i) * n)) }
    if let sr = mic { s.appendMic(AudioChunk.tone(sampleRate: sr, channels: 1, frames: sr / fps, startFrame: (startIndex + i) * (sr / fps))) }
    now.advance(sec: 1.0 / Double(fps))
  }
}

func killProbeURL() -> URL? {
  let dir = Bundle(for: FakeNow.self as AnyObject.Type as? AnyClass ?? KillAnchor.self).bundleURL.deletingLastPathComponent()
  for n in ["monio-recorder-kill-probe", "MonioRecorderKillProbe"] {
    let u = dir.appendingPathComponent(n)
    if FileManager.default.isExecutableFile(atPath: u.path) { return u }
  }
  return nil
}
final class KillAnchor: XCTestCase {}
