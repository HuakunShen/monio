// Real macOS VideoToolbox H.264 encoder (G16) emitting Annex-B (00 00 00 01) NAL units.
// Encodes synthetic or caller-provided BGRA CVPixelBuffers; requires no OS permissions.
import CoreFoundation
import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import MonioCapture
import MonioConsent
import VideoToolbox

private final class LiveFrameSource: @unchecked Sendable {
  private let cond = NSCondition()
  private var stream: MonioWindowStream?
  private var latest: CVPixelBuffer?
  private var frameSeq: UInt64 = 0
  private var idleSeq: UInt64 = 0
  private var streamError: String?

  func start(windowId: UInt32, fps: Int) throws {
    let s = MonioWindowStream()
    let sem = DispatchSemaphore(value: 0)
    var startErr: Error?

    Task { [weak self] in
      guard let strong = self else { sem.signal(); return }
      do {
        try await s.start(
          windowID: windowId,
          maxFps: fps,
          onIdle: {
            strong.cond.lock()
            if strong.latest != nil {
              strong.idleSeq &+= 1
              strong.cond.broadcast()
            }
            strong.cond.unlock()
          },
          onStop: { msg in
            strong.cond.lock()
            if strong.streamError == nil {
              strong.streamError = msg
            }
            strong.cond.broadcast()
            strong.cond.unlock()
          },
          handler: { frame in
            strong.cond.lock()
            strong.latest = frame.buffer
            strong.frameSeq &+= 1
            strong.cond.broadcast()
            strong.cond.unlock()
          }
        )
      } catch {
        startErr = error
      }
      sem.signal()
    }

    if sem.wait(timeout: .now() + 8) == .timedOut {
      throw HelperError(code: "internal", msg: "timed out starting ScreenCaptureKit stream")
    }
    if let startErr {
      switch startErr {
      case MonioCaptureError.consentNeeded:
        throw HelperError(
          code: "consentNeeded",
          msg: "Screen Recording is not granted; monio never prompts",
          reason: "screenRecordingNotGranted"
        )
      case MonioCaptureError.windowNotFound:
        throw HelperError(code: "notFound", msg: "window \(windowId) not found", reason: "targetGone")
      default:
        throw HelperError(code: "internal", msg: "failed to start live capture: \(startErr)")
      }
    }

    cond.lock()
    stream = s
    cond.unlock()
  }

  func nextPixelBuffer(
    afterSeq: inout UInt64,
    firstFrameTimeout: TimeInterval,
    pacingWait: TimeInterval
  ) throws -> CVPixelBuffer {
    cond.lock()
    defer { cond.unlock() }

    if let err = streamError {
      throw HelperError(code: "internal", msg: "live ScreenCaptureKit stream stopped: \(err)")
    }

    if latest == nil {
      let deadline = Date().addingTimeInterval(firstFrameTimeout)
      while latest == nil && streamError == nil {
        if !cond.wait(until: deadline) { break }
      }
      if let err = streamError {
        throw HelperError(code: "internal", msg: "live ScreenCaptureKit stream stopped: \(err)")
      }
      guard let pb = latest else {
        throw HelperError(code: "internal", msg: "timed out waiting for first ScreenCaptureKit frame")
      }
      afterSeq = frameSeq
      return pb
    }

    if frameSeq == afterSeq && pacingWait > 0 {
      let prevIdle = idleSeq
      let deadline = Date().addingTimeInterval(pacingWait)
      while frameSeq == afterSeq && idleSeq == prevIdle && streamError == nil {
        if !cond.wait(until: deadline) { break }
      }
    }
    if let err = streamError {
      throw HelperError(code: "internal", msg: "live ScreenCaptureKit stream stopped: \(err)")
    }
    guard let pb = latest else {
      throw HelperError(code: "internal", msg: "live ScreenCaptureKit buffer missing")
    }
    afterSeq = frameSeq
    return pb
  }

