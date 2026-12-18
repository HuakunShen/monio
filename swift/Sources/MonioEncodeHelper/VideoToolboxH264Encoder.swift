// Real macOS VideoToolbox H.264 encoder (G16) emitting Annex-B (00 00 00 01) NAL units.
// Encodes synthetic or caller-provided BGRA CVPixelBuffers; requires no OS permissions.
import CoreFoundation
import CoreMedia
import CoreVideo
import Foundation
import VideoToolbox

final class VideoToolboxH264Encoder: VideoEncoderBackend {
  private let apiLock = NSLock()
  private let outputLock = NSLock()

  private var session: VTCompressionSession?
  private var activeConfig: EncoderConfig?
  private var frameIndex: Int64 = 0
  private var nextSeq: UInt64 = 0
  private var forceNextKeyframe = false

  private var collectedPackets: [EncodedPacket] = []
  private var callbackError: HelperError?

  var isRunning: Bool {
    apiLock.lock()
    defer { apiLock.unlock() }
    return session != nil
  }

  deinit {
    apiLock.lock()
    let s = session
    session = nil
    activeConfig = nil
    apiLock.unlock()
    if let s {
      VTCompressionSessionCompleteFrames(s, untilPresentationTimeStamp: .invalid)
      VTCompressionSessionInvalidate(s)
    }
  }

  func capabilities() -> EncoderCapabilities {
    EncoderCapabilities(
      codecs: ["h264"],
      hardware: true,
      maxWidth: EncodeLimits.maxWidth,
      maxHeight: EncodeLimits.maxHeight,
      maxFps: EncodeLimits.maxFps
    )
  }

  func start(config: EncoderConfig) throws {
    apiLock.lock()
    defer { apiLock.unlock() }

    guard session == nil else {
      throw HelperError(code: "conflict", msg: "encoder is already started", reason: "wrongState")
    }

    let encoderSpec: [CFString: Any] = [
      kVTVideoEncoderSpecification_EnableHardwareAcceleratedVideoEncoder: true
    ]
    let imageBufferAttrs: [CFString: Any] = [
      kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
      kCVPixelBufferWidthKey: config.width,
      kCVPixelBufferHeightKey: config.height,
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
    ]

    var created: VTCompressionSession?
    let createStatus = VTCompressionSessionCreate(
      allocator: nil,
      width: Int32(config.width),
      height: Int32(config.height),
      codecType: kCMVideoCodecType_H264,
      encoderSpecification: encoderSpec as CFDictionary,
      imageBufferAttributes: imageBufferAttrs as CFDictionary,
      compressedDataAllocator: nil,
      outputCallback: Self.compressionOutputCallback,
      refcon: Unmanaged.passUnretained(self).toOpaque(),
      compressionSessionOut: &created
    )
    guard createStatus == noErr, let vtSession = created else {
      throw HelperError(code: "internal", msg: "VTCompressionSessionCreate failed (\(createStatus))")
    }

    do {
      try setProperty(vtSession, key: kVTCompressionPropertyKey_RealTime, value: kCFBooleanTrue)
      try setProperty(vtSession, key: kVTCompressionPropertyKey_AllowFrameReordering, value: kCFBooleanFalse)
      let bitsPerSecond = Int64(config.bitrateKbps) * 1000
      try setProperty(vtSession, key: kVTCompressionPropertyKey_AverageBitRate, value: NSNumber(value: bitsPerSecond))
      try setProperty(vtSession, key: kVTCompressionPropertyKey_ExpectedFrameRate, value: NSNumber(value: config.fps))
      try setProperty(
        vtSession,
        key: kVTCompressionPropertyKey_MaxKeyFrameInterval,
        value: NSNumber(value: config.keyframeInterval)
      )
      try setProperty(vtSession, key: kVTCompressionPropertyKey_ProfileLevel, value: kVTProfileLevel_H264_High_AutoLevel)

      let prepStatus = VTCompressionSessionPrepareToEncodeFrames(vtSession)
      guard prepStatus == noErr else {
        throw HelperError(code: "internal", msg: "VTCompressionSessionPrepareToEncodeFrames failed (\(prepStatus))")
      }
    } catch {
      VTCompressionSessionInvalidate(vtSession)
      throw error
    }

    session = vtSession
    activeConfig = config
    frameIndex = 0
    nextSeq = 0
    forceNextKeyframe = false
  }

