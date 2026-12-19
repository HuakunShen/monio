// monio-display-helper: group `display` provider process for monio-host (`--display-helper PATH`, G7).
// Line JSON over stdio (see DisplayCore.swift). One-shot screenshots only: nothing is captured until a `capture` command
// arrives, nothing is written to disk, and the Screen Recording permission is only read (never requested).
import Foundation

signal(SIGPIPE, SIG_IGN)
let outLock = NSLock()
let binLock = NSLock()

var binaryFd: Int32? = nil
let args = CommandLine.arguments
if let idx = args.firstIndex(of: "--v2-binary-fd"), idx + 1 < args.count, let fd = Int32(args[idx + 1]), fd >= 0 {
  binaryFd = fd
}

func writeAllFD(_ fd: Int32, _ data: Data) throws {
  try data.withUnsafeBytes { p in
    guard let base = p.baseAddress else { return }
    var off = 0
    while off < p.count {
      let n = write(fd, base.advanced(by: off), p.count - off)
      if n <= 0 {
        if n < 0 && errno == EINTR { continue }
        throw HelperError(code: "internal", msg: "binary pipe write failed")
      }
      off += n
    }
  }
}

let binarySend: ((UInt64, Data) throws -> Void)? = binaryFd.map { fd in
  return { reqId, payload in
    guard payload.count <= Int(UInt32.max) else {
      throw HelperError(code: "resourceLimit", msg: "payload exceeds 4 GiB header", reason: "maxBytesExceeded")
    }
    var hdr = Data()
    hdr.append(contentsOf: [0x4D, 0x44, 0x53, 0x32]) // "MDS2"
    var ridBE = reqId.bigEndian
    withUnsafeBytes(of: &ridBE) { hdr.append(contentsOf: $0) }
    hdr.append(contentsOf: [0, 0, 0, 0]) // status=0, reserved=0,0,0
    var lenBE = UInt32(payload.count).bigEndian
    withUnsafeBytes(of: &lenBE) { hdr.append(contentsOf: $0) }

    binLock.lock()
    defer { binLock.unlock() }
    try writeAllFD(fd, hdr)
    try writeAllFD(fd, payload)
  }
}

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
  },
  binarySend: binarySend)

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
