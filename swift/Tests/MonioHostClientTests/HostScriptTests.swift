// G11 batch.script Swift client wrapper tests against a local scripted unix socket host.
import XCTest
import Foundation
import Darwin
@testable import MonioHostClient

enum ScriptedResponse: Sendable {
  case resultJson(String)
  case errorJson(String)
}

/// Scripted unix socket host for `batch.script` client tests.
/// Stores serialized `Data` frames only (no `Any` / `[String: Any]` properties on a `Sendable` type).
final class ScriptedScriptHost: @unchecked Sendable {
  static let serverNonce = "scripted-server-nonce"
  let dir: String
  let token = "scripted-token-0123456789abcdef"
  let hostEpoch = "feedfacefeedface"
  private let lock = NSLock()
  private let listenFd: Int32
  private var closed = false
  private var requests: [Data] = []
  private var responder: @Sendable (Data) -> ScriptedResponse

  init(dir: String, responder: @escaping @Sendable (Data) -> ScriptedResponse) throws {
    self.dir = dir
    self.responder = responder
    try? FileManager.default.removeItem(atPath: dir)
    try FileManager.default.createDirectory(
      atPath: dir, withIntermediateDirectories: true, attributes: [.posixPermissions: 0o700])
    let tokenPath = dir + "/host.token"
    try token.write(toFile: tokenPath, atomically: true, encoding: .utf8)
    chmod(tokenPath, 0o600)

    let fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw MonioHostClientError.io("socket() failed") }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array((dir + "/host.sock").utf8)
    guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else {
      Darwin.close(fd)
      throw MonioHostClientError.io("socket path too long")
    }
    withUnsafeMutableBytes(of: &addr.sun_path) { p in
      for (i, b) in bytes.enumerated() { p[i] = b }
      p[bytes.count] = 0
    }
    let bound = withUnsafePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        bind(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    guard bound == 0, listen(fd, 4) == 0 else {
      Darwin.close(fd)
      throw MonioHostClientError.io("scripted host bind failed")
    }
    chmod(dir + "/host.sock", 0o600)
    self.listenFd = fd
    Thread { [self] in self.acceptLoop() }.start()
  }

  deinit { close() }

  func close() {
    lock.lock()
    let alreadyClosed = closed
    closed = true
    lock.unlock()
    if !alreadyClosed {
      shutdown(listenFd, SHUT_RDWR)
      Darwin.close(listenFd)
    }
  }

  func recordedRequests() -> [Data] {
    lock.lock(); defer { lock.unlock() }
    return requests
  }

  func setResponder(_ next: @escaping @Sendable (Data) -> ScriptedResponse) {
    lock.lock(); responder = next; lock.unlock()
  }

