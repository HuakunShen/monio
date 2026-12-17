// Microphone track via AVAudioEngine. Refuses (never prompts) unless Microphone access is already authorized:
// the host app asks the user explicitly through `MicSource.requestAccess()`.
// Origin note: device selection follows the idea in Xross XrossAudio/MicrophoneSource.swift (AUHAL CurrentDevice).
import AVFoundation
import CoreAudio
import Foundation
import MonioMediaCore

public final class MicSource: MediaSource, @unchecked Sendable {
  public let info: TrackInfo
  private let deviceUID: String?
  private let engine = AVAudioEngine()
  private var seq: UInt64 = 0
  private var running = false

  public struct Device: Sendable { public let id: String; public let name: String }
  public static func devices() -> [Device] {
    let types: [AVCaptureDevice.DeviceType]
    if #available(macOS 14.0, *) { types = [.microphone, .external] } else { types = [.builtInMicrophone, .externalUnknown] }
    return AVCaptureDevice.DiscoverySession(deviceTypes: types, mediaType: .audio, position: .unspecified)
      .devices.map { Device(id: $0.uniqueID, name: $0.localizedName) }
  }
  public static var authorization: AVAuthorizationStatus { AVCaptureDevice.authorizationStatus(for: .audio) }
  public static func requestAccess() async -> Bool { await AVCaptureDevice.requestAccess(for: .audio) }

  /// `deviceUID` nil = system default input.
  public init(deviceUID: String? = nil, label: String = "Microphone") {
    self.deviceUID = deviceUID
    info = TrackInfo(id: "mic:" + (deviceUID ?? "default"), kind: .audio, label: label, sampleRate: 48000, channels: 2)
  }

  public func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws {
    guard Self.authorization == .authorized else { throw MediaError.permissionDenied("microphone") }
    if let uid = deviceUID { try selectDevice(uid) }
    let input = engine.inputNode
    let inFmt = input.outputFormat(forBus: 0)
    guard inFmt.sampleRate > 0 else { throw MediaError.deviceUnavailable("no input format") }
    guard let out = AVAudioFormat(commonFormat: .pcmFormatFloat32, sampleRate: 48000, channels: 2, interleaved: true),
          let conv = AVAudioConverter(from: inFmt, to: out) else { throw MediaError.notSupported("format conversion") }
    input.installTap(onBus: 0, bufferSize: 1024, format: inFmt) { [weak self] buf, when in
      guard let self else { return }
      let ratio = 48000 / inFmt.sampleRate
      let cap = AVAudioFrameCount(Double(buf.frameLength) * ratio) + 16
      guard let ob = AVAudioPCMBuffer(pcmFormat: out, frameCapacity: cap) else { return }
      var fed = false
      var err: NSError?
      conv.convert(to: ob, error: &err) { _, st in
        if fed { st.pointee = .noDataNow; return nil }
        fed = true; st.pointee = .haveData; return buf
      }
      guard err == nil, ob.frameLength > 0, let p = ob.floatChannelData?[0] else { return }
      let n = Int(ob.frameLength)
      let data = Data(bytes: p, count: n * 2 * 4)
      // AVAudioTime.hostTime is mach absolute time; DispatchTime.uptimeNanoseconds is the same timebase family.
      let pts = when.isHostTimeValid ? AVAudioTime.seconds(forHostTime: when.hostTime) : Double(MediaClock.nowNs()) / 1e9
      self.seq += 1
      audio(AudioChunk(seq: self.seq, ptsNs: UInt64(pts * 1e9), sampleRate: 48000, channels: 2, frames: n, data: data))
    }
    engine.prepare()
    try engine.start()
    running = true
  }

  public func stop() {
    guard running else { return }
    engine.inputNode.removeTap(onBus: 0); engine.stop(); running = false
  }

  /// Point the engine's input unit at a specific device; an unknown UID is an error, never a silent fallback.
  private func selectDevice(_ uid: String) throws {
    var cf = uid as CFString
    var dev = AudioDeviceID(0)
    var addr = AudioObjectPropertyAddress(mSelector: kAudioHardwarePropertyTranslateUIDToDevice,
                                          mScope: kAudioObjectPropertyScopeGlobal, mElement: kAudioObjectPropertyElementMain)
    var size = UInt32(MemoryLayout<AudioDeviceID>.size)
    let st = withUnsafeMutablePointer(to: &cf) { qp in
      AudioObjectGetPropertyData(AudioObjectID(kAudioObjectSystemObject), &addr, UInt32(MemoryLayout<CFString>.size), qp, &size, &dev)
    }
    guard st == noErr, dev != 0, let unit = engine.inputNode.audioUnit else { throw MediaError.deviceUnavailable(uid) }
    var d = dev
    let s2 = AudioUnitSetProperty(unit, kAudioOutputUnitProperty_CurrentDevice, kAudioUnitScope_Global, 0, &d, UInt32(MemoryLayout<AudioDeviceID>.size))
    guard s2 == noErr else { throw MediaError.deviceUnavailable(uid) }
  }
}