  func stop() {
    cond.lock()
    let s = stream
    stream = nil
    latest = nil
    streamError = nil
    cond.broadcast()
    cond.unlock()

    guard let s else { return }
    let sem = DispatchSemaphore(value: 0)
    Task {
      await s.stop()
      sem.signal()
    }
    _ = sem.wait(timeout: .now() + 3)
  }
}

final class VideoToolboxH264Encoder: VideoEncoderBackend {
  private let apiLock = NSLock()
  private let outputLock = NSLock()
  private let ciContext = CIContext(options: nil)

  private var session: VTCompressionSession?
  private var activeConfig: EncoderConfig?
  private var liveSource: LiveFrameSource?
  private var liveConsumedSeq: UInt64 = 0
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
    let src = liveSource
    session = nil
    activeConfig = nil
    liveSource = nil
    apiLock.unlock()
    src?.stop()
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

    if let wid = config.windowId {
      guard MonioConsent.check("screen.read").state == .granted else {
        throw HelperError(
          code: "consentNeeded",
          msg: "Screen Recording is not granted; monio never prompts",
          reason: "screenRecordingNotGranted"
        )
      }
      let src = LiveFrameSource()
      do {
        try src.start(windowId: wid, fps: config.fps)
      } catch {
        VTCompressionSessionInvalidate(vtSession)
        throw error
      }
      liveSource = src
    } else {
      liveSource = nil
    }

    session = vtSession
    activeConfig = config
    liveConsumedSeq = 0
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

  func encodeLive(count: Int) throws -> [EncodedPacket] {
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
    guard let liveSource else {
      throw HelperError(
        code: "conflict",
        msg: "encoder was started without windowId; use encode_synthetic",
        reason: "wrongState"
      )
    }

    var allPackets: [EncodedPacket] = []
    allPackets.reserveCapacity(count)

    let frameStepWait = min(0.05, 1.0 / Double(max(1, config.fps)))
    for i in 0..<count {
      let pacing = (i == 0 && liveConsumedSeq == 0) ? 0.0 : frameStepWait
      let rawBuffer = try liveSource.nextPixelBuffer(
        afterSeq: &liveConsumedSeq,
        firstFrameTimeout: 4.0,
        pacingWait: pacing
      )
      let normalized = try normalizePixelBuffer(rawBuffer, width: config.width, height: config.height)
      let packets = try encodePixelBufferLocked(normalized, session: vtSession, config: config)
      allPackets.append(contentsOf: packets)
    }
    return allPackets
  }

  private func normalizePixelBuffer(
    _ src: CVPixelBuffer,
    width: Int,
    height: Int
  ) throws -> CVPixelBuffer {
    if CVPixelBufferGetWidth(src) == width,
      CVPixelBufferGetHeight(src) == height,
      CVPixelBufferGetPixelFormatType(src) == kCVPixelFormatType_32BGRA
    {
      return src
    }
    var dstOut: CVPixelBuffer?
    let attrs: [CFString: Any] = [
      kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary
    ]
    let status = CVPixelBufferCreate(
      nil,
      width,
      height,
      kCVPixelFormatType_32BGRA,
      attrs as CFDictionary,
      &dstOut
    )
    guard status == kCVReturnSuccess, let dst = dstOut else {
      throw HelperError(code: "internal", msg: "failed to allocate scaled BGRA CVPixelBuffer")
    }
    let ci = CIImage(cvPixelBuffer: src)
    let extent = ci.extent
    let sx = CGFloat(width) / max(1.0, extent.width)
    let sy = CGFloat(height) / max(1.0, extent.height)
    let scaled = ci
      .transformed(by: CGAffineTransform(translationX: -extent.minX, y: -extent.minY))
      .transformed(by: CGAffineTransform(scaleX: sx, y: sy))
    let cs = CGColorSpaceCreateDeviceRGB()
    ciContext.render(scaled, to: dst, bounds: CGRect(x: 0, y: 0, width: width, height: height), colorSpace: cs)
    return dst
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
    let src = liveSource
    liveSource = nil
    liveConsumedSeq = 0
    session = nil
    activeConfig = nil
    forceNextKeyframe = false
    apiLock.unlock()

    src?.stop()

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
