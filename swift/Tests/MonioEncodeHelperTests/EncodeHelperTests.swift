import Foundation
import XCTest

@testable import MonioEncodeHelper

final class EncodeHelperTests: XCTestCase {
  private func send(_ router: EncodeRouter, _ payload: [String: Any]) -> [String: Any] {
    let data = try! JSONSerialization.data(withJSONObject: payload)
    let reply = router.route(line: data)
    return (try? JSONSerialization.jsonObject(with: reply)) as? [String: Any] ?? [:]
  }

  private func decodePackets(_ router: EncodeRouter, _ payload: [String: Any]) throws -> (id: Int64, packets: [EncodedPacket]) {
    struct PacketsOut: Decodable {
      let id: Int64
      let packets: [EncodedPacket]
    }
    let data = try JSONSerialization.data(withJSONObject: payload)
    let reply = router.route(line: data)
    let out = try JSONDecoder().decode(PacketsOut.self, from: reply)
    return (out.id, out.packets)
  }

  func testRealVideoToolboxH264AnnexBSpsPpsIdrAndForcedKeyframe() throws {
    let encoder = VideoToolboxH264Encoder()
    try encoder.start(config: EncoderConfig(width: 320, height: 180, fps: 30, bitrateKbps: 1000, keyframeInterval: 60))
    defer {
      if encoder.isRunning {
        try? encoder.stop()
      }
    }

    // Frame 0: must be an IDR keyframe carrying SPS (7), PPS (8), and IDR (5).
    let firstBatch = try encoder.encodeSynthetic(count: 1)
    XCTAssertEqual(firstBatch.count, 1)
    let p0 = firstBatch[0]
    XCTAssertEqual(p0.seq, 0)
    XCTAssertEqual(p0.codec, "h264")
    XCTAssertEqual(p0.track, "video")
    XCTAssertTrue(p0.keyframe)
    XCTAssertTrue(p0.nalTypes.contains(7), "expected SPS (7), got \(p0.nalTypes)")
    XCTAssertTrue(p0.nalTypes.contains(8), "expected PPS (8), got \(p0.nalTypes)")
    XCTAssertTrue(p0.nalTypes.contains(5), "expected IDR slice (5), got \(p0.nalTypes)")

    let b0 = try XCTUnwrap(Data(base64Encoded: p0.dataB64))
    XCTAssertEqual(Array(b0.prefix(4)), [0x00, 0x00, 0x00, 0x01], "must begin with Annex-B 4-byte start code")
    XCTAssertEqual(VideoToolboxH264Encoder.parseAnnexBNALTypes(b0), p0.nalTypes)

    // Subsequent frames (1, 2): must be non-IDR P-slices (NAL type 1).
    let nextBatch = try encoder.encodeSynthetic(count: 2)
    XCTAssertEqual(nextBatch.count, 2)
    for (offset, pkt) in nextBatch.enumerated() {
      XCTAssertEqual(pkt.seq, UInt64(offset + 1))
      XCTAssertFalse(pkt.keyframe, "frame \(pkt.seq) should be non-IDR")
      XCTAssertTrue(pkt.nalTypes.contains(1), "expected non-IDR slice (1), got \(pkt.nalTypes)")
      XCTAssertFalse(pkt.nalTypes.contains(5), "did not expect IDR on frame \(pkt.seq)")
      let raw = try XCTUnwrap(Data(base64Encoded: pkt.dataB64))
      XCTAssertEqual(Array(raw.prefix(4)), [0x00, 0x00, 0x00, 0x01])
      XCTAssertEqual(VideoToolboxH264Encoder.parseAnnexBNALTypes(raw), pkt.nalTypes)
    }

    // Request keyframe mid-stream: next frame must be IDR with SPS/PPS/IDR.
    try encoder.requestKeyframe()
    let forcedBatch = try encoder.encodeSynthetic(count: 1)
    XCTAssertEqual(forcedBatch.count, 1)
    let pForced = forcedBatch[0]
    XCTAssertEqual(pForced.seq, 3)
    XCTAssertTrue(pForced.keyframe)
    XCTAssertTrue(pForced.nalTypes.contains(7), "forced keyframe must emit SPS (7)")
    XCTAssertTrue(pForced.nalTypes.contains(8), "forced keyframe must emit PPS (8)")
    XCTAssertTrue(pForced.nalTypes.contains(5), "forced keyframe must emit IDR (5)")

    // Frame after forced keyframe returns to non-IDR.
    let afterForced = try encoder.encodeSynthetic(count: 1)
    XCTAssertEqual(afterForced.count, 1)
    XCTAssertFalse(afterForced[0].keyframe)
    XCTAssertTrue(afterForced[0].nalTypes.contains(1))

    // Timestamps strictly increase across frames.
    let ptsValues = ([p0] + nextBatch + forcedBatch + afterForced).compactMap { UInt64($0.ptsNs) }
    XCTAssertEqual(ptsValues.count, 5)
    for i in 1..<ptsValues.count {
      XCTAssertGreaterThan(ptsValues[i], ptsValues[i - 1])
    }

    try encoder.stop()
    XCTAssertFalse(encoder.isRunning)
  }