  func requestKeyframe() throws {
    apiLock.lock()
    defer { apiLock.unlock() }
    guard session != nil else {
      throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
    }
    forceNextKeyframe = true
  }

  func encodeSynthetic(count: Int) throws -> [EncodedPacket] {
    guard count >= 1, count <= EncodeLimits.maxSyntheticBatch else {
      throw HelperError(
        code: "badRequest",
        msg: "count must be an integer in 1...\(EncodeLimits.maxSyntheticBatch)",
        reason: "badParams"
      )
    }

    apiLock.lock()
    defer { apiLock.unlock() }

    guard let vtSession = session, let config = activeConfig else {
      throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
    }

    var allPackets: [EncodedPacket] = []
    allPackets.reserveCapacity(count)

    for _ in 0..<count {
      let currentIndex = frameIndex
      guard let pb = Self.makeSyntheticBGRA(width: config.width, height: config.height, frameIndex: Int(currentIndex)) else {
        throw HelperError(code: "internal", msg: "failed to allocate synthetic BGRA CVPixelBuffer")
      }
      let packet = try encodePixelBufferLocked(pb, session: vtSession, config: config)
      allPackets.append(contentsOf: packet)
    }
    return allPackets
  }

  func encode(pixelBuffer: CVPixelBuffer) throws -> [EncodedPacket] {
    apiLock.lock()
    defer { apiLock.unlock() }

    guard let vtSession = session, let config = activeConfig else {
      throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
    }
    return try encodePixelBufferLocked(pixelBuffer, session: vtSession, config: config)
  }

  func stop() throws {
    apiLock.lock()
    guard let vtSession = session else {
      apiLock.unlock()
      throw HelperError(code: "conflict", msg: "encoder is not started", reason: "wrongState")
    }
    session = nil
    activeConfig = nil
    forceNextKeyframe = false
    apiLock.unlock()

    // Flush and invalidate outside outputLock so any final callback completes cleanly without deadlock.
    VTCompressionSessionCompleteFrames(vtSession, untilPresentationTimeStamp: .invalid)
    VTCompressionSessionInvalidate(vtSession)

    outputLock.lock()
    collectedPackets.removeAll()
    callbackError = nil
    outputLock.unlock()
  }

  private func encodePixelBufferLocked(
    _ pixelBuffer: CVPixelBuffer,
    session vtSession: VTCompressionSession,
    config: EncoderConfig
  ) throws -> [EncodedPacket] {
    let pts = CMTime(value: CMTimeValue(frameIndex), timescale: CMTimeScale(config.fps))
    let duration = CMTime(value: 1, timescale: CMTimeScale(config.fps))
    frameIndex += 1

    let shouldForceKeyframe = forceNextKeyframe
    forceNextKeyframe = false
    let frameProps: CFDictionary? = shouldForceKeyframe
      ? ([kVTEncodeFrameOptionKey_ForceKeyFrame: kCFBooleanTrue] as CFDictionary)
      : nil

    outputLock.lock()
    collectedPackets.removeAll(keepingCapacity: true)
    callbackError = nil
    outputLock.unlock()

    // Never hold outputLock across VTCompressionSession calls; the callback can run synchronously on this thread.
    let encodeStatus = VTCompressionSessionEncodeFrame(
      vtSession,
      imageBuffer: pixelBuffer,
      presentationTimeStamp: pts,
      duration: duration,
      frameProperties: frameProps,
      sourceFrameRefcon: nil,
      infoFlagsOut: nil
    )
    guard encodeStatus == noErr else {
      throw HelperError(code: "internal", msg: "VTCompressionSessionEncodeFrame failed (\(encodeStatus))")
    }

    let completeStatus = VTCompressionSessionCompleteFrames(vtSession, untilPresentationTimeStamp: pts)
    guard completeStatus == noErr else {
      throw HelperError(code: "internal", msg: "VTCompressionSessionCompleteFrames failed (\(completeStatus))")
    }

    outputLock.lock()
    let err = callbackError
    let out = collectedPackets
    collectedPackets.removeAll(keepingCapacity: true)
    callbackError = nil
    outputLock.unlock()

    if let err { throw err }
    guard !out.isEmpty else {
      throw HelperError(code: "internal", msg: "VideoToolbox produced no compressed packet")
    }
    return out
  }

