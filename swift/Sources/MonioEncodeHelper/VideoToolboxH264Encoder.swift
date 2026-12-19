// Real macOS VideoToolbox H.264 + AudioToolbox Opus/AAC encoder (G16).
// Emits H.264 Annex-B (00 00 00 01) NAL units and optional compressed Opus/AAC audio packets.
import AudioToolbox
import CoreFoundation
import CoreImage
import CoreMedia
import CoreVideo
import Foundation
import MonioCapture
import MonioConsent
import VideoToolbox

private final class AudioToolboxAudioEncoder {
  static let sampleRate: Double = 48_000
  static let channels: UInt32 = 2
  private static let noMoreDataStatus: OSStatus = 1001
  private static let stagingCapacityFrames = 4096

  let codecName: String
  private var converter: AudioConverterRef?
  private let framesPerPacket: Int
  private var outputBuffer: [UInt8]
  private var pendingSamples: [Float] = []
  private var readSampleOffset = 0
  private var synthesizedInputFrames: Int64 = 0
  private var emittedOutputFrames: Int64 = 0
  private let stagingPtr: UnsafeMutablePointer<Float>
  private let stagingCapacityFloats: Int

  init(codecName: String) throws {
    let formatID: AudioFormatID
    let targetBitrate: UInt32
    switch codecName {
    case "opus":
      formatID = kAudioFormatOpus
      targetBitrate = 64_000
    case "aac":
      formatID = kAudioFormatMPEG4AAC
      targetBitrate = 128_000
    default:
      throw HelperError(
        code: "badRequest",
        msg: "audioCodec must be \"opus\" or \"aac\"",
        reason: "badParams"
      )
    }

    var inDesc = AudioStreamBasicDescription(
      mSampleRate: Self.sampleRate,
      mFormatID: kAudioFormatLinearPCM,
      mFormatFlags: kAudioFormatFlagIsFloat | kAudioFormatFlagIsPacked,
      mBytesPerPacket: Self.channels * 4,
      mFramesPerPacket: 1,
      mBytesPerFrame: Self.channels * 4,
      mChannelsPerFrame: Self.channels,
      mBitsPerChannel: 32,
      mReserved: 0
    )
    var outDesc = AudioStreamBasicDescription(
      mSampleRate: Self.sampleRate,
      mFormatID: formatID,
      mFormatFlags: 0,
      mBytesPerPacket: 0,
      mFramesPerPacket: 0,
      mBytesPerFrame: 0,
      mChannelsPerFrame: Self.channels,
      mBitsPerChannel: 0,
      mReserved: 0
    )

    var created: AudioConverterRef?
    let createStatus = AudioConverterNew(&inDesc, &outDesc, &created)
    guard createStatus == noErr, let conv = created else {
      throw HelperError(code: "internal", msg: "AudioConverterNew(\(codecName)) failed (\(createStatus))")
    }

    var bitrate = targetBitrate
    let brStatus = AudioConverterSetProperty(
      conv,
      kAudioConverterEncodeBitRate,
      UInt32(MemoryLayout<UInt32>.size),
      &bitrate
    )
    if brStatus != noErr && brStatus != kAudioConverterErr_PropertyNotSupported {
      AudioConverterDispose(conv)
      throw HelperError(code: "internal", msg: "AudioConverterSetProperty(EncodeBitRate) failed (\(brStatus))")
    }

    var actualOut = AudioStreamBasicDescription()
    var outDescSize = UInt32(MemoryLayout<AudioStreamBasicDescription>.size)
    let outDescStatus = AudioConverterGetProperty(
      conv,
      kAudioConverterCurrentOutputStreamDescription,
      &outDescSize,
      &actualOut
    )
    guard outDescStatus == noErr else {
      AudioConverterDispose(conv)
      throw HelperError(
        code: "internal",
        msg: "AudioConverterGetProperty(CurrentOutputStreamDescription) failed (\(outDescStatus))"
      )
    }

    var maxPacketSize: UInt32 = 0
    var maxPacketSizePropSize = UInt32(MemoryLayout<UInt32>.size)
    let maxPktStatus = AudioConverterGetProperty(
      conv,
      kAudioConverterPropertyMaximumOutputPacketSize,
      &maxPacketSizePropSize,
      &maxPacketSize
    )
    guard maxPktStatus == noErr, maxPacketSize > 0 else {
      AudioConverterDispose(conv)
      throw HelperError(
        code: "internal",
        msg: "AudioConverterGetProperty(MaximumOutputPacketSize) failed (\(maxPktStatus))"
      )
    }

    self.codecName = codecName
    self.converter = conv
    self.framesPerPacket = max(1, Int(actualOut.mFramesPerPacket))
    self.outputBuffer = [UInt8](repeating: 0, count: Int(maxPacketSize))
    self.stagingCapacityFloats = Self.stagingCapacityFrames * Int(Self.channels)
    self.stagingPtr = UnsafeMutablePointer<Float>.allocate(capacity: self.stagingCapacityFloats)
  }

