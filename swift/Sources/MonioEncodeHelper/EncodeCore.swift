// monio-encode-helper core (G16): pure NDJSON protocol router for VideoToolbox H.264 + AudioToolbox Opus/AAC encoding.
// Line JSON over stdio, matched by "id":
//   {"id": 1, "cmd": "capabilities"}
//     -> {"id": 1, "codecs": ["h264"], "audioCodecs": ["opus", "aac"], "hardware": true, "maxWidth": 7680, "maxHeight": 4320, "maxFps": 120}
//   {"id": 2, "cmd": "start", "width": 320, "height": 180, "fps": 30, "bitrateKbps": 1000, "keyframeInterval": 60}
//     -> {"id": 2, "started": true, "width": 320, "height": 180, "fps": 30}
//   {"id": 3, "cmd": "encode_synthetic", "count": 1}
//     -> {"id": 3, "packets": [{"seq": 0, "ptsNs": "0", "dtsNs": "0", "keyframe": true, "codec": "h264", "track": "video", "nalTypes": [7, 8, 5], "dataB64": "..."}]}
//   {"id": 4, "cmd": "keyframe"}
//     -> {"id": 4, "forcedKeyframe": true}
//   {"id": 5, "cmd": "stop"}
//     -> {"id": 5, "stopped": true}
import Foundation

struct HelperError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = nil
}

struct EncoderCapabilities: Codable, Equatable {
  let codecs: [String]
  let audioCodecs: [String]
  let hardware: Bool
  let maxWidth: Int
  let maxHeight: Int
  let maxFps: Int

  init(
    codecs: [String],
    audioCodecs: [String] = [],
    hardware: Bool,
    maxWidth: Int,
    maxHeight: Int,
    maxFps: Int
  ) {
    self.codecs = codecs
    self.audioCodecs = audioCodecs
    self.hardware = hardware
    self.maxWidth = maxWidth
    self.maxHeight = maxHeight
    self.maxFps = maxFps
  }
}

struct EncoderConfig: Equatable {
  let width: Int
  let height: Int
  let fps: Int
  let bitrateKbps: Int
  let keyframeInterval: Int
  let windowId: UInt32?
  let audioCodec: String?

  init(
    width: Int,
    height: Int,
    fps: Int,
    bitrateKbps: Int,
    keyframeInterval: Int,
    windowId: UInt32? = nil,
    audioCodec: String? = nil
  ) {
    self.width = width
    self.height = height
    self.fps = fps
    self.bitrateKbps = bitrateKbps
    self.keyframeInterval = keyframeInterval
    self.windowId = windowId
    self.audioCodec = audioCodec
  }
}

struct EncodedPacket: Codable, Equatable {
  let seq: UInt64
  let ptsNs: String
  let dtsNs: String
  let keyframe: Bool
  let codec: String
  let track: String?
  let nalTypes: [Int]
  let dataB64: String

  init(
    seq: UInt64,
    ptsNs: String,
    dtsNs: String,
    keyframe: Bool,
    codec: String,
    track: String? = nil,
    nalTypes: [Int],
    dataB64: String
  ) {
    self.seq = seq
    self.ptsNs = ptsNs
    self.dtsNs = dtsNs
    self.keyframe = keyframe
    self.codec = codec
    self.track = track
    self.nalTypes = nalTypes
    self.dataB64 = dataB64
  }
}

enum EncodeLimits {
  static let minDimension = 16
  static let maxWidth = 7680
  static let maxHeight = 4320
  static let maxFps = 120
  static let defaultBitrateKbps = 2000
  static let maxBitrateKbps = 500_000
  static let maxKeyframeInterval = 3600
  static let maxSyntheticBatch = 30
}

protocol VideoEncoderBackend: AnyObject {
  var isRunning: Bool { get }
  func capabilities() -> EncoderCapabilities
  func start(config: EncoderConfig) throws
  func encodeSynthetic(count: Int) throws -> [EncodedPacket]
  func encodeLive(count: Int) throws -> [EncodedPacket]
  func requestKeyframe() throws
  func stop() throws
}

private struct CapabilitiesResponse: Codable {
  let id: Int64
  let codecs: [String]
  let audioCodecs: [String]
  let hardware: Bool
  let maxWidth: Int
  let maxHeight: Int
  let maxFps: Int
}

private struct StartResponse: Codable {
  let id: Int64
  let started: Bool
  let width: Int
  let height: Int
  let fps: Int
}

private struct EncodePacketsResponse: Codable {
  let id: Int64
  let packets: [EncodedPacket]
}

