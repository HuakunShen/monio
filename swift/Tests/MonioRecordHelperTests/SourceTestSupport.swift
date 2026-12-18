import XCTest
import AVFoundation
import CoreMedia
import CoreVideo
import MonioRecorder
import MonioRecordManifest
@testable import MonioRecordHelper

// SIMULATED capture: no ScreenCaptureKit, no AVCaptureSession, no permission API is touched by anything in this file.

struct FakeProbe: PermissionProbe {
  var screen: Bool
  var mic: MicStatus
  let calls = CallCounter()
  func screenRecordingGranted() -> Bool { calls.bump(); return screen }
  func microphoneStatus() -> MicStatus { calls.bump(); return mic }
}

final class CallCounter: @unchecked Sendable {
  private let l = NSLock(); private var n = 0
  func bump() { l.lock(); n += 1; l.unlock() }
  var count: Int { l.lock(); defer { l.unlock() }; return n }
}

/// A FrameSource whose "stream" is a script run on a background queue after `start` returns (like SCK's callback queue).
final class FakeSource: FrameSource, @unchecked Sendable {
  var startError: Error?
  var script: (FrameSink) -> Void = { _ in }
  private let q = DispatchQueue(label: "fake.source")
  private let l = NSLock()
  private(set) var starts = 0, stops = 0
  var isStopped: Bool { l.lock(); defer { l.unlock() }; return stops > 0 }
  private(set) var sink: FrameSink?
  func start(sink: FrameSink) throws {
    l.lock(); starts += 1; self.sink = sink; l.unlock()
    if let startError { throw startError }
    let s = script
    q.async { s(sink) }
  }
  func stop() { l.lock(); stops += 1; l.unlock(); q.sync { } }
}

final class FactoryBox: @unchecked Sendable {
  let source: FakeSource
  private let l = NSLock()
  private(set) var plans: [SourcePlan] = []
  init(_ s: FakeSource = FakeSource()) { source = s }
  var factory: SourceFactory { { [self] plan in l.lock(); plans.append(plan); l.unlock(); return source } }
  var made: Int { l.lock(); defer { l.unlock() }; return plans.count }
}

final class Lines: @unchecked Sendable {
  private let l = NSLock(); private var all: [[String: Any]] = []
  func add(_ d: Data) { if let o = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] { l.lock(); all.append(o); l.unlock() } }
  var snapshot: [[String: Any]] { l.lock(); defer { l.unlock() }; return all }
  func reply(_ id: Int) -> [String: Any]? { snapshot.first { ($0["id"] as? Int) == id } }
  func terminal(timeout: Double = 8) -> [String: Any]? {
    let end = Date().addingTimeInterval(timeout)
    while Date() < end {
      if let t = snapshot.first(where: { ($0["event"] as? String) == "state" && (["done", "failed"].contains($0["state"] as? String ?? "")) }) { return t }
      usleep(10_000)
    }
    return nil
  }
}

struct Harness {
  let core: RecordHelperCore
  let lines: Lines
  let box: FactoryBox
  let probe: FakeProbe
  let dir: URL
  var nextId = 1

  init(source: HelperSource = .screen, probe: FakeProbe = FakeProbe(screen: true, mic: .authorized), box: FactoryBox = FactoryBox()) throws {
    dir = try makeRecDir()
    let ls = Lines()
    lines = ls; self.box = box; self.probe = probe
    core = RecordHelperCore(source: source, launchDir: dir.path, probe: probe, factory: box.factory, send: { ls.add($0) })
  }

  @discardableResult
  mutating func call(_ cmd: String, spec: [String: Any]? = nil) -> [String: Any] {
    let id = nextId; nextId += 1
    var o: [String: Any] = ["id": id, "cmd": cmd]
    if let spec { o["spec"] = spec }
    core.handle(line: try! JSONSerialization.data(withJSONObject: o))
    return lines.reply(id) ?? ["error": "noReply"]
  }