  private func setProperty(_ vtSession: VTCompressionSession, key: CFString, value: CFTypeRef) throws {
    let status = VTSessionSetProperty(vtSession, key: key, value: value)
    if status != noErr && status != kVTPropertyNotSupportedErr {
      throw HelperError(code: "internal", msg: "VTSessionSetProperty(\(key)) failed (\(status))")
    }
  }

  private static let compressionOutputCallback: VTCompressionOutputCallback = {
    (
      outputCallbackRefCon,
      _,
      status,
      infoFlags,
      sampleBuffer
    ) in
    guard let outputCallbackRefCon else { return }
    let encoder = Unmanaged<VideoToolboxH264Encoder>.fromOpaque(outputCallbackRefCon).takeUnretainedValue()
    encoder.handleCompressedSample(status: status, infoFlags: infoFlags, sampleBuffer: sampleBuffer)
  }

  private func handleCompressedSample(
    status: OSStatus,
    infoFlags: VTEncodeInfoFlags,
    sampleBuffer: CMSampleBuffer?
  ) {
    guard status == noErr else {
      recordCallbackError(HelperError(code: "internal", msg: "VideoToolbox encode error (\(status))"))
      return
    }
    if infoFlags.contains(.frameDropped) {
      recordCallbackError(HelperError(code: "internal", msg: "VideoToolbox dropped frame"))
      return
    }
    guard let sampleBuffer else {
      recordCallbackError(HelperError(code: "internal", msg: "VideoToolbox returned nil CMSampleBuffer"))
      return
    }

    do {
      let (annexB, nalTypes, isKeyframe) = try Self.extractAnnexB(from: sampleBuffer)
      let pts = CMSampleBufferGetPresentationTimeStamp(sampleBuffer)
      let dts = CMSampleBufferGetDecodeTimeStamp(sampleBuffer)
      let ptsNs = Self.cmTimeToNanoseconds(pts) ?? 0
      let dtsNs = Self.cmTimeToNanoseconds(dts) ?? ptsNs

      outputLock.lock()
      let seq = nextSeq
      nextSeq += 1
      collectedPackets.append(
        EncodedPacket(
          seq: seq,
          ptsNs: String(ptsNs),
          dtsNs: String(dtsNs),
          keyframe: isKeyframe,
          codec: "h264",
          nalTypes: nalTypes,
          dataB64: annexB.base64EncodedString()
        )
      )
      outputLock.unlock()
    } catch let e as HelperError {
      recordCallbackError(e)
    } catch {
      recordCallbackError(HelperError(code: "internal", msg: "failed to extract Annex-B H.264 NALUs"))
    }
  }

  private func recordCallbackError(_ err: HelperError) {
    outputLock.lock()
    if callbackError == nil { callbackError = err }
    outputLock.unlock()
  }

  static func extractAnnexB(from sampleBuffer: CMSampleBuffer) throws -> (data: Data, nalTypes: [Int], keyframe: Bool) {
    var notSync = false
    if let attachments = CMSampleBufferGetSampleAttachmentsArray(sampleBuffer, createIfNecessary: false) as? [[CFString: Any]],
      let first = attachments.first
    {
      notSync = (first[kCMSampleAttachmentKey_NotSync] as? Bool) ?? false
    }
    let isKeyframe = !notSync

    var nalHeaderLength: Int32 = 4
    var annexB = Data()
    var nalTypes: [Int] = []
    let startCode: [UInt8] = [0x00, 0x00, 0x00, 0x01]

    if let formatDesc = CMSampleBufferGetFormatDescription(sampleBuffer) {
      var paramCount = 0
      let countStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
        formatDesc,
        parameterSetIndex: 0,
        parameterSetPointerOut: nil,
        parameterSetSizeOut: nil,
        parameterSetCountOut: &paramCount,
        nalUnitHeaderLengthOut: &nalHeaderLength
      )
      if countStatus == noErr, isKeyframe {
        for idx in 0..<paramCount {
          var ptr: UnsafePointer<UInt8>?
          var size = 0
          let psStatus = CMVideoFormatDescriptionGetH264ParameterSetAtIndex(
            formatDesc,
            parameterSetIndex: idx,
            parameterSetPointerOut: &ptr,
            parameterSetSizeOut: &size,
            parameterSetCountOut: nil,
            nalUnitHeaderLengthOut: nil
          )
          if psStatus == noErr, let ptr, size > 0 {
            nalTypes.append(Int(ptr[0] & 0x1F))
            annexB.append(contentsOf: startCode)
            annexB.append(ptr, count: size)
          }
        }
      }
    }

