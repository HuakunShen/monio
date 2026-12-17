import XCTest
import AVFoundation
@testable import MonioRecorder

final class WriterTests: XCTestCase {
  var dir: URL!
  override func setUpWithError() throws { dir = try makeTempDir() }
  override func tearDownWithError() throws { try? FileManager.default.removeItem(at: dir) }

  func testOneSecondVideoAndAudioMakesValidMp4() throws {
    let url = dir.appendingPathComponent("a.mp4")
    let w = MovieWriter(url: url, config: MovieWriterConfig(fps: 30, audioSampleRate: 48_000, audioChannels: 2))
    for i in 0..<30 {
      let ns = UInt64(Double(i) / 30 * 1e9)
      XCTAssertTrue(w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: i)), mediaNs: ns))
      XCTAssertTrue(w.appendAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 1600, startFrame: i * 1600), mediaNs: ns))
    }
    XCTAssertEqual(w.finish(), url)
    let info = assetInfo(url)
    XCTAssertTrue(info.readable)
    XCTAssertEqual(info.video, 1)
    XCTAssertEqual(info.audio, 1)
    XCTAssertEqual(info.duration, 1.0, accuracy: 0.1)
    XCTAssertEqual(w.framesWritten, 30)
    XCTAssertEqual(w.droppedVideo, 0)
    XCTAssertEqual(w.droppedAudio, 0)
  }

  func testFrameCountInFile() throws {
    let url = dir.appendingPathComponent("n.mp4")
    let w = MovieWriter(url: url)
    for i in 0..<20 { w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: i)), mediaNs: UInt64(i) * 33_333_333) }
    XCTAssertNotNil(w.finish())
    let a = AVURLAsset(url: url)
    let sem = DispatchSemaphore(value: 0)
    nonisolated(unsafe) var n = 0
    Task {
      let t = try await a.loadTracks(withMediaType: .video).first!
      let r = try AVAssetReader(asset: a)
      let o = AVAssetReaderTrackOutput(track: t, outputSettings: nil)
      r.add(o); r.startReading()
      while let sb = o.copyNextSampleBuffer() { n += CMSampleBufferGetNumSamples(sb) }
      sem.signal()
    }
    sem.wait()
    XCTAssertEqual(n, 20)
  }

  func testSizeIsRealFrameSizeEvenRounded() throws {
    let w = MovieWriter(url: dir.appendingPathComponent("s.mp4"))
    XCTAssertFalse(w.hasStarted, "no writer before the first frame")
    w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 321, height: 181, index: 0)), mediaNs: 0)
    XCTAssertTrue(w.hasStarted)
    XCTAssertEqual(w.width, 320)
    XCTAssertEqual(w.height, 180)
    _ = w.finish()
  }

  func testVideoBackpressureDropsAndCounts() throws {
    let w = MovieWriter(url: dir.appendingPathComponent("b.mp4"))
    let ready = ManagedFlag(true)
    w.videoReadyOverride = { ready.value }
    for i in 0..<5 { w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: i)), mediaNs: UInt64(i) * 33_000_000) }
    ready.value = false
    let t0 = Date()
    for i in 5..<15 { XCTAssertFalse(w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: i)), mediaNs: UInt64(i) * 33_000_000)) }
    XCTAssertLessThan(Date().timeIntervalSince(t0), 1.0, "the producer is never blocked")
    XCTAssertEqual(w.droppedVideo, 10)
    XCTAssertEqual(w.framesWritten, 5)
    XCTAssertNotNil(w.finish())
  }

  func testAudioBackpressureDropsAndCounts() throws {
    let w = MovieWriter(url: dir.appendingPathComponent("ba.mp4"), config: MovieWriterConfig(audioSampleRate: 48_000))
    w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 0)), mediaNs: 0)
    w.audioReadyOverride = { false }
    for i in 0..<7 { XCTAssertFalse(w.appendAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 960, startFrame: i * 960), mediaNs: 0)) }
    XCTAssertEqual(w.droppedAudio, 7)
    _ = w.finish()
  }

  func testAudioBeforeFirstVideoFrameIsDropped() {
    let w = MovieWriter(url: dir.appendingPathComponent("e.mp4"), config: MovieWriterConfig(audioSampleRate: 48_000))
    XCTAssertFalse(w.appendAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 960, startFrame: 0), mediaNs: 0))
    XCTAssertEqual(w.droppedAudio, 1)
  }

  func testFinishWithoutFramesReturnsNilAndLeavesNoFile() {
    let url = dir.appendingPathComponent("none.mp4")
    let w = MovieWriter(url: url)
    XCTAssertNil(w.finish())
    XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
  }

  func testNonIncreasingTimestampIsDropped() throws {
    let w = MovieWriter(url: dir.appendingPathComponent("m.mp4"))
    XCTAssertTrue(w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 0)), mediaNs: 100_000_000))
    XCTAssertFalse(w.appendVideo(try XCTUnwrap(SyntheticFrames.gradient(width: 320, height: 180, index: 1)), mediaNs: 100_000_000))
    XCTAssertEqual(w.droppedVideo, 1)
    _ = w.finish()
  }

  func testAudioFileWriterM4aIsValid() throws {
    let url = dir.appendingPathComponent("mic.m4a")
    let w = AudioFileWriter(url: url, container: .m4a(fragmentInterval: 1.0), sampleRate: 48_000, channels: 1)
    for i in 0..<50 { XCTAssertTrue(w.append(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 960, startFrame: i * 960))) }
    XCTAssertEqual(w.finish(), url)
    let info = assetInfo(url)
    XCTAssertTrue(info.readable)
    XCTAssertEqual(info.audio, 1)
    XCTAssertEqual(info.duration, 1.0, accuracy: 0.1)
  }

  func testAudioFileWriterCafIsValid() throws {
    let url = dir.appendingPathComponent("mic.caf")
    let w = AudioFileWriter(url: url, container: .caf, sampleRate: 48_000, channels: 1)
    for i in 0..<50 { XCTAssertTrue(w.append(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 960, startFrame: i * 960))) }
    XCTAssertEqual(w.finish(), url)
    XCTAssertEqual(assetInfo(url).duration, 1.0, accuracy: 0.05)
  }

  func testAudioFileWriterEmptyLeavesNoFile() {
    let url = dir.appendingPathComponent("empty.m4a")
    XCTAssertNil(AudioFileWriter(url: url, container: .m4a(fragmentInterval: nil)).finish())
    XCTAssertFalse(FileManager.default.fileExists(atPath: url.path))
  }
}

final class ManagedFlag: @unchecked Sendable {
  private let l = NSLock(); private var v: Bool
  init(_ v: Bool) { self.v = v }
  var value: Bool { get { l.lock(); defer { l.unlock() }; return v } set { l.lock(); v = newValue; l.unlock() } }
}
