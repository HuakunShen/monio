// Real-time-safe deterministic interleaved Float32 audio drift corrector (R12).
// Measures drift between elapsed host monotonic time and input sample count; passes chunks through
// bit-for-bit untouched during warmup or below `thresholdPpm`, and linearly resamples across
// chunk boundaries when active so cumulative drift remains bounded without boundary clicks.
import Foundation

public final class DriftCorrector: @unchecked Sendable {
  public struct Config: Sendable, Equatable {
    public var thresholdPpm: Double
    public var maxCorrectionPpm: Double
    public var warmupSeconds: Double

    public init(thresholdPpm: Double = 50.0, maxCorrectionPpm: Double = 5000.0, warmupSeconds: Double = 0.5) {
      self.thresholdPpm = max(0.0, thresholdPpm)
      self.maxCorrectionPpm = max(0.0, maxCorrectionPpm)
      self.warmupSeconds = max(0.0, warmupSeconds)
    }
  }

  public struct Stats: Sendable, Equatable {
    public let firstHostNs: UInt64?
    public let lastHostNs: UInt64?
    public let inputFrames: Int64
    public let outputFrames: Int64
    public let correctedFrames: Int64
    public let correctionApplied: Bool
    public let lastMeasuredDriftPpm: Double
  }

  public let sampleRate: Int
  public let channels: Int
  public let thresholdPpm: Double
  public let maxCorrectionPpm: Double
  public let warmupSeconds: Double

  private let lock = NSLock()
  private var _firstHostNs: UInt64?
  private var _lastHostNs: UInt64?
  private var _inputFrames: Int64 = 0
  private var _outputFrames: Int64 = 0
  private var _correctedFrames: Int64 = 0
  private var _correctionApplied = false
  private var _lastMeasuredDriftPpm: Double = 0.0

  private var prevTailFrame: [Float]
  private var hasPrevTail = false
  private var phase: Double = 0.0
  private var currentStep: Double = 1.0

  public init(
    sampleRate: Int,
    channels: Int,
    thresholdPpm: Double = 50.0,
    maxCorrectionPpm: Double = 5000.0,
    warmupSeconds: Double = 0.5
  ) {
    self.sampleRate = sampleRate
    self.channels = channels
    self.thresholdPpm = max(0.0, thresholdPpm)
    self.maxCorrectionPpm = max(0.0, maxCorrectionPpm)
    self.warmupSeconds = max(0.0, warmupSeconds)
    self.prevTailFrame = [Float](repeating: 0, count: max(0, channels))
  }

  public convenience init(sampleRate: Int, channels: Int, config: Config) {
    self.init(
      sampleRate: sampleRate,
      channels: channels,
      thresholdPpm: config.thresholdPpm,
      maxCorrectionPpm: config.maxCorrectionPpm,
      warmupSeconds: config.warmupSeconds
    )
  }

  public var firstHostNs: UInt64? { lock.lock(); defer { lock.unlock() }; return _firstHostNs }
  public var lastHostNs: UInt64? { lock.lock(); defer { lock.unlock() }; return _lastHostNs }
  public var inputFrames: Int64 { lock.lock(); defer { lock.unlock() }; return _inputFrames }
  public var outputFrames: Int64 { lock.lock(); defer { lock.unlock() }; return _outputFrames }
  public var correctedFrames: Int64 { lock.lock(); defer { lock.unlock() }; return _correctedFrames }
  public var correctionApplied: Bool { lock.lock(); defer { lock.unlock() }; return _correctionApplied }
  public var lastMeasuredDriftPpm: Double { lock.lock(); defer { lock.unlock() }; return _lastMeasuredDriftPpm }

  public var stats: Stats {
    lock.lock()
    defer { lock.unlock() }
    return Stats(
      firstHostNs: _firstHostNs,
      lastHostNs: _lastHostNs,
      inputFrames: _inputFrames,
      outputFrames: _outputFrames,
      correctedFrames: _correctedFrames,
      correctionApplied: _correctionApplied,
      lastMeasuredDriftPpm: _lastMeasuredDriftPpm
    )
  }

  public func reset() {
    lock.lock()
    defer { lock.unlock() }
    _firstHostNs = nil
    _lastHostNs = nil
    _inputFrames = 0
    _outputFrames = 0
    _correctedFrames = 0
    _correctionApplied = false
    _lastMeasuredDriftPpm = 0.0
    for i in 0..<prevTailFrame.count { prevTailFrame[i] = 0 }
    hasPrevTail = false
    phase = 0.0
    currentStep = 1.0
  }