  func testEncodeRouterLifecycleAndInvalidStateRefusals() throws {
    let encoder = VideoToolboxH264Encoder()
    let router = EncodeRouter(encoder: encoder)

    // 1. capabilities (available before start)
    let caps = send(router, ["id": 1, "cmd": "capabilities"])
    XCTAssertEqual(caps["id"] as? Int, 1)
    XCTAssertEqual(caps["codecs"] as? [String], ["h264"])
    XCTAssertEqual(caps["audioCodecs"] as? [String], ["opus", "aac"])
    XCTAssertEqual(caps["hardware"] as? Bool, true)
    XCTAssertEqual(caps["maxWidth"] as? Int, 7680)
    XCTAssertEqual(caps["maxHeight"] as? Int, 4320)
    XCTAssertEqual(caps["maxFps"] as? Int, 120)

    // Invalid state before start
    for cmd in ["encode_synthetic", "keyframe", "stop"] {
      let err = send(router, ["id": 2, "cmd": cmd])
      XCTAssertEqual(err["error"] as? String, "conflict", "cmd \(cmd) before start")
      XCTAssertEqual(err["reason"] as? String, "wrongState", "cmd \(cmd) before start")
    }

    // 2. start
    let started = send(router, [
      "id": 3,
      "cmd": "start",
      "width": 320,
      "height": 180,
      "fps": 30,
      "bitrateKbps": 1200,
      "keyframeInterval": 60,
    ])
    XCTAssertEqual(started["id"] as? Int, 3)
    XCTAssertEqual(started["started"] as? Bool, true)
    XCTAssertEqual(started["width"] as? Int, 320)
    XCTAssertEqual(started["height"] as? Int, 180)
    XCTAssertEqual(started["fps"] as? Int, 30)

    // Duplicate start refused
    let dupStart = send(router, [
      "id": 4,
      "cmd": "start",
      "width": 320,
      "height": 180,
      "fps": 30,
      "bitrateKbps": 1200,
      "keyframeInterval": 60,
    ])
    XCTAssertEqual(dupStart["error"] as? String, "conflict")
    XCTAssertEqual(dupStart["reason"] as? String, "wrongState")

    // 3. encode_synthetic (default count = 1, then batch = 2)
    let (id5, batch1) = try decodePackets(router, ["id": 5, "cmd": "encode_synthetic"])
    XCTAssertEqual(id5, 5)
    XCTAssertEqual(batch1.count, 1)
    XCTAssertTrue(batch1[0].keyframe)
    XCTAssertTrue(batch1[0].nalTypes.contains(7))
    XCTAssertTrue(batch1[0].nalTypes.contains(8))
    XCTAssertTrue(batch1[0].nalTypes.contains(5))

    let (id6, batch2) = try decodePackets(router, ["id": 6, "cmd": "encode_synthetic", "count": 2])
    XCTAssertEqual(id6, 6)
    XCTAssertEqual(batch2.count, 2)
    XCTAssertFalse(batch2[0].keyframe)
    XCTAssertFalse(batch2[1].keyframe)

    // 4. keyframe
    let kf = send(router, ["id": 7, "cmd": "keyframe"])
    XCTAssertEqual(kf["id"] as? Int, 7)
    XCTAssertEqual(kf["forcedKeyframe"] as? Bool, true)

    // 5. encode_synthetic after forced keyframe
    let (id8, batch3) = try decodePackets(router, ["id": 8, "cmd": "encode_synthetic", "count": 1])
    XCTAssertEqual(id8, 8)
    XCTAssertEqual(batch3.count, 1)
    XCTAssertTrue(batch3[0].keyframe)
    XCTAssertTrue(batch3[0].nalTypes.contains(7))
    XCTAssertTrue(batch3[0].nalTypes.contains(8))
    XCTAssertTrue(batch3[0].nalTypes.contains(5))

    // 6. stop
    let stopped = send(router, ["id": 9, "cmd": "stop"])
    XCTAssertEqual(stopped["id"] as? Int, 9)
    XCTAssertEqual(stopped["stopped"] as? Bool, true)

    // Invalid state after stop
    for cmd in ["encode_synthetic", "keyframe", "stop"] {
      let err = send(router, ["id": 10, "cmd": cmd])
      XCTAssertEqual(err["error"] as? String, "conflict", "cmd \(cmd) after stop")
      XCTAssertEqual(err["reason"] as? String, "wrongState", "cmd \(cmd) after stop")
    }
  }