  func spec(id: String = "rec00001", video: Bool = true, system: Bool = false, mic: Bool = false, target: [String: Any]? = ["kind": "display", "id": 1], extra: [String: Any] = [:]) -> [String: Any] {
    var s: [String: Any] = ["recordingId": id, "dir": dir.path, "video": video, "systemAudio": system, "mic": mic]
    if let target { s["target"] = target }
    for (k, v) in extra { s[k] = v }
    return s
  }
  var dirNames: [String] { ((try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []).sorted() }
  func cleanup() { try? FileManager.default.removeItem(at: dir) }
}

// MARK: sample buffer builders

func ns(_ v: UInt64) -> CMTime { CMTime(value: CMTimeValue(v), timescale: 1_000_000_000) }

func makeVideoSB(_ pb: CVPixelBuffer, pts: CMTime) -> CMSampleBuffer {
  var fd: CMVideoFormatDescription?
  CMVideoFormatDescriptionCreateForImageBuffer(allocator: nil, imageBuffer: pb, formatDescriptionOut: &fd)
  var timing = CMSampleTimingInfo(duration: .invalid, presentationTimeStamp: pts, decodeTimeStamp: .invalid)
  var sb: CMSampleBuffer?
  let st = CMSampleBufferCreateReadyWithImageBuffer(allocator: nil, imageBuffer: pb, formatDescription: fd!, sampleTiming: &timing, sampleBufferOut: &sb)
  precondition(st == noErr && sb != nil, "CMSampleBufferCreateReadyWithImageBuffer \(st)")
  return sb!
}

/// BGRA gradient with an optional row padding (bytes-per-row alignment), to exercise stride handling.
func makePixelBuffer(width: Int, height: Int, index: Int, rowAlignment: Int? = nil, format: OSType = kCVPixelFormatType_32BGRA) -> CVPixelBuffer {
  var attrs: [CFString: Any] = [kCVPixelBufferIOSurfacePropertiesKey: [:]]
  if let a = rowAlignment { attrs[kCVPixelBufferBytesPerRowAlignmentKey] = a }
  var pb: CVPixelBuffer?
  precondition(CVPixelBufferCreate(nil, width, height, format, attrs as CFDictionary, &pb) == kCVReturnSuccess)
  let b = pb!
  if format == kCVPixelFormatType_32BGRA {
    CVPixelBufferLockBaseAddress(b, [])
    let stride = CVPixelBufferGetBytesPerRow(b)
    let base = CVPixelBufferGetBaseAddress(b)!
    for y in 0..<height {
      let row = base.advanced(by: y * stride).assumingMemoryBound(to: UInt8.self)
      for x in 0..<width { row[x * 4] = UInt8((x * 3 + index * 9) & 255); row[x * 4 + 1] = UInt8((y * 5 + index * 4) & 255); row[x * 4 + 2] = UInt8(index * 13 & 255); row[x * 4 + 3] = 255 }
    }
    CVPixelBufferUnlockBaseAddress(b, [])
  }
  return b
}

func makeVideoFrame(_ index: Int, pts: UInt64, width: Int = 160, height: Int = 90) -> CMSampleBuffer {
  makeVideoSB(makePixelBuffer(width: width, height: height, index: index), pts: ns(pts))
}

/// PCM sample buffer: Float32 interleaved/planar or Int16 interleaved. `value(channel, frame)` gives each sample in -1...1.
func makeAudioSB(frames: Int, rate: Int, channels: Int, planar: Bool = false, int16: Bool = false, pts: UInt64, value: (Int, Int) -> Float = { _, i in 0.25 * sinf(Float(i) * 0.1) }) -> CMSampleBuffer {
  let bytes = int16 ? 2 : 4
  var flags: AudioFormatFlags = int16 ? (kAudioFormatFlagIsSignedInteger | kAudioFormatFlagIsPacked) : (kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked)
  if planar { flags |= kAudioFormatFlagIsNonInterleaved }
  let perFrame = planar ? bytes : bytes * channels
  var asbd = AudioStreamBasicDescription(mSampleRate: Float64(rate), mFormatID: kAudioFormatLinearPCM, mFormatFlags: flags, mBytesPerPacket: UInt32(perFrame),
                                         mFramesPerPacket: 1, mBytesPerFrame: UInt32(perFrame), mChannelsPerFrame: UInt32(channels), mBitsPerChannel: UInt32(bytes * 8), mReserved: 0)
  var fd: CMAudioFormatDescription?
  CMAudioFormatDescriptionCreate(allocator: nil, asbd: &asbd, layoutSize: 0, layout: nil, magicCookieSize: 0, magicCookie: nil, extensions: nil, formatDescriptionOut: &fd)
  var data = Data()
  func put(_ v: Float) {
    if int16 { var s = Int16(max(-1, min(1, v)) * 32767); withUnsafeBytes(of: &s) { data.append(contentsOf: $0) } }
    else { var f = v; withUnsafeBytes(of: &f) { data.append(contentsOf: $0) } }
  }
  if planar { for c in 0..<channels { for i in 0..<frames { put(value(c, i)) } } }
  else { for i in 0..<frames { for c in 0..<channels { put(value(c, i)) } } }
  var block: CMBlockBuffer?
  precondition(CMBlockBufferCreateWithMemoryBlock(allocator: nil, memoryBlock: nil, blockLength: data.count, blockAllocator: nil, customBlockSource: nil, offsetToData: 0, dataLength: data.count, flags: 0, blockBufferOut: &block) == noErr)
  _ = data.withUnsafeBytes { CMBlockBufferReplaceDataBytes(with: $0.baseAddress!, blockBuffer: block!, offsetIntoDestination: 0, dataLength: data.count) }
  var sb: CMSampleBuffer?
  let st = CMAudioSampleBufferCreateReadyWithPacketDescriptions(allocator: nil, dataBuffer: block!, formatDescription: fd!, sampleCount: frames, presentationTimeStamp: ns(pts), packetDescriptions: nil, sampleBufferOut: &sb)
  precondition(st == noErr && sb != nil, "audio sample buffer \(st)")
  return sb!
}

func readManifest(_ rec: URL) throws -> RecordManifest { try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json"))) }

final class AtomicNs: @unchecked Sendable {
  private let l = NSLock(); private var v: UInt64
  init(_ v: UInt64) { self.v = v }
  var value: UInt64 { get { l.lock(); defer { l.unlock() }; return v } set { l.lock(); v = newValue; l.unlock() } }
}

/// Runs `body(i)` at i * intervalNs after now (absolute deadlines, so the pacing does not drift), until `stop` says so.
func paced(count: Int, intervalNs: UInt64, stop: () -> Bool = { false }, _ body: (Int, UInt64) -> Void) {
  let b = hostNowNs()
  for i in 0..<count where !stop() {
    let due = b + UInt64(i) * intervalNs
    let n = hostNowNs()
    if due > n { usleep(UInt32((due - n) / 1000)) }
    body(i, due)
  }
}
