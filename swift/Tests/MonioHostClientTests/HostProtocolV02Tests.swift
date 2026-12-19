// Protocol 0.2 client behaviour: hostId pinning, protocolVersion at session.open, typed hostRestarted and
// versionMismatch. Real-host tests need MONIO_HOST_BIN; the scripted-host tests answer the handshake themselves.
import XCTest
import Foundation
import Darwin
@testable import MonioHostClient

/// A scripted host on a private unix socket: answers the handshake, records `session.open` params, and can refuse it.
final class ScriptedHost: @unchecked Sendable {
  static let serverNonce = "scripted-server-nonce"
  let dir: String
  let token = "scripted-token-0123456789abcdef"
  let hostEpoch: String
  private let hello: [String: Any]
  private let openError: [String: Any]?
  private let lock = NSLock()
  private var opens: [[String: Any]] = []

  init(dir: String, hostEpoch: String = "feedfacefeedface", hello: [String: Any], sessionOpenError: [String: Any]? = nil) throws {
    self.dir = dir
    self.hostEpoch = hostEpoch
    self.hello = hello
    self.openError = sessionOpenError
    try? FileManager.default.removeItem(atPath: dir)
    try FileManager.default.createDirectory(atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    let tokenPath = dir + "/host.token"
    try token.write(toFile: tokenPath, atomically: true, encoding: .utf8)
    chmod(tokenPath, 0o600)
    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw MonioHostClientError.io("socket() failed") }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array((dir + "/host.sock").utf8)
    withUnsafeMutableBytes(of: &addr.sun_path) { p in
      for (i, b) in bytes.enumerated() { p[i] = b }
      p[bytes.count] = 0
    }
    let bound = withUnsafePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard bound == 0, listen(fd, 4) == 0 else { throw MonioHostClientError.io("scripted host bind failed") }
    chmod(dir + "/host.sock", 0o600)
    Thread { [self] in self.acceptLoop(fd) }.start()
  }

  /// Every `session.open` params object the scripted host received.
  var opensSeen: [[String: Any]] {
    lock.lock(); defer { lock.unlock() }
    return opens
  }

  private func acceptLoop(_ fd: Int32) {
    while true {
      let c = accept(fd, nil, nil)
      if c < 0 { if errno == EINTR { continue }; break }
      var one: Int32 = 1
      setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
      serve(c)
    }
  }

  private func serve(_ c: Int32) {
    defer { Darwin.close(c) }
    while let raw = readFrame(c), let msg = (try? JSONSerialization.jsonObject(with: raw)) as? [String: Any] {
      let method = msg["method"] as? String ?? ""
      let params = msg["params"] as? [String: Any] ?? [:]
      var reply: [String: Any] = ["jsonrpc": "2.0", "id": msg["id"] ?? ""]
      switch method {
      case "host.challenge":
        reply["result"] = ["serverNonce": Self.serverNonce]
      case "host.hello":
        var h = hello
        h["hostEpoch"] = hostEpoch
        h["features"] = ["capture.simulated"]
        h["hostProof"] = monioProof(token: token, label: "host",
                                    parts: [params["clientNonce"] as? String ?? "", Self.serverNonce, hostEpoch])
        reply["result"] = h
      case "session.open":
        lock.lock(); opens.append(params); lock.unlock()
        if let e = openError {
          reply["error"] = ["code": -32000, "message": "refused", "data": e]
        } else {
          reply["result"] = ["session": "\(hostEpoch).scripted"]
        }
      default:
        reply["error"] = ["code": -32601, "message": "unknown", "data": [
          "code": "unsupported", "stage": method, "message": "unknown method", "retryable": false]]
      }
      writeFrame(c, reply)
    }
  }

  private func readFrame(_ c: Int32) -> Data? {
    guard let h = readBytes(c, 4) else { return nil }
    let n = h.reduce(0) { ($0 << 8) | Int($1) }
    guard n > 0, n <= 256 * 1024 else { return nil }
    return readBytes(c, n)
  }

