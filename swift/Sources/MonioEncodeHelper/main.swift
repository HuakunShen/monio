// monio-encode-helper: group `encode` provider process for monio-host (G16).
// Line JSON over stdio (see EncodeCore.swift). Encodes frames with VideoToolbox H.264; requires no OS permissions.
import Foundation

signal(SIGPIPE, SIG_IGN)
let outLock = NSLock()
let encoder = VideoToolboxH264Encoder()
let router = EncodeRouter(
  encoder: encoder,
  send: { data in
    outLock.lock()
    defer { outLock.unlock() }
    data.withUnsafeBytes { ptr in
      guard let base = ptr.baseAddress else { return }
      var offset = 0
      while offset < ptr.count {
        let written = write(STDOUT_FILENO, base.advanced(by: offset), ptr.count - offset)
        if written <= 0 {
          if written < 0 && errno == EINTR { continue }
          return
        }
        offset += written
      }
    }
  }
)

var splitter = LineSplitter()
var buf = [UInt8](repeating: 0, count: 16 * 1024)
while true {
  let n = read(STDIN_FILENO, &buf, buf.count)
  if n < 0 && errno == EINTR { continue }
  if n <= 0 { break }
  for item in splitter.feed(Data(buf[0..<n])) {
    switch item {
    case .line(let line): router.handle(line: line)
    case .tooLong: router.lineTooLong()
    }
  }
}

if encoder.isRunning {
  try? encoder.stop()
}