    guard let blockBuffer = CMSampleBufferGetDataBuffer(sampleBuffer) else {
      throw HelperError(code: "internal", msg: "CMSampleBuffer has no CMBlockBuffer")
    }
    let totalLength = CMBlockBufferGetDataLength(blockBuffer)
    var avcc = [UInt8](repeating: 0, count: totalLength)
    if totalLength > 0 {
      let copyStatus = CMBlockBufferCopyDataBytes(
        blockBuffer,
        atOffset: 0,
        dataLength: totalLength,
        destination: &avcc
      )
      guard copyStatus == kCMBlockBufferNoErr else {
        throw HelperError(code: "internal", msg: "CMBlockBufferCopyDataBytes failed (\(copyStatus))")
      }
    }

    let headerLen = max(1, Int(nalHeaderLength))
    var offset = 0
    while offset + headerLen <= totalLength {
      var nalSize = 0
      for i in 0..<headerLen {
        nalSize = (nalSize << 8) | Int(avcc[offset + i])
      }
      offset += headerLen
      guard nalSize > 0, offset + nalSize <= totalLength else {
        throw HelperError(code: "internal", msg: "corrupt AVCC NALU length in compressed sample")
      }
      nalTypes.append(Int(avcc[offset] & 0x1F))
      annexB.append(contentsOf: startCode)
      annexB.append(contentsOf: avcc[offset..<(offset + nalSize)])
      offset += nalSize
    }

    return (annexB, nalTypes, isKeyframe)
  }

  static func makeSyntheticBGRA(width: Int, height: Int, frameIndex: Int) -> CVPixelBuffer? {
    var pixelBuffer: CVPixelBuffer?
    let attrs: [CFString: Any] = [
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary
    ]
    let status = CVPixelBufferCreate(
      nil,
      width,
      height,
      kCVPixelFormatType_32BGRA,
      attrs as CFDictionary,
      &pixelBuffer
    )
    guard status == kCVReturnSuccess, let pb = pixelBuffer else { return nil }

    CVPixelBufferLockBaseAddress(pb, [])
    defer { CVPixelBufferUnlockBaseAddress(pb, []) }
    guard let base = CVPixelBufferGetBaseAddress(pb) else { return nil }

    let bytesPerRow = CVPixelBufferGetBytesPerRow(pb)
    let w = max(1, width)
    let h = max(1, height)
    for y in 0..<height {
      let row = base.advanced(by: y * bytesPerRow).assumingMemoryBound(to: UInt8.self)
      for x in 0..<width {
        row[x * 4 + 0] = UInt8((x * 255 / w + frameIndex * 13) & 0xFF)
        row[x * 4 + 1] = UInt8((y * 255 / h + frameIndex * 7) & 0xFF)
        row[x * 4 + 2] = UInt8(((x + y) * 127 / (w + h) + frameIndex * 19) & 0xFF)
        row[x * 4 + 3] = 255
      }
    }
    return pb
  }

  static func cmTimeToNanoseconds(_ time: CMTime) -> UInt64? {
    guard time.isValid, time.isNumeric else { return nil }
    let converted = CMTimeConvertScale(time, timescale: 1_000_000_000, method: .roundHalfAwayFromZero)
    guard converted.isValid, converted.isNumeric, converted.value >= 0 else { return nil }
    return UInt64(converted.value)
  }

  /// Splits an Annex-B byte stream by 4-byte `00 00 00 01` start codes into NALU types (firstByte & 0x1F).
  static func parseAnnexBNALTypes(_ data: Data) -> [Int] {
    let bytes = [UInt8](data)
    var offsets: [Int] = []
    var i = 0
    while i + 4 <= bytes.count {
      if bytes[i] == 0x00 && bytes[i + 1] == 0x00 && bytes[i + 2] == 0x00 && bytes[i + 3] == 0x01 {
        offsets.append(i + 4)
        i += 4
      } else {
        i += 1
      }
    }
    return offsets.compactMap { start in
      guard start < bytes.count else { return nil }
      return Int(bytes[start] & 0x1F)
    }
  }
}