  private func readBytes(_ c: Int32, _ n: Int) -> Data? {
    var out = Data(count: n)
    var off = 0
    while off < n {
      let r = out.withUnsafeMutableBytes { read(c, $0.baseAddress! + off, n - off) }
      if r < 0 && errno == EINTR { continue }
      if r <= 0 { return nil }
      off += r
    }
    return out
  }

  private func writeFrame(_ c: Int32, _ obj: [String: Any]) {
    guard let body = try? JSONSerialization.data(withJSONObject: obj) else { return }
    var len = UInt32(body.count).bigEndian
    let all = Data(bytes: &len, count: 4) + body
    all.withUnsafeBytes { p in
      var off = 0
      while off < all.count {
        let w = write(c, p.baseAddress! + off, all.count - off)
        if w <= 0 { return }
        off += w
      }
    }
  }
}

private func currentHello(minClient: String = "0.1", protocolVersion: String = "0.2", withHostId: Bool = true) -> [String: Any] {
  var h: [String: Any] = ["major": 0, "minor": 2, "protocolVersion": protocolVersion,
                          "minClientVersion": minClient, "limits": ["maxFrameBytes": 262144,
                          "maxSubscriptionsPerSession": 8, "maxInFlightReads": 1]]
  if withHostId { h["hostId"] = "feedfacefeedface" }
  return h
}

final class HostProtocolV02Tests: XCTestCase {
  private var procs: [Process] = []
  private var dirs: [String] = []

  override func tearDown() {
    for p in procs where p.isRunning { p.terminate(); p.waitUntilExit() }
    for d in dirs { try? FileManager.default.removeItem(atPath: d) }
    procs = []; dirs = []
    super.tearDown()
  }

