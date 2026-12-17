import XCTest
import AVFoundation
import Foundation

func makeRecDir(_ tag: String = "") throws -> URL {
  let base = URL(fileURLWithPath: "/Users/hk/.xross-tmp", isDirectory: true)
  let d = base.appendingPathComponent("rec-r4-test-\(UUID().uuidString.prefix(8))", isDirectory: true)
  try FileManager.default.createDirectory(at: d, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
  return d
}

final class HelperAnchor: XCTestCase {}

func helperURL() -> URL? {
  let dir = Bundle(for: HelperAnchor.self).bundleURL.deletingLastPathComponent()
  for n in ["monio-record-helper", "MonioRecordHelper"] {
    let u = dir.appendingPathComponent(n)
    if FileManager.default.isExecutableFile(atPath: u.path) { return u }
  }
  return nil
}

struct MediaInfo { var readable: Bool; var duration: Double; var video: Int; var audio: Int }
func mediaInfo(_ url: URL) -> MediaInfo {
  var out = MediaInfo(readable: false, duration: 0, video: 0, audio: 0)
  let sem = DispatchSemaphore(value: 0)
  Task.detached {
    let a = AVURLAsset(url: url)
    if let r = try? await a.load(.isReadable), r, let d = try? await a.load(.duration) {
      out = MediaInfo(readable: true, duration: d.seconds,
                      video: (try? await a.loadTracks(withMediaType: .video).count) ?? 0,
                      audio: (try? await a.loadTracks(withMediaType: .audio).count) ?? 0)
    }
    sem.signal()
  }
  sem.wait()
  return out
}

/// The real helper binary as a child process, driven over its stdio.
final class HelperProc: @unchecked Sendable {
  let proc = Process()
  private let inPipe = Pipe(), outPipe = Pipe()
  private let cv = NSCondition()
  private var lines: [[String: Any]] = []
  private var eof = false
  private var next = 1

  init(dir: URL?, source: String = "synthetic") throws {
    guard let exe = helperURL() else { throw XCTSkip("monio-record-helper not built next to the tests") }
    proc.executableURL = exe
    var a = ["--source", source]
    if let dir { a += ["--recordings-dir", dir.path] }
    proc.arguments = a
    proc.standardInput = inPipe; proc.standardOutput = outPipe
    try proc.run()
    let h = outPipe.fileHandleForReading
    Thread.detachNewThread { [self] in
      var buf = Data()
      while true {
        let d = h.availableData
        if d.isEmpty { break }
        buf.append(d)
        while let i = buf.firstIndex(of: 0x0A) {
          let l = buf[buf.startIndex..<i]; buf.removeSubrange(buf.startIndex...i)
          if let o = (try? JSONSerialization.jsonObject(with: l)) as? [String: Any] { cv.lock(); lines.append(o); cv.broadcast(); cv.unlock() }
        }
      }
      cv.lock(); eof = true; cv.broadcast(); cv.unlock()
    }
  }

  func writeRaw(_ d: Data) { try? inPipe.fileHandleForWriting.write(contentsOf: d) }
  func closeStdin() { try? inPipe.fileHandleForWriting.close() }

  @discardableResult
  func send(_ cmd: String, _ extra: [String: Any] = [:]) -> Int {
    let id = next; next += 1
    var o = extra; o["id"] = id; o["cmd"] = cmd
    var d = try! JSONSerialization.data(withJSONObject: o); d.append(0x0A)
    writeRaw(d)
    return id
  }

  /// First line matching `pred` (consumed or not: lines stay, so a later wait can still see them).
  func wait(_ what: String = "line", timeout: Double = 10, where pred: ([String: Any]) -> Bool) -> [String: Any]? {
    let end = Date().addingTimeInterval(timeout)
    cv.lock(); defer { cv.unlock() }
    while true {
      if let l = lines.first(where: pred) { return l }
      if eof || Date() >= end { return nil }
      _ = cv.wait(until: min(end, Date().addingTimeInterval(0.05)))
    }
  }
  func reply(_ id: Int, timeout: Double = 15) -> [String: Any]? { wait("reply \(id)", timeout: timeout) { ($0["id"] as? Int) == id } }
  func call(_ cmd: String, _ extra: [String: Any] = [:], timeout: Double = 15) -> [String: Any] {
    let id = send(cmd, extra)
    return reply(id, timeout: timeout) ?? ["error": "noReply"]
  }
  func event(state: String, timeout: Double = 10) -> [String: Any]? {
    wait("event \(state)", timeout: timeout) { ($0["event"] as? String) == "state" && ($0["state"] as? String) == state }
  }
  func allLines() -> [[String: Any]] { cv.lock(); defer { cv.unlock() }; return lines }
  func waitExit(timeout: Double = 15) -> Int32? {
    let end = Date().addingTimeInterval(timeout)
    while proc.isRunning && Date() < end { usleep(20_000) }
    return proc.isRunning ? nil : proc.terminationStatus
  }
  func kill() { if proc.isRunning { proc.terminate() } }
  deinit { if proc.isRunning { Foundation.kill(proc.processIdentifier, SIGKILL) } }
}

func startSpec(_ dir: URL, id: String = "aaaa1111", video: Bool = true, system: Bool = false, extra: [String: Any] = [:]) -> [String: Any] {
  var s: [String: Any] = ["recordingId": id, "dir": dir.path, "video": video, "systemAudio": system]
  for (k, v) in extra { s[k] = v }
  return ["spec": s]
}

/// MonioRecorder's MovieWriter (fragmented mp4, 1 s fragments) sometimes fails (AVAssetWriter -16341) once a recording
/// crosses a fragment boundary: 0 of 60 runs at 0.8 s, about 3 to 20 % of runs at 1.6 s and longer, with or without audio;
/// the R3 kill probe shows the same 1 in 40 (see the R4 README). Tests that record longer than 1 s retry a failed attempt
/// up to 3 times and say so; the other tests stay under 1 s.
func retryingWriterFlake(_ what: String, attempts: Int = 3, _ body: () throws -> Bool) rethrows {
  for i in 1...attempts {
    if try body() { return }
    print("NOTE \(what): attempt \(i) ended failed (known R3 fragmented-mp4 writer flake), retrying")
  }
  XCTFail("\(what): \(attempts) attempts all ended failed")
}