  deinit {
    close()
    stagingPtr.deallocate()
  }

  func close() {
    if let conv = converter {
      converter = nil
      AudioConverterDispose(conv)
    }
    pendingSamples.removeAll()
    readSampleOffset = 0
  }

  func encodeSyntheticSineFrames(_ frameCount: Int) throws -> [(ptsNs: UInt64, data: Data)] {
    guard let conv = converter else {
      throw HelperError(code: "conflict", msg: "audio encoder is not started", reason: "wrongState")
    }
    if frameCount > 0 {
      pendingSamples.reserveCapacity(pendingSamples.count + frameCount * Int(Self.channels))
      let twoPi = 2.0 * Double.pi
      for _ in 0..<frameCount {
        let t = Double(synthesizedInputFrames) / Self.sampleRate
        synthesizedInputFrames += 1
        let left = Float(sin(twoPi * 440.0 * t) * 0.25)
        let right = Float(sin(twoPi * 554.37 * t) * 0.25)
        pendingSamples.append(left)
        pendingSamples.append(right)
      }
    }

    var emitted: [(ptsNs: UInt64, data: Data)] = []
    while readSampleOffset < pendingSamples.count {
      var numPackets: UInt32 = 1
      var packetDesc = AudioStreamPacketDescription()
      let status = outputBuffer.withUnsafeMutableBytes { rawOut in
        var abl = AudioBufferList(
          mNumberBuffers: 1,
          mBuffers: AudioBuffer(
            mNumberChannels: Self.channels,
            mDataByteSize: UInt32(rawOut.count),
            mData: rawOut.baseAddress
          )
        )
        return AudioConverterFillComplexBuffer(
          conv,
          Self.inputDataProc,
          Unmanaged.passUnretained(self).toOpaque(),
          &numPackets,
          &abl,
          &packetDesc
        )
      }

      if status != noErr && status != Self.noMoreDataStatus {
        throw HelperError(code: "internal", msg: "AudioConverterFillComplexBuffer failed (\(status))")
      }

      if numPackets > 0 && packetDesc.mDataByteSize > 0 {
        let start = Int(packetDesc.mStartOffset)
        let end = start + Int(packetDesc.mDataByteSize)
        guard start >= 0, end <= outputBuffer.count else {
          throw HelperError(code: "internal", msg: "AudioToolbox returned out-of-bounds packet")
        }
        let pts = CMTime(value: CMTimeValue(emittedOutputFrames), timescale: CMTimeScale(Self.sampleRate))
        let ptsNs = VideoToolboxH264Encoder.cmTimeToNanoseconds(pts) ?? 0
        emittedOutputFrames += Int64(framesPerPacket)
        emitted.append((ptsNs: ptsNs, data: Data(outputBuffer[start..<end])))
      } else {
        break
      }

      if status == Self.noMoreDataStatus {
        break
      }
    }

    if readSampleOffset > 0 {
      pendingSamples.removeFirst(readSampleOffset)
      readSampleOffset = 0
    }
    return emitted
  }