private struct KeyframeResponse: Codable {
  let id: Int64
  let forcedKeyframe: Bool
}

private struct StopResponse: Codable {
  let id: Int64
  let stopped: Bool
}

private struct EncodeErrorResponse: Codable {
  let id: Int64?
  let error: String
  let reason: String?
  let msg: String
}

final class EncodeRouter {
  private let encoder: VideoEncoderBackend
  private let send: (Data) -> Void
  private let jsonEncoder: JSONEncoder

  init(encoder: VideoEncoderBackend, send: @escaping (Data) -> Void = { _ in }) {
    self.encoder = encoder
    self.send = send
    let je = JSONEncoder()
    je.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    self.jsonEncoder = je
  }

  func lineTooLong() {
    emit(encodeError(id: nil, code: "badRequest", reason: "lineTooLong", msg: "line too long"))
  }

  func handle(line: Data) {
    emit(route(line: line))
  }

  func route(line: Data) -> Data {
    guard let obj = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "not a JSON object")
    }
    guard let id = parseInt64(obj["id"]), id >= 0 else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "missing or invalid id")
    }
    guard let cmd = obj["cmd"] as? String else {
      return encodeError(id: id, code: "badRequest", reason: "badParams", msg: "missing cmd")
    }

    do {
      switch cmd {
      case "capabilities":
        let caps = encoder.capabilities()
        return encode(
          CapabilitiesResponse(
            id: id,
            codecs: caps.codecs,
            audioCodecs: caps.audioCodecs,
            hardware: caps.hardware,
            maxWidth: caps.maxWidth,
            maxHeight: caps.maxHeight,
            maxFps: caps.maxFps
          )
        )
      case "start":
        guard !encoder.isRunning else {
          throw HelperError(code: "conflict", msg: "encoder is already started", reason: "wrongState")
        }
        let config = try parseStartConfig(obj)
        try encoder.start(config: config)
        return encode(StartResponse(id: id, started: true, width: config.width, height: config.height, fps: config.fps))
      case "encode_synthetic":
        guard encoder.isRunning else {
          throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
        }
        let count = try parseCount(obj["count"])
        let packets = try encoder.encodeSynthetic(count: count)
        return encode(EncodePacketsResponse(id: id, packets: packets))
      case "encode_live":
        guard encoder.isRunning else {
          throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
        }
        let count = try parseCount(obj["count"])
        let packets = try encoder.encodeLive(count: count)
        return encode(EncodePacketsResponse(id: id, packets: packets))
      case "keyframe":
        guard encoder.isRunning else {
          throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
        }
        try encoder.requestKeyframe()
        return encode(KeyframeResponse(id: id, forcedKeyframe: true))
      case "stop":
        guard encoder.isRunning else {
          throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
        }
        try encoder.stop()
        return encode(StopResponse(id: id, stopped: true))
      default:
        throw HelperError(code: "unsupported", msg: "unknown command")
      }
    } catch let e as HelperError {
      return encodeError(id: id, code: e.code, reason: e.reason, msg: e.msg)
    } catch {
      return encodeError(id: id, code: "internal", reason: nil, msg: "encode operation failed")
    }
  }

  private func parseStartConfig(_ obj: [String: Any]) throws -> EncoderConfig {
    guard let width = parseInt(obj["width"]),
      width >= EncodeLimits.minDimension,
      width <= EncodeLimits.maxWidth,
      width % 2 == 0
    else {
      throw HelperError(
        code: "badRequest",
        msg: "width must be an even integer in \(EncodeLimits.minDimension)...\(EncodeLimits.maxWidth)",
        reason: "badParams"
      )
    }
    guard let height = parseInt(obj["height"]),
      height >= EncodeLimits.minDimension,
      height <= EncodeLimits.maxHeight,
      height % 2 == 0
    else {
      throw HelperError(
        code: "badRequest",
        msg: "height must be an even integer in \(EncodeLimits.minDimension)...\(EncodeLimits.maxHeight)",
        reason: "badParams"
      )
    }
    guard let fps = parseInt(obj["fps"]), fps >= 1, fps <= EncodeLimits.maxFps else {
      throw HelperError(
        code: "badRequest",
        msg: "fps must be an integer in 1...\(EncodeLimits.maxFps)",
        reason: "badParams"
      )
    }
    let bitrateKbps: Int
    if let rawBitrate = obj["bitrateKbps"], !(rawBitrate is NSNull) {
      guard let parsed = parseInt(rawBitrate), parsed >= 1, parsed <= EncodeLimits.maxBitrateKbps else {
        throw HelperError(
          code: "badRequest",
          msg: "bitrateKbps must be an integer in 1...\(EncodeLimits.maxBitrateKbps)",
          reason: "badParams"
        )
      }
      bitrateKbps = parsed
    } else {
      bitrateKbps = EncodeLimits.defaultBitrateKbps
    }
    let keyframeInterval: Int
    if let rawInterval = obj["keyframeInterval"], !(rawInterval is NSNull) {
      guard let parsed = parseInt(rawInterval), parsed >= 1, parsed <= EncodeLimits.maxKeyframeInterval else {
        throw HelperError(
          code: "badRequest",
          msg: "keyframeInterval must be an integer in 1...\(EncodeLimits.maxKeyframeInterval)",
          reason: "badParams"
        )
      }
      keyframeInterval = parsed
    } else {
      keyframeInterval = fps * 2
    }
    let windowId: UInt32?
    if let rawWin = obj["windowId"], !(rawWin is NSNull) {
      guard let parsed = parseInt64(rawWin), parsed > 0, parsed <= Int64(UInt32.max) else {
        throw HelperError(
          code: "badRequest",
          msg: "windowId must be a positive integer",
          reason: "badParams"
        )
      }
      windowId = UInt32(parsed)
    } else {
      windowId = nil
    }
    let audioCodec: String?
    if let rawAudio = obj["audioCodec"], !(rawAudio is NSNull) {
      guard let codec = rawAudio as? String, codec == "opus" || codec == "aac" else {
        throw HelperError(
          code: "badRequest",
          msg: "audioCodec must be \"opus\" or \"aac\"",
          reason: "badParams"
        )
      }
      audioCodec = codec
    } else {
      audioCodec = nil
    }
    return EncoderConfig(
      width: width,
      height: height,
      fps: fps,
      bitrateKbps: bitrateKbps,
      keyframeInterval: keyframeInterval,
      windowId: windowId,
      audioCodec: audioCodec
    )
  }

  private func parseCount(_ raw: Any?) throws -> Int {
    guard let raw, !(raw is NSNull) else { return 1 }
    guard let count = parseInt(raw), count >= 1, count <= EncodeLimits.maxSyntheticBatch else {
      throw HelperError(
        code: "badRequest",
        msg: "count must be an integer in 1...\(EncodeLimits.maxSyntheticBatch)",
        reason: "badParams"
      )
    }
    return count
  }

  private func parseInt(_ raw: Any?) -> Int? {
    guard let n = parseInt64(raw), n >= Int64(Int.min), n <= Int64(Int.max) else { return nil }
    return Int(n)
  }

  private func parseInt64(_ raw: Any?) -> Int64? {
    guard let num = raw as? NSNumber else { return nil }
    if CFGetTypeID(num) == CFBooleanGetTypeID() { return nil }
    let d = num.doubleValue
    guard d.isFinite, d.rounded() == d, d >= Double(Int64.min), d <= Double(Int64.max) else { return nil }
    return num.int64Value
  }

  private func encode<T: Encodable>(_ value: T) -> Data {
    (try? jsonEncoder.encode(value)) ?? Data("{\"error\":\"internal\",\"msg\":\"json encode failed\"}".utf8)
  }

  private func encodeError(id: Int64?, code: String, reason: String?, msg: String) -> Data {
    encode(EncodeErrorResponse(id: id, error: code, reason: reason, msg: msg))
  }

  private func emit(_ payload: Data) {
    var line = payload
    line.append(0x0A)
    send(line)
  }
}

/// Splits stdin bytes into lines; a line over `maxLine` bytes is dropped (reported once) and the rest of it skipped.
struct LineSplitter {
  enum Item: Equatable { case line(Data), tooLong }
  let maxLine: Int
  private var buf = Data()
  private var skipping = false

  init(maxLine: Int = 64 * 1024) {
    self.maxLine = maxLine
  }

  mutating func feed(_ d: Data) -> [Item] {
    var out: [Item] = []
    for b in d {
      if b == 0x0A {
        if skipping {
          skipping = false
        } else {
          if buf.last == 0x0D { buf.removeLast() }
          if !buf.isEmpty { out.append(.line(buf)) }
        }
        buf.removeAll(keepingCapacity: true)
      } else if !skipping {
        buf.append(b)
        if buf.count > maxLine {
          out.append(.tooLong)
          buf.removeAll(keepingCapacity: true)
          skipping = true
        }
      }
    }
    return out
  }
}