  func testBadParamsAndProtocolErrorsAreRefused() {
    let encoder = VideoToolboxH264Encoder()
    var emitted: [[String: Any]] = []
    let router = EncodeRouter(encoder: encoder) { data in
      if let obj = (try? JSONSerialization.jsonObject(with: data)) as? [String: Any] {
        emitted.append(obj)
      }
    }

    // Bad start params
    let badStarts: [[String: Any]] = [
      ["id": 1, "cmd": "start", "width": 0, "height": 180, "fps": 30],
      ["id": 2, "cmd": "start", "width": 321, "height": 180, "fps": 30],
      ["id": 3, "cmd": "start", "width": 320, "height": 9000, "fps": 30],
      ["id": 4, "cmd": "start", "width": 320, "height": 180, "fps": 0],
      ["id": 5, "cmd": "start", "width": true, "height": 180, "fps": 30],
      ["id": 6, "cmd": "start", "width": 320, "height": 180, "fps": 30, "bitrateKbps": 0],
      ["id": 7, "cmd": "start", "width": 320, "height": 180, "fps": 30, "keyframeInterval": 0],
      ["id": 8, "cmd": "start", "width": 320, "height": 180, "fps": 30, "audioCodec": "mp3"],
      ["id": 9, "cmd": "start", "width": 320, "height": 180, "fps": 30, "audioCodec": 123],
      ["id": 14, "cmd": "start", "width": 320, "height": 180, "fps": 30, "audioCodec": ""],
    ]
    for req in badStarts {
      let resp = send(router, req)
      XCTAssertEqual(resp["error"] as? String, "badRequest", "\(req)")
      XCTAssertEqual(resp["reason"] as? String, "badParams", "\(req)")
    }

    // Start properly with explicit null audioCodec then check bad encode_synthetic count
    XCTAssertEqual(
      send(router, ["id": 10, "cmd": "start", "width": 160, "height": 90, "fps": 30, "audioCodec": NSNull()])["started"] as? Bool,
      true
    )
    for badCount in [0, -1, 31, true] as [Any] {
      let resp = send(router, ["id": 11, "cmd": "encode_synthetic", "count": badCount])
      XCTAssertEqual(resp["error"] as? String, "badRequest")
      XCTAssertEqual(resp["reason"] as? String, "badParams")
    }
    XCTAssertEqual(send(router, ["id": 12, "cmd": "stop"])["stopped"] as? Bool, true)

    // Unknown command and garbage JSON
    let unknown = send(router, ["id": 13, "cmd": "bogus"])
    XCTAssertEqual(unknown["error"] as? String, "unsupported")

    let garbage = (try? JSONSerialization.jsonObject(with: router.route(line: Data("bad".utf8)))) as? [String: Any]
    XCTAssertEqual(garbage?["error"] as? String, "badRequest")
    XCTAssertEqual(garbage?["reason"] as? String, "badParams")

    router.lineTooLong()
    XCTAssertEqual(emitted.last?["error"] as? String, "badRequest")
    XCTAssertEqual(emitted.last?["reason"] as? String, "lineTooLong")
  }

