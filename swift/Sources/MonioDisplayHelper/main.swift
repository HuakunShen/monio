// monio-display-helper: group `display` provider process for monio-host (`--display-helper PATH`, G7).
// Line JSON over stdio (see DisplayCore.swift). One-shot screenshots only: nothing is captured until a `capture` command
// arrives, nothing is written to disk, and the Screen Recording permission is only read (never requested).
import Foundation

signal(SIGPIPE, SIG_IGN)
let outLock = NSLock()
let core = DisplayHelperCore(
  capturer: makeSystemCapturer(), permission: SystemScreenPermission(), encoder: ImageIOEncoder(),
  send: { d in
    outLock.lock(); defer { outLock.unlock() }
    d.withUnsafeBytes { p in
      var off = 0
      while off < p.count {
        let n = write(1, p.baseAddress!.advanced(by: off), p.count - off)
        if n <= 0 { if n < 0 && errno == EINTR { continue }; return }
        off += n
      }
    }
  })

var splitter = LineSplitter()
var buf = [UInt8](repeating: 0, count: 16 * 1024)
while true {
  let n = read(0, &buf, buf.count)
  if n < 0 && errno == EINTR { continue }
  if n <= 0 { break }  // host gone: exit
  for item in splitter.feed(Data(buf[0..<n])) {
    switch item {
    case .line(let l): core.handle(line: l)
    case .tooLong: core.lineTooLong()
    }
  }
}
