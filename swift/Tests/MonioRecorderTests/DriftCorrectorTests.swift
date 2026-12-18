import XCTest
import AVFoundation
@testable import MonioRecorder

final class DriftCorrectorTests: XCTestCase {
  func testZeroDriftPassesThroughBitForBitUntouched() {
    let dc = DriftCorrector(sampleRate: 48_000, channels: 2)
    let framesPerChunk = 960
    let chunkNs: UInt64 = 20_000_000
    var hostNs: UInt64 = 1_000_000_000

    for i in 0..<100 {
      let input = AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: framesPerChunk, startFrame: i * framesPerChunk)
      let output = dc.process(input, hostNs: hostNs)
      XCTAssertEqual(output.samples, input.samples, "chunk \(i) must be bit-for-bit untouched")
      hostNs += chunkNs
    }

    XCTAssertFalse(dc.correctionApplied)
    XCTAssertEqual(dc.correctedFrames, 0)
    XCTAssertEqual(dc.inputFrames, 96_000)
    XCTAssertEqual(dc.outputFrames, 96_000)
    XCTAssertEqual(dc.lastMeasuredDriftPpm, 0.0, accuracy: 1e-6)
    XCTAssertEqual(dc.firstHostNs, 1_000_000_000)
    XCTAssertEqual(dc.lastHostNs, 1_000_000_000 + 99 * chunkNs)
  }

  func testBelowThresholdPassesThroughBitForBitUntouched() {
    let dc = DriftCorrector(sampleRate: 48_000, channels: 1, thresholdPpm: 50.0)
    let framesPerChunk = 960
    // +30 ppm fast sample clock -> host advances 1 / 1.00003 per nominal chunk
    let stepNs = 20_000_000.0 / 1.00003
    let baseNs: UInt64 = 5_000_000_000

    for i in 0..<100 {
      let input = AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: framesPerChunk, startFrame: i * framesPerChunk)
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      let output = dc.process(input, hostNs: hostNs)
      XCTAssertEqual(output.samples, input.samples, "below threshold must remain bit-for-bit untouched")
    }

    XCTAssertFalse(dc.correctionApplied)
    XCTAssertEqual(dc.correctedFrames, 0)
    XCTAssertEqual(dc.lastMeasuredDriftPpm, 30.0, accuracy: 2.0)
  }

  func testWarmupPassesThroughUntouchedEvenWithLargeDrift() {
    let dc = DriftCorrector(sampleRate: 48_000, channels: 1, thresholdPpm: 50.0, warmupSeconds: 0.5)
    let framesPerChunk = 960
    let stepNs = 20_000_000.0 / 1.002 // +2000 ppm
    let baseNs: UInt64 = 2_000_000_000

    for i in 0..<25 {
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      let input = AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: framesPerChunk, startFrame: i * framesPerChunk)
      let output = dc.process(input, hostNs: hostNs)
      XCTAssertEqual(output.samples, input.samples)
      XCTAssertFalse(dc.correctionApplied)
      XCTAssertEqual(dc.correctedFrames, 0)
    }

    // Past 0.5s warmup triggers correction
    let triggerHostNs = baseNs + UInt64((26.0 * stepNs).rounded())
    _ = dc.process(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: framesPerChunk, startFrame: 25 * framesPerChunk), hostNs: triggerHostNs)
    XCTAssertTrue(dc.correctionApplied)
  }

  func testPositiveDriftCorrectionBoundsCumulativeDriftAndAvoidsClicks() {
    let sr = 48_000
    let ch = 2
    let dc = DriftCorrector(sampleRate: sr, channels: ch)
    let framesPerChunk = 960
    let driftPpm = 1500.0
    let stepNs = 20_000_000.0 / (1.0 + driftPpm / 1_000_000.0)
    let baseNs: UInt64 = 10_000_000_000

    var stitched: [Float] = []
    stitched.reserveCapacity(501 * framesPerChunk * ch)

    for i in 0..<501 {
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      if i == 500 {
        // At the start timestamp of chunk 500, previously emitted output frames must align with elapsed host time (< 2 ms)
        let elapsedAtStartSec = Double(hostNs - baseNs) / 1e9
        let emittedBeforeChunkSec = Double(dc.outputFrames) / Double(sr)
        XCTAssertLessThan(abs(emittedBeforeChunkSec - elapsedAtStartSec), 0.002,
                          "drift at chunk start must stay under 2 ms (was \(abs(emittedBeforeChunkSec - elapsedAtStartSec) * 1000) ms)")
      }
      let input = AudioChunk.tone(sampleRate: sr, channels: ch, frames: framesPerChunk, startFrame: i * framesPerChunk, hz: 440)
      let output = dc.process(input, hostNs: hostNs)
      stitched.append(contentsOf: output.samples)
    }

    XCTAssertTrue(dc.correctionApplied)
    XCTAssertGreaterThan(dc.correctedFrames, 0)
    XCTAssertEqual(dc.lastMeasuredDriftPpm, driftPpm, accuracy: 5.0)

    let totalActualSec = 501.0 * stepNs / 1e9
    let outputSec = Double(dc.outputFrames) / Double(sr)
    let cumulativeErrorSec = abs(outputSec - totalActualSec)
    XCTAssertLessThan(cumulativeErrorSec, 0.002, "cumulative drift must stay under 2 ms (was \(cumulativeErrorSec * 1000) ms)")

    // Continuity check across all samples (left channel) including chunk boundaries
    var maxDelta: Float = 0
    let frameCount = stitched.count / ch
    for f in 1..<frameCount {
      let d = abs(stitched[f * ch] - stitched[(f - 1) * ch])
      if d > maxDelta { maxDelta = d }
    }
    // 440 Hz sine at amp 0.3 has max sample step ~0.0173; linear interpolation + 1.005x step stays < 0.025
    XCTAssertLessThan(maxDelta, 0.025, "boundary discontinuity detected (maxDelta=\(maxDelta))")
  }

  func testNegativeDriftCorrectionBoundsCumulativeDriftAndAvoidsClicks() {
    let sr = 48_000
    let ch = 1
    let dc = DriftCorrector(sampleRate: sr, channels: ch)
    let framesPerChunk = 960
    let driftPpm = -1500.0
    let stepNs = 20_000_000.0 / (1.0 + driftPpm / 1_000_000.0)
    let baseNs: UInt64 = 10_000_000_000

    var stitched: [Float] = []
    for i in 0..<501 {
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      if i == 500 {
        let elapsedAtStartSec = Double(hostNs - baseNs) / 1e9
        let emittedBeforeChunkSec = Double(dc.outputFrames) / Double(sr)
        XCTAssertLessThan(abs(emittedBeforeChunkSec - elapsedAtStartSec), 0.002)
      }
      let input = AudioChunk.tone(sampleRate: sr, channels: ch, frames: framesPerChunk, startFrame: i * framesPerChunk, hz: 440)
      let output = dc.process(input, hostNs: hostNs)
      stitched.append(contentsOf: output.samples)
    }

    XCTAssertTrue(dc.correctionApplied)
    XCTAssertGreaterThan(dc.correctedFrames, 0)
    XCTAssertEqual(dc.lastMeasuredDriftPpm, driftPpm, accuracy: 5.0)

    let totalActualSec = 501.0 * stepNs / 1e9
    let outputSec = Double(dc.outputFrames) / Double(sr)
    XCTAssertLessThan(abs(outputSec - totalActualSec), 0.002)

    var maxDelta: Float = 0
    for f in 1..<stitched.count {
      maxDelta = max(maxDelta, abs(stitched[f] - stitched[f - 1]))
    }
    XCTAssertLessThan(maxDelta, 0.025)
  }

  func testMaxCorrectionPpmClampsExtremeDrift() {
    let sr = 48_000
    let dc = DriftCorrector(sampleRate: sr, channels: 1, thresholdPpm: 50.0, maxCorrectionPpm: 5000.0, warmupSeconds: 0.5)
    let framesPerChunk = 960
    // +20,000 ppm (2%) fast input
    let stepNs = 20_000_000.0 / 1.02
    let baseNs: UInt64 = 1_000_000_000

    for i in 0..<200 {
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      _ = dc.process(AudioChunk.tone(sampleRate: sr, channels: 1, frames: framesPerChunk, startFrame: i * framesPerChunk), hostNs: hostNs)
    }

    XCTAssertTrue(dc.correctionApplied)
    XCTAssertEqual(dc.lastMeasuredDriftPpm, 20_000.0, accuracy: 20.0)
    let maxExpectedRemoved = Int64(Double(dc.inputFrames) * 0.0055) + 5
    XCTAssertLessThanOrEqual(dc.inputFrames - dc.outputFrames, maxExpectedRemoved)
    XCTAssertGreaterThan(dc.inputFrames - dc.outputFrames, 0)
  }

  func testOneFrameChunksResampleSafelyWithoutBoundsError() {
    let dc = DriftCorrector(sampleRate: 1000, channels: 2, thresholdPpm: 50.0, maxCorrectionPpm: 5000.0, warmupSeconds: 0.0)
    let stepNs = 1_000_000.0 / 1.003
    for i in 0..<500 {
      let chunk = AudioChunk(sampleRate: 1000, channels: 2, samples: [Float(i), Float(i) * 0.5])
      _ = dc.process(chunk, hostNs: UInt64((Double(i) * stepNs).rounded()))
    }
    XCTAssertTrue(dc.correctionApplied)
    XCTAssertEqual(dc.inputFrames, 500)
    XCTAssertGreaterThan(dc.outputFrames, 490)
  }

  func testAudioFileWriterIntegratesDriftCorrector() throws {
    let dir = try makeTempDir()
    defer { try? FileManager.default.removeItem(at: dir) }

    let url = dir.appendingPathComponent("drifted.caf")
    let dc = DriftCorrector(sampleRate: 48_000, channels: 1)
    let w = AudioFileWriter(url: url, container: .caf, sampleRate: 48_000, channels: 1, driftCorrector: dc)

    // 150 chunks (~3.0s input) delivered over ~2.994s host time (+2000 ppm)
    let stepNs = 20_000_000.0 / 1.002
    let baseNs: UInt64 = 3_000_000_000
    for i in 0..<150 {
      let hostNs = baseNs + UInt64((Double(i) * stepNs).rounded())
      XCTAssertTrue(w.append(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 960, startFrame: i * 960), hostNs: hostNs))
    }

    XCTAssertEqual(w.finish(), url)
    XCTAssertTrue(dc.correctionApplied)
    XCTAssertGreaterThan(dc.correctedFrames, 0)
    XCTAssertEqual(w.frames, dc.outputFrames)
    let info = assetInfo(url)
    XCTAssertTrue(info.readable)
    XCTAssertEqual(info.audio, 1)
    XCTAssertEqual(info.duration, Double(dc.outputFrames) / 48_000.0, accuracy: 0.05)
  }
}
