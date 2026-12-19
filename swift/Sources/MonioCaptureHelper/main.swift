// monio-capture-helper: the macOS capture provider process for monio-host (stdio protocol).
// stdin: one JSON command per line: {"cmd":"list"} | {"cmd":"start","id":"123","fps":30} | {"cmd":"stop","id":"123"}
// stdout: a JSON header line, then `len` raw bytes when the header has "len":
//   {"t":"list","windows":[{"id","app","title","w","h"}]}  {"t":"frame","id","seq","w","h","len"}+PNG
//   {"t":"error","id","msg"}  {"t":"stopped","id","msg"}
// Frames are PNG, downscaled until they fit `maxBytes` (the host frame limit is 256 KiB and
// base64 inflates by a third). With `--full` frames are not downscaled and are meant for the data channel.
// Never prompts: Screen Recording must already be granted to the process that launches this.
import AppKit
import CoreImage
import Foundation
import MonioCapture
import MonioConsent

_ = NSApplication.shared
let outLock = NSLock()
func emit(_ header: [String: Any], payload: Data? = nil) {
  var h = header
  if let p = payload { h["len"] = p.count }
  guard let d = try? JSONSerialization.data(withJSONObject: h) else { return }
  outLock.lock()
  FileHandle.standardOutput.write(d + Data([10]) + (payload ?? Data()))
  outLock.unlock()
}

// `--full`: full-resolution frames (no downscale), for the host's data channel. Default keeps the
// control-channel limit.
let full = CommandLine.arguments.contains("--full")
// `--jpeg`: JPEG frames (q 0.7) instead of PNG; far cheaper for live media. The host reports format image/jpeg.
let jpeg = CommandLine.arguments.contains("--jpeg")
let maxBytes = full ? 24_000_000 : 150_000
let ctx = CIContext()
func png(_ buf: CVPixelBuffer) -> (Data, Int, Int)? {
  let ci = CIImage(cvPixelBuffer: buf)
  var scale = full ? 1.0 : min(1.0, 960.0 / Double(max(Int(ci.extent.width), 1)))
  for _ in 0..<6 {
    let img = ci.transformed(by: CGAffineTransform(scaleX: scale, y: scale))
    let enc: Data? = jpeg
      ? ctx.jpegRepresentation(of: img, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!, options: [kCGImageDestinationLossyCompressionQuality as CIImageRepresentationOption: 0.7])
      : ctx.pngRepresentation(of: img, format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!)
    if let d = enc, d.count <= maxBytes
    {
      return (d, Int(img.extent.width), Int(img.extent.height))
    }
    scale *= 0.7
  }
  return nil
}

final class Streams: @unchecked Sendable {
  private var m: [String: (gen: Int, s: MonioWindowStream)] = [:]
  private let l = NSLock()
  func set(_ id: String, _ gen: Int, _ s: MonioWindowStream) -> MonioWindowStream? { l.lock(); defer { l.unlock() }; let old = m[id]?.s; m[id] = (gen, s); return old }
  /// Remove and return the stream for `id`; when `gen` is given, only if it is that start's stream.
  func take(_ id: String, gen: Int? = nil) -> MonioWindowStream? {
    l.lock(); defer { l.unlock() }
    guard let e = m[id], gen == nil || e.gen == gen else { return nil }
    m[id] = nil
    return e.s
  }
}
let streams = Streams()

// One shared system-audio capture (the host starts it on the first audio subscriber, stops it on the last).
final class AudioSlot: @unchecked Sendable {
  private var cur: (gen: Int, a: HelperAudio)?
  private let l = NSLock()
  func swap(_ n: (gen: Int, a: HelperAudio)?) -> HelperAudio? { l.lock(); defer { l.unlock() }; let o = cur?.a; cur = n; return o }
  func take(gen: Int?) -> HelperAudio? {
    l.lock(); defer { l.unlock() }
    guard let c = cur, gen == nil || c.gen == gen else { return nil }
    cur = nil
    return c.a
  }
}
let audioSlot = AudioSlot()

func handle(_ line: String) async {
  guard let d = line.data(using: .utf8), let cmd = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any] else { return }
  switch cmd["cmd"] as? String {
  case "list":
    do {
      let ws = try await MonioCapture.listWindows()
      emit(["t": "list", "windows": ws.map {
        ["id": String($0.windowID), "app": $0.app, "title": $0.title,
         "w": Int($0.frame.width), "h": Int($0.frame.height)] as [String: Any]
      }])
    } catch { emit(["t": "error", "id": "", "msg": "\(error)"]) }
  case "permission":
    // Read-only preflight of the helper process itself; never prompts.
    let cap = (cmd["capability"] as? String) ?? ""
    if let d = try? JSONEncoder().encode(MonioConsent.check(cap)),
      let o = try? JSONSerialization.jsonObject(with: d)
    {
      emit(["t": "permission", "capability": cap, "status": o])
    }
  case "start":
    guard let id = cmd["id"] as? String, let wid = UInt32(id) else { return emit(["t": "error", "id": "", "msg": "bad id"]) }
    let fps = (cmd["fps"] as? Int) ?? 30
    let gen = (cmd["gen"] as? Int) ?? 0
    if let old = streams.take(id) { await old.stop() }  // never leave an earlier stream orphaned
    let s = MonioWindowStream()
    do {
      try await s.start(
        windowID: wid, maxFps: fps,
        onIdle: { emit(["t": "idle", "id": id, "gen": gen]) },
        onStop: { msg in emit(["t": "stopped", "id": id, "gen": gen, "msg": msg]) }
      ) { f in
        guard let (d, w, h) = png(f.buffer) else { return emit(["t": "error", "id": id, "gen": gen, "msg": "frame too large to encode"]) }
        emit(["t": "frame", "id": id, "gen": gen, "seq": f.seq, "w": w, "h": h], payload: d)
      }
      if let old = streams.set(id, gen, s) { await old.stop() }
    } catch { emit(["t": "stopped", "id": id, "gen": gen, "msg": "\(error)"]) }
  case "audio_start":
    let gen = (cmd["gen"] as? Int) ?? 0
    if let old = audioSlot.swap(nil) { await old.stop() }  // never leave an earlier audio capture running
    let a = HelperAudio(gen: gen) { h, p in emit(h, payload: p) }
    do {
      _ = audioSlot.swap((gen, a))
      try await a.start()
      emit(["t": "audio_started", "gen": gen])
    } catch {
      _ = audioSlot.take(gen: gen)
      await a.stop()
      emit(["t": "audio_error", "gen": gen, "msg": "\(error.localizedDescription)"])
    }
  case "audio_stop":
    if let a = audioSlot.take(gen: cmd["gen"] as? Int) { await a.stop() }
  case "stop":
    // A stop for an older start (generation mismatch) must not stop a newer stream of the same window.
    if let id = cmd["id"] as? String, let s = streams.take(id, gen: cmd["gen"] as? Int) { await s.stop() }
  default:
    emit(["t": "error", "id": "", "msg": "unknown command"])
  }
}

// Commands run strictly in order on ONE task: a stop can never overtake the start it follows.
let (commands, cont) = AsyncStream<String>.makeStream()
Task { for await line in commands { await handle(line) } }
// Read commands on a plain thread. EOF on stdin means the host is gone: exit.
let reader = Thread {
  while let line = readLine() {
    cont.yield(line)
  }
  exit(0)
}
reader.start()
RunLoop.main.run()