  /// Processes one interleaved Float32 chunk stamped at monotonic `hostNs`.
  public func process(_ chunk: AudioChunk, hostNs: UInt64) -> AudioChunk {
    let frameCount = chunk.frameCount
    guard sampleRate > 0, channels > 0,
          chunk.sampleRate == sampleRate, chunk.channels == channels,
          frameCount > 0, chunk.samples.count >= frameCount * channels else {
      return chunk
    }

    lock.lock()
    defer { lock.unlock() }

    guard let first = _firstHostNs else {
      _firstHostNs = hostNs
      _lastHostNs = hostNs
      _inputFrames += Int64(frameCount)
      _outputFrames += Int64(frameCount)
      saveTailLocked(chunk.samples, frameCount: frameCount)
      phase = 0.0
      currentStep = 1.0
      return chunk
    }

    let previousHost = _lastHostNs ?? first
    let effectiveHostNs = max(hostNs, previousHost)
    _lastHostNs = effectiveHostNs

    let elapsedHostSec = Double(effectiveHostNs - first) / 1_000_000_000.0
    let framesBeforeChunk = _inputFrames
    var rateRatio = 1.0

    if elapsedHostSec > 0.0 && framesBeforeChunk > 0 {
      let expectedHostFrames = elapsedHostSec * Double(sampleRate)
      if expectedHostFrames > 0.0 {
        rateRatio = Double(framesBeforeChunk) / expectedHostFrames
        _lastMeasuredDriftPpm = (rateRatio - 1.0) * 1_000_000.0
      }
    }

    let shouldActivate = hostNs >= previousHost
      && elapsedHostSec >= warmupSeconds
      && abs(_lastMeasuredDriftPpm) >= thresholdPpm

    if !_correctionApplied && !shouldActivate {
      _inputFrames += Int64(frameCount)
      _outputFrames += Int64(frameCount)
      saveTailLocked(chunk.samples, frameCount: frameCount)
      phase = 0.0
      return chunk
    }

    _correctionApplied = true

    if hostNs >= previousHost && elapsedHostSec > 0.0 && framesBeforeChunk > 0 {
      let expectedHostFrames = elapsedHostSec * Double(sampleRate)
      let outputErrorFrames = Double(_outputFrames) - expectedHostFrames
      let feedbackRatio = outputErrorFrames / (0.4 * Double(sampleRate))
      let rawCorrection = (rateRatio - 1.0) + feedbackRatio
      let maxRatio = maxCorrectionPpm / 1_000_000.0
      let clampedCorrection = max(-maxRatio, min(maxRatio, rawCorrection))
      let targetStep = 1.0 + clampedCorrection
      let chunkSec = Double(frameCount) / Double(sampleRate)
      let alpha = 1.0 - exp(-chunkSec / 0.08)
      currentStep += alpha * (targetStep - currentStep)
      currentStep = max(1.0 - maxRatio, min(1.0 + maxRatio, currentStep))
    }

    let outSamples = resampleLocked(chunk.samples, frameCount: frameCount)
    let outFrames = outSamples.count / channels

    _inputFrames += Int64(frameCount)
    _outputFrames += Int64(outFrames)
    _correctedFrames += Int64(abs(outFrames - frameCount))
    saveTailLocked(chunk.samples, frameCount: frameCount)

    return AudioChunk(sampleRate: sampleRate, channels: channels, samples: outSamples)
  }

  private func saveTailLocked(_ samples: [Float], frameCount: Int) {
    let start = (frameCount - 1) * channels
    for c in 0..<channels {
      prevTailFrame[c] = samples[start + c]
    }
    hasPrevTail = true
  }

  private func resampleLocked(_ samples: [Float], frameCount: Int) -> [Float] {
    let estimatedOut = max(1, Int(ceil(Double(frameCount) / max(0.5, currentStep))) + 2)
    var out: [Float] = []
    out.reserveCapacity(estimatedOut * channels)

    let limit = Double(frameCount - 1)
    var p = phase
    if !hasPrevTail && p < 0.0 {
      p = 0.0
    }

    samples.withUnsafeBufferPointer { src in
      prevTailFrame.withUnsafeBufferPointer { tail in
        while p < limit {
          let idx = Int(floor(p))
          if idx >= frameCount - 1 { break }
          let frac = Float(p - Double(idx))
          let oneMinusFrac: Float = 1.0 - frac
          if idx < 0 {
            for c in 0..<channels {
              out.append(tail[c] * oneMinusFrac + src[c] * frac)
            }
          } else {
            let base0 = idx * channels
            let base1 = base0 + channels
            for c in 0..<channels {
              out.append(src[base0 + c] * oneMinusFrac + src[base1 + c] * frac)
            }
          }
          p += currentStep
        }
      }
    }

    phase = p - Double(frameCount)
    return out
  }
}
