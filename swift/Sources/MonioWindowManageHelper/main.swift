// monio-window-manage-helper: group `window` manage provider process for monio-host on macOS (`--window-manage-helper PATH`).
// Line JSON over stdio (see WindowManageCore.swift). Only checks read-only AXIsProcessTrusted() and never prompts.
import Foundation

signal(SIGPIPE, SIG_IGN)
let outLock = NSLock()
let router = WindowManageRouter(
  backend: AXWindowManageBackend(),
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