  func testEncodeLiveRoutingAndWindowIdParsing() throws {
    final class FakeLiveBackend: VideoEncoderBackend {
      var isRunning = false
      var startedConfig: EncoderConfig?
      func capabilities() -> EncoderCapabilities {
        EncoderCapabilities(codecs: ["h264"], hardware: true, maxWidth: 3840, maxHeight: 2160, maxFps: 60)
      }
      func start(config: EncoderConfig) throws {
        isRunning = true
        startedConfig = config
      }
      func encodeSynthetic(count: Int) throws -> [EncodedPacket] { [] }
      func encodeLive(count: Int) throws -> [EncodedPacket] {
        (0..<count).map { i in
          EncodedPacket(
            seq: UInt64(i),
            ptsNs: "\(i * 33_333_333)",
            dtsNs: "\(i * 33_333_333)",
            keyframe: i == 0,
            codec: "h264",
            nalTypes: i == 0 ? [7, 8, 5] : [1],
            dataB64: Data([0, 0, 0, 1, 0x65]).base64EncodedString()
          )
        }
      }
      func requestKeyframe() throws {}
      func stop() throws { isRunning = false }
    }

    let backend = FakeLiveBackend()
    let router = EncodeRouter(encoder: backend)

    let beforeStart = send(router, ["id": 1, "cmd": "encode_live", "count": 1])
    XCTAssertEqual(beforeStart["error"] as? String, "conflict")
    XCTAssertEqual(beforeStart["reason"] as? String, "wrongState")

    let badWin = send(router, ["id": 2, "cmd": "start", "width": 320, "height": 180, "fps": 30, "windowId": 0])
    XCTAssertEqual(badWin["error"] as? String, "badRequest")
    XCTAssertEqual(badWin["reason"] as? String, "badParams")

    let started = send(router, ["id": 3, "cmd": "start", "width": 640, "height": 360, "fps": 30, "windowId": 742])
    XCTAssertEqual(started["started"] as? Bool, true)
    XCTAssertEqual(backend.startedConfig?.windowId, 742)

    let (id4, pkts) = try decodePackets(router, ["id": 4, "cmd": "encode_live", "count": 2])
    XCTAssertEqual(id4, 4)
    XCTAssertEqual(pkts.count, 2)
    XCTAssertTrue(pkts[0].keyframe)

    XCTAssertEqual(send(router, ["id": 5, "cmd": "stop"])["stopped"] as? Bool, true)
  }

  func testRealAudioToolboxOpusAndAacEncoding() throws {
    for codec in ["opus", "aac"] {
      let encoder = VideoToolboxH264Encoder()
      let router = EncodeRouter(encoder: encoder)

      let started = send(router, [
        "id": 1,
        "cmd": "start",
        "width": 320,
        "height": 180,
        "fps": 30,
        "bitrateKbps": 1000,
        "keyframeInterval": 60,
        "audioCodec": codec,
      ])
      XCTAssertEqual(started["started"] as? Bool, true, "failed to start with audioCodec=\(codec)")

      let (replyId, packets) = try decodePackets(router, ["id": 2, "cmd": "encode_synthetic", "count": 3])
      XCTAssertEqual(replyId, 2)

      let videoPackets = packets.filter { $0.track == "video" }
      let audioPackets = packets.filter { $0.track == "audio" }

      XCTAssertEqual(videoPackets.count, 3, "expected 3 H.264 video packets for \(codec)")
      XCTAssertGreaterThanOrEqual(audioPackets.count, 3, "expected >=3 compressed \(codec) packets for 3 frames at 30fps")

      XCTAssertEqual(videoPackets[0].codec, "h264")
      XCTAssertTrue(videoPackets[0].keyframe)
      XCTAssertTrue(videoPackets[0].nalTypes.contains(5))

      for (idx, pkt) in packets.enumerated() {
        XCTAssertEqual(pkt.seq, UInt64(idx), "seq must be monotonic across video+audio for \(codec)")
      }

      var prevAudioPts: UInt64?
      for ap in audioPackets {
        XCTAssertEqual(ap.track, "audio")
        XCTAssertEqual(ap.codec, codec)
        XCTAssertTrue(ap.keyframe)
        XCTAssertTrue(ap.nalTypes.isEmpty)
        let bytes = try XCTUnwrap(Data(base64Encoded: ap.dataB64))
        XCTAssertFalse(bytes.isEmpty, "compressed \(codec) packet must be non-empty")
        let pts = try XCTUnwrap(UInt64(ap.ptsNs))
        if let prev = prevAudioPts {
          XCTAssertGreaterThan(pts, prev, "audio ptsNs must strictly increase for \(codec)")
        }
        prevAudioPts = pts
      }

      XCTAssertEqual(send(router, ["id": 3, "cmd": "stop"])["stopped"] as? Bool, true)
    }
  }
}