  private func acceptLoop() {
    while true {
      let c = accept(listenFd, nil, nil)
      if c < 0 {
        if errno == EINTR { continue }
        break
      }
      var one: Int32 = 1
      setsockopt(c, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
      serve(c)
    }
  }

  private func serve(_ c: Int32) {
    defer { Darwin.close(c) }
    while let raw = readFrame(c),
          let msg = (try? JSONSerialization.jsonObject(with: raw)) as? [String: Any] {
      let method = msg["method"] as? String ?? ""
      let params = msg["params"] as? [String: Any] ?? [:]
      var reply: [String: Any] = ["jsonrpc": "2.0", "id": msg["id"] ?? ""]
      switch method {
      case "host.challenge":
        reply["result"] = ["serverNonce": Self.serverNonce]
      case "host.hello":
        let clientNonce = params["clientNonce"] as? String ?? ""
        reply["result"] = [
          "major": 0,
          "minor": 2,
          "protocolVersion": "0.2",
          "minClientVersion": "0.1",
          "hostId": hostEpoch,
          "hostEpoch": hostEpoch,
          "features": ["capture.simulated"],
          "limits": [
            "maxFrameBytes": 262144,
            "maxSubscriptionsPerSession": 8,
            "maxInFlightReads": 1,
          ],
          "hostProof": monioProof(
            token: token, label: "host", parts: [clientNonce, Self.serverNonce, hostEpoch]),
        ]
      case "session.open":
        reply["result"] = ["session": "\(hostEpoch).scripted"]
      case "batch.script":
        let paramsData = (try? JSONSerialization.data(withJSONObject: params)) ?? Data()
        lock.lock()
        requests.append(paramsData)
        let currentResponder = responder
        lock.unlock()
        switch currentResponder(paramsData) {
        case .resultJson(let jsonStr):
          let obj = try? JSONSerialization.jsonObject(with: Data(jsonStr.utf8))
          reply["result"] = obj ?? NSNull()
        case .errorJson(let errStr):
          let obj = try? JSONSerialization.jsonObject(with: Data(errStr.utf8))
          reply["error"] = ["code": -32000, "message": "script error", "data": obj ?? [:]]
        }
      default:
        reply["error"] = [
          "code": -32601,
          "message": "unknown",
          "data": [
            "code": "unsupported",
            "stage": method,
            "message": "unknown method",
            "retryable": false,
          ],
        ]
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

final class HostScriptTests: XCTestCase {
  private var dirs: [String] = []
  private var hosts: [ScriptedScriptHost] = []
  private var procs: [Process] = []

  override func tearDown() {
    for p in procs where p.isRunning { p.terminate(); p.waitUntilExit() }
    for h in hosts { h.close() }
    for d in dirs { try? FileManager.default.removeItem(atPath: d) }
    procs = []
    hosts = []
    dirs = []
    super.tearDown()
  }

  private func realHostBinary() throws -> String {
    guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset: real-host script tests are SKIPPED")
    }
    return p
  }

  private func startRealHost(_ dir: String) throws {
    let bin = try realHostBinary()
    let p = Process()
    p.executableURL = URL(fileURLWithPath: bin)
    p.arguments = ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read,window.list"]
    p.standardOutput = FileHandle.nullDevice
    p.standardError = FileHandle.nullDevice
    try p.run()
    procs.append(p)
    for _ in 0..<200 {
      if FileManager.default.fileExists(atPath: dir + "/host.sock"),
         FileManager.default.fileExists(atPath: dir + "/host.token") {
        return
      }
      Thread.sleep(forTimeInterval: 0.05)
    }
    XCTFail("host did not start in \(dir)")
  }

  private func newDir(_ name: String) -> String {
    let base = ProcessInfo.processInfo.environment["TMPDIR"] ?? "/Users/hk/.xross-tmp"
    let d = base + "/mhcs-\(name)-\(getpid())"
    try? FileManager.default.removeItem(atPath: d)
    dirs.append(d)
    return d
  }

  func testRunScriptSerializesOpsAndDecodesVarsBranchAndLoop() throws {
    let payload = """
      {
        "steps": [
          {"ok": true, "method": "targets.list", "result": {"targets": [{"target": "t-1"}]}, "saveAs": "listed"},
          {"ok": true, "method": "targets.pick", "result": {"approved": true}},
          {"ok": true, "method": "host.health", "result": {"status": "ok"}},
          {"ok": true, "method": "host.health", "result": {"status": "ok"}}
        ],
        "vars": {"listed": {"targets": [{"target": "t-1"}]}},
        "executedCalls": 4,
        "stoppedAt": null,
        "stopOnError": false
      }
      """
    let host = try ScriptedScriptHost(dir: newDir("ok")) { _ in .resultJson(payload) }
    hosts.append(host)

    let client = try MonioHostClient.connect(runtimeDir: host.dir, name: "swift-script-ok")
    defer { client.close() }
    _ = try client.openSession()

    let ops: [[String: Any]] = [
      ["op": "call", "method": "targets.list", "saveAs": "listed"],
      [
        "op": "if",
        "var": "listed.targets.0.target",
        "exists": true,
        "then": [
          ["op": "call", "method": "targets.pick", "params": ["target": "$listed.targets.0.target"]],
        ],
        "else": [
          ["op": "call", "method": "host.health"],
        ],
      ],
      [
        "op": "repeat",
        "times": 2,
        "steps": [
          ["op": "call", "method": "host.health"],
        ],
      ],
    ]

    let res = try client.runScript(ops, stopOnError: false, maxSteps: 10)

    // Verify request serialization
    let reqData = try XCTUnwrap(host.recordedRequests().first)
    let sent = try XCTUnwrap(try JSONSerialization.jsonObject(with: reqData) as? [String: Any])
    XCTAssertEqual(sent["stopOnError"] as? Bool, false)
    let maxNum = try XCTUnwrap(sent["maxSteps"] as? NSNumber)
    XCTAssertNotEqual(CFGetTypeID(maxNum), CFBooleanGetTypeID())
    XCTAssertEqual(maxNum.intValue, 10)
    let sentSteps = try XCTUnwrap(sent["steps"] as? [[String: Any]])
    XCTAssertEqual(sentSteps.count, 3)
    XCTAssertEqual(sentSteps[0]["op"] as? String, "call")
    XCTAssertEqual(sentSteps[0]["saveAs"] as? String, "listed")
    XCTAssertEqual(sentSteps[1]["op"] as? String, "if")
    XCTAssertEqual(sentSteps[2]["op"] as? String, "repeat")

    // Verify decoded result
    XCTAssertEqual(res.executedCalls, 4)
    XCTAssertNil(res.stoppedAt)
    XCTAssertFalse(res.stopOnError)
    XCTAssertEqual(res.steps.count, 4)
    XCTAssertEqual(res.steps[0].method, "targets.list")
    XCTAssertEqual(res.steps[0].saveAs, "listed")
    XCTAssertTrue(res.steps[0].isOk)
    XCTAssertNil(res.steps[1].saveAs)
    let listedVar = try XCTUnwrap(res.vars["listed"] as? [String: Any])
    let targetsVar = try XCTUnwrap(listedVar["targets"] as? [[String: Any]])
    XCTAssertEqual(targetsVar.first?["target"] as? String, "t-1")
  }

  func testRunScriptDecodesStepErrorsRpcErrorsAndInvalidation() throws {
    let stepErrPayload = """
      {
        "steps": [
          {"ok": true, "method": "targets.list", "result": {"targets": []}},
          {
            "ok": false,
            "method": "batch.run",
            "saveAs": "nested",
            "error": {
              "code": "badRequest",
              "stage": "batch.script",
              "message": "a batch cannot contain a batch",
              "retryable": false,
              "reason": "nestedBatch"
            }
          }
        ],
        "vars": {},
        "executedCalls": 2,
        "stoppedAt": 1,
        "stopOnError": true
      }
      """
    let host = try ScriptedScriptHost(dir: newDir("err")) { _ in .resultJson(stepErrPayload) }
    hosts.append(host)

    let client = try MonioHostClient.connect(runtimeDir: host.dir, name: "swift-script-err")
    defer { client.close() }
    _ = try client.openSession()

    let res = try client.runScript([
      ["op": "call", "method": "targets.list"],
      ["op": "call", "method": "batch.run", "saveAs": "nested"],
    ])
    XCTAssertTrue(res.stopOnError)
    XCTAssertEqual(res.stoppedAt, 1)
    XCTAssertEqual(res.executedCalls, 2)
    XCTAssertEqual(res.steps.count, 2)
    XCTAssertTrue(res.steps[0].isOk)
    XCTAssertFalse(res.steps[1].isOk)
    XCTAssertEqual(res.steps[1].method, "batch.run")
    XCTAssertEqual(res.steps[1].saveAs, "nested")
    let stepErr = try XCTUnwrap(res.steps[1].hostError)
    XCTAssertEqual(stepErr.code, "badRequest")
    XCTAssertEqual(stepErr.stage, "batch.script")
    XCTAssertEqual(stepErr.reason, "nestedBatch")

    host.setResponder { _ in
      .errorJson("""
        {
          "code": "resourceLimit",
          "stage": "batch.script",
          "message": "too many steps",
          "retryable": false,
          "reason": "tooManySteps"
        }
        """)
    }
    XCTAssertThrowsError(try client.runScript([["op": "call", "method": "targets.list"]], maxSteps: 1)) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.code, "resourceLimit")
      XCTAssertEqual(err?.reason, "tooManySteps")
    }

    client.invalidateForRestart()
    XCTAssertThrowsError(try client.runScript([["op": "call", "method": "targets.list"]])) { e in
      let err = e as? MonioHostError
      XCTAssertEqual(err?.isHostRestarted, true)
    }
  }

  func testRunScriptRejectsBooleanInIntegerReplyFields() throws {
    let badPayload = """
      {
        "steps": [],
        "vars": {},
        "executedCalls": true,
        "stoppedAt": null,
        "stopOnError": true
      }
      """
    let host = try ScriptedScriptHost(dir: newDir("bad")) { _ in .resultJson(badPayload) }
    hosts.append(host)

    let client = try MonioHostClient.connect(runtimeDir: host.dir, name: "swift-script-bad")
    defer { client.close() }
    _ = try client.openSession()

    XCTAssertThrowsError(try client.runScript([["op": "call", "method": "targets.list"]])) { e in
      guard case MonioHostClientError.protocolViolation = e else {
        return XCTFail("expected protocolViolation, got \(e)")
      }
    }
  }

  func testRunScriptAgainstRealSyntheticHost() throws {
    let dir = newDir("real")
    try startRealHost(dir)
    let client = try MonioHostClient.connect(runtimeDir: dir, name: "swift-real-script")
    defer { client.close() }
    _ = try client.openSessionGranted(request: ["metadata.list", "target.select", "window.list"])

    let res = try client.runScript([
      ["op": "call", "method": "targets.list", "saveAs": "listed"],
      [
        "op": "if",
        "var": "listed.targets.0.target",
        "exists": true,
        "then": [
          ["op": "call", "method": "targets.pick", "params": ["target": "$listed.targets.0.target"], "saveAs": "picked"],
        ],
        "else": [
          ["op": "call", "method": "host.health"],
        ],
      ],
      [
        "op": "repeat",
        "times": 2,
        "steps": [
          ["op": "call", "method": "window.list"],
        ],
      ],
    ])
    XCTAssertNil(res.stoppedAt)
    XCTAssertEqual(res.executedCalls, 4)
    XCTAssertEqual(res.steps.count, 4)
    XCTAssertTrue(res.steps.allSatisfy(\.isOk))
    let picked = try XCTUnwrap(res.vars["picked"] as? [String: Any])
    XCTAssertFalse((picked["target"] as? String ?? "").isEmpty)
    XCTAssertFalse((picked["title"] as? String ?? "").isEmpty)
  }
}
