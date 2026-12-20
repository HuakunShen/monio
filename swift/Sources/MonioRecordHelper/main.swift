// monio-record-helper: group `record` provider process for monio-host (`--record-helper PATH`, slice R4).
//   monio-record-helper --recordings-dir ABS_DIR [--source synthetic|screen|window]
// Line JSON over stdio (see HelperCore.swift). SOURCES: synthetic, and (R5) screen|window via ScreenCaptureKit plus the mic;
// permission state is only read, never requested. Never records before a `start` command; finalizes on stop, stdin close, SIGTERM.
// One recording per helper process: the host spawns it lazily at `record.start` and ends it after the recording.
import Foundation

var sourceName = "synthetic"
var launchDir: String?
var workerV2 = false
var args = CommandLine.arguments.dropFirst().makeIterator()
while let a = args.next() {
  switch a {
  case "--source": sourceName = args.next() ?? ""
  case "--recordings-dir": launchDir = args.next()
  case "--worker-v2": workerV2 = true
  default: FileHandle.standardError.write(Data("monio-record-helper: unknown argument \(a)\n".utf8)); exit(2)
  }
}
guard let source = HelperSource(rawValue: sourceName) else {
  FileHandle.standardError.write(Data("monio-record-helper: --source must be synthetic|screen|window\n".utf8)); exit(2)
}

signal(SIGPIPE, SIG_IGN)  // a closed stdout must not kill the helper before it finalizes
signal(SIGTERM, SIG_IGN)
let outLock = NSLock()
let sendData: @Sendable (Data) -> Void = { d in
  outLock.lock(); defer { outLock.unlock() }
  d.withUnsafeBytes { p in
    var off = 0
    while off < p.count {
      let n = write(1, p.baseAddress!.advanced(by: off), p.count - off)
      if n <= 0 { if n < 0 && errno == EINTR { continue }; return }
      off += n
    }
  }
}

/// Runs the main run loop on the real main thread (unlike `dispatchMain()`), because the pointer sampler reads the
/// cursor shape with AppKit on the main queue. The process ends through `exit` in the reader or signal handlers.
func runMainLoop() -> Never {
  while true { CFRunLoopRun() }
}

if workerV2 {
  let worker = RecordWorkerCore(defaultSource: source, launchDir: launchDir, send: sendData)
  let term = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global())
  term.setEventHandler { worker.shutdown(reason: "hostExit"); exit(0) }
  term.resume()

  let reader = Thread {
    var splitter = LineSplitter()
    var buf = [UInt8](repeating: 0, count: 16 * 1024)
    while true {
      let n = read(0, &buf, buf.count)
      if n < 0 && errno == EINTR { continue }
      if n <= 0 { break }
      for item in splitter.feed(Data(buf[0..<n])) {
        switch item {
        case .line(let l): worker.handle(line: l)
        case .tooLong: worker.lineTooLong()
        }
      }
    }
    worker.shutdown(reason: "hostExit")
    exit(0)
  }
  reader.stackSize = 1 << 20
  reader.start()
  runMainLoop()
}

let core = RecordHelperCore(source: source, launchDir: launchDir, send: sendData)

let term = DispatchSource.makeSignalSource(signal: SIGTERM, queue: .global())
term.setEventHandler { core.shutdown(reason: "hostExit"); exit(0) }
term.resume()

let reader = Thread {
  var splitter = LineSplitter()
  var buf = [UInt8](repeating: 0, count: 16 * 1024)
  while true {
    let n = read(0, &buf, buf.count)
    if n < 0 && errno == EINTR { continue }
    if n <= 0 { break }
    for item in splitter.feed(Data(buf[0..<n])) {
      switch item {
      case .line(let l): core.handle(line: l)
      case .tooLong: core.lineTooLong()
      }
    }
  }
  // stdin closed: the host is gone (or finished). Finalize what exists, then exit.
  core.shutdown(reason: "hostExit")
  exit(0)
}
reader.stackSize = 1 << 20
reader.start()
runMainLoop()