  private static let inputDataProc: AudioConverterComplexInputDataProc = {
    (
      _,
      ioNumberDataPackets,
      ioData,
      _,
      inUserData
    ) -> OSStatus in
    guard let inUserData else {
      ioNumberDataPackets.pointee = 0
      return AudioToolboxAudioEncoder.noMoreDataStatus
    }
    let encoder = Unmanaged<AudioToolboxAudioEncoder>.fromOpaque(inUserData).takeUnretainedValue()
    let channelCount = Int(AudioToolboxAudioEncoder.channels)
    let availableFrames = (encoder.pendingSamples.count - encoder.readSampleOffset) / channelCount
    guard availableFrames > 0 else {
      ioNumberDataPackets.pointee = 0
      ioData.pointee.mBuffers.mNumberChannels = AudioToolboxAudioEncoder.channels
      ioData.pointee.mBuffers.mDataByteSize = 0
      ioData.pointee.mBuffers.mData = nil
      return AudioToolboxAudioEncoder.noMoreDataStatus
    }

    let maxStagingFrames = encoder.stagingCapacityFloats / channelCount
    let framesToProvide = min(Int(ioNumberDataPackets.pointee), min(availableFrames, maxStagingFrames))
    let floatsToCopy = framesToProvide * channelCount
    for idx in 0..<floatsToCopy {
      encoder.stagingPtr[idx] = encoder.pendingSamples[encoder.readSampleOffset + idx]
    }
    encoder.readSampleOffset += floatsToCopy

    ioNumberDataPackets.pointee = UInt32(framesToProvide)
    ioData.pointee.mBuffers.mNumberChannels = AudioToolboxAudioEncoder.channels
    ioData.pointee.mBuffers.mDataByteSize = UInt32(floatsToCopy * MemoryLayout<Float>.size)
    ioData.pointee.mBuffers.mData = UnsafeMutableRawPointer(encoder.stagingPtr)
    return noErr
  }
}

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
  private var audioEncoder: AudioToolboxAudioEncoder?
  private var activeConfig: EncoderConfig?
  private var liveSource: LiveFrameSource?
  private var liveConsumedSeq: UInt64 = 0
  private var frameIndex: Int64 = 0
  private var synthesizedAudioSampleCursor: Int64 = 0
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
    let audioEnc = audioEncoder
    let src = liveSource
    session = nil
    audioEncoder = nil
    activeConfig = nil
    liveSource = nil
    apiLock.unlock()
    src?.stop()
    audioEnc?.close()
    if let s {
      VTCompressionSessionCompleteFrames(s, untilPresentationTimeStamp: .invalid)
      VTCompressionSessionInvalidate(s)
    }
  }

  func capabilities() -> EncoderCapabilities {
    EncoderCapabilities(
      codecs: ["h264"],
      audioCodecs: ["opus", "aac"],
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

    let createdAudioEncoder: AudioToolboxAudioEncoder?
    if let audioCodec = config.audioCodec {
      do {
        createdAudioEncoder = try AudioToolboxAudioEncoder(codecName: audioCodec)
      } catch {
        VTCompressionSessionInvalidate(vtSession)
        throw error
      }
    } else {
      createdAudioEncoder = nil
    }

    if let wid = config.windowId {
      guard MonioConsent.check("screen.read").state == .granted else {
        createdAudioEncoder?.close()
        VTCompressionSessionInvalidate(vtSession)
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
        createdAudioEncoder?.close()
        VTCompressionSessionInvalidate(vtSession)
        throw error
      }
      liveSource = src
    } else {
      liveSource = nil
    }

    session = vtSession
    audioEncoder = createdAudioEncoder
    activeConfig = config
    liveConsumedSeq = 0
    frameIndex = 0
    synthesizedAudioSampleCursor = 0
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
    let audioEnc = audioEncoder
    liveSource = nil
    liveConsumedSeq = 0
    session = nil
    audioEncoder = nil
    activeConfig = nil
    synthesizedAudioSampleCursor = 0
    forceNextKeyframe = false
    apiLock.unlock()

    src?.stop()
    audioEnc?.close()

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
    let currentVideoFrame = frameIndex
    let pts = CMTime(value: CMTimeValue(currentVideoFrame), timescale: CMTimeScale(config.fps))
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
    var out = collectedPackets
    collectedPackets.removeAll(keepingCapacity: true)
    callbackError = nil
    outputLock.unlock()

    if let err { throw err }
    guard !out.isEmpty else {
      throw HelperError(code: "internal", msg: "VideoToolbox produced no compressed packet")
    }

    if let audioEnc = audioEncoder {
      let targetSampleCursor = ((currentVideoFrame + 1) * Int64(AudioToolboxAudioEncoder.sampleRate)) / Int64(config.fps)
      let frameSampleCount = max(0, Int(targetSampleCursor - synthesizedAudioSampleCursor))
      synthesizedAudioSampleCursor = targetSampleCursor
      let audioChunks = try audioEnc.encodeSyntheticSineFrames(frameSampleCount)
      if !audioChunks.isEmpty {
        outputLock.lock()
        for chunk in audioChunks {
          let seq = nextSeq
          nextSeq += 1
          let ptsStr = String(chunk.ptsNs)
          out.append(
            EncodedPacket(
              seq: seq,
              ptsNs: ptsStr,
              dtsNs: ptsStr,
              keyframe: true,
              codec: audioEnc.codecName,
              track: "audio",
              nalTypes: [],
              dataB64: chunk.data.base64EncodedString()
            )
          )
        }
        outputLock.unlock()
      }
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
          track: "video",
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