  private func hostBinary() throws -> String {
    guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset: real-host protocol tests are SKIPPED")
    }
    return p
  }

  /// Short unique dir under the Mac data volume (the unix socket path is limited to 104 bytes).
  private func newDir(_ name: String) -> String {
    let base = ProcessInfo.processInfo.environment["TMPDIR"] ?? "/Users/hk/.xross-tmp"
    let d = base + "/mhc02-\(name)-\(getpid())"
    try? FileManager.default.removeItem(atPath: d)
    dirs.append(d)
    return d
  }

  /// Starts a real `monio-host --synthetic` child on `dir` and waits for its socket and token file.
  private func startHost(_ dir: String) throws {
    let bin = try hostBinary()
    let p = Process()
    p.executableURL = URL(fileURLWithPath: bin)
    p.arguments = ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read"]
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    try p.run()
    procs.append(p)
    for _ in 0..<200 {
      if FileManager.default.fileExists(atPath: dir + "/host.sock"), FileManager.default.fileExists(atPath: dir + "/host.token") { return }
      Thread.sleep(forTimeInterval: 0.05)
    }
    XCTFail("host did not start in \(dir)")
  }

  private func assertHostRestarted(_ e: Error, file: StaticString = #filePath, line: UInt = #line) {
    let err = e as? MonioHostError
    XCTAssertEqual(err?.code, "stopped", file: file, line: line)
    XCTAssertEqual(err?.reason, "hostRestarted", file: file, line: line)
    XCTAssertEqual(err?.isHostRestarted, true, file: file, line: line)
  }

  // MARK: real host

  func testHostIdIsStableWithinOneHostAndVersionIsExposed() throws {
    let dir = newDir("a")
    try startHost(dir)
    let c1 = try MonioHostClient.connect(runtimeDir: dir, name: "a1")
    let c2 = try MonioHostClient.connect(runtimeDir: dir, name: "a2")
    defer { c1.close(); c2.close() }
    XCTAssertEqual(c1.hostId.count, 16)
    XCTAssertTrue(c1.hostId.allSatisfy { $0.isHexDigit && !$0.isUppercase })
    XCTAssertEqual(c1.hostId, c2.hostId)
    XCTAssertEqual(c1.hostVersion, "0.3")
  }

  func testPinnedConnectToAnotherHostIdIsHostRestarted() throws {
    let dir = newDir("e")
    try startHost(dir)
    XCTAssertThrowsError(try MonioHostClient.connect(runtimeDir: dir, name: "e", expectedHostId: "0123456789abcdef")) { e in
      self.assertHostRestarted(e)
    }
  }

  func testSessionMintedByEarlierHostIsHostRestartedOnNewHost() throws {
    let dirA = newDir("f1")
    try startHost(dirA)
    let a = try MonioHostClient.connect(runtimeDir: dirA, name: "f1")
    let session = try a.openSession()
    a.close()
    procs[0].terminate()
    procs[0].waitUntilExit()
    let dirB = newDir("f2")
    try startHost(dirB)
    let b = try MonioHostClient.connect(runtimeDir: dirB, name: "f2")
    defer { b.close() }
    XCTAssertNotEqual(b.hostId, session.components(separatedBy: ".").first)
    XCTAssertThrowsError(try b.call("session.stop", ["session": session])) { e in
      self.assertHostRestarted(e)
    }
  }

  // MARK: scripted host

  func testOpenSessionSendsPinnedHostIdAndProtocolVersion() throws {
    let s = try ScriptedHost(dir: newDir("b"), hello: currentHello())
    let c = try MonioHostClient.connect(runtimeDir: s.dir, name: "b")
    defer { c.close() }
    XCTAssertEqual(c.hostId, "feedfacefeedface")
    _ = try c.openSession()
    let p = try XCTUnwrap(s.opensSeen.first, "session.open was not sent")
    XCTAssertEqual(p["hostId"] as? String, "feedfacefeedface")
    XCTAssertEqual(p["protocolVersion"] as? String, "0.3")
    // A6.2: 0.3 client refuses data channels locally against a 0.2 host lacking data.attach.connKey.v1.
    XCTAssertThrowsError(try c.openDataChannel(subscription: "sub-1")) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.code, "unsupported")
      XCTAssertEqual(err?.reason, "versionMismatch")
    }
  }

  func testFutureMinClientVersionIsRefusedLocallyBeforeAnySession() throws {
    let s = try ScriptedHost(dir: newDir("c"), hello: currentHello(minClient: "0.4", protocolVersion: "0.4"))
    XCTAssertThrowsError(try MonioHostClient.connect(runtimeDir: s.dir, name: "c")) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.code, "unsupported")
      XCTAssertEqual(err?.reason, "versionMismatch")
      XCTAssertEqual(err?.isVersionMismatch, true)
    }
    XCTAssertTrue(s.opensSeen.isEmpty, "no session.open may be sent to a host that needs a newer client")
  }

  func testMajorBumpInMinClientVersionIsRefusedLocally() throws {
    let s = try ScriptedHost(dir: newDir("c2"), hello: currentHello(minClient: "1.0"))
    XCTAssertThrowsError(try MonioHostClient.connect(runtimeDir: s.dir, name: "c2")) { e in
      XCTAssertEqual((e as? MonioHostError)?.reason, "versionMismatch")
    }
    XCTAssertTrue(s.opensSeen.isEmpty)
  }

  func testOldHostWithoutHostIdPinsItsEpoch() throws {
    let hello: [String: Any] = ["major": 0, "minor": 1, "features": []]
    let s = try ScriptedHost(dir: newDir("d"), hello: hello)
    let c = try MonioHostClient.connect(runtimeDir: s.dir, name: "d")
    defer { c.close() }
    XCTAssertEqual(c.hostId, s.hostEpoch)
  }

  func testUnknownCapabilityReasonIsDecoded() throws {
    let err: [String: Any] = ["code": "unsupported", "stage": "session.open", "message": "denied",
                              "retryable": false, "reason": "unknownCapability", "effect": "none"]
    let s = try ScriptedHost(dir: newDir("g"), hello: currentHello(), sessionOpenError: err)
    let c = try MonioHostClient.connect(runtimeDir: s.dir, name: "g")
    defer { c.close() }
    XCTAssertThrowsError(try c.openSessionGranted(request: ["future.capability"])) { e in
      XCTAssertEqual((e as? MonioHostError)?.reason, "unknownCapability")
      XCTAssertEqual((e as? MonioHostError)?.code, "unsupported")
    }
  }
}
