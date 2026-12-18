// EmbeddedHostDemo: a UI-less embedder (design 19 §3.1, step X2 / test T1).
//
// Launched as Contents/MacOS/EmbeddedHostDemo (never through `open`). It:
//  1. creates a private runtime dir under <tmpBase>/embed-<pid> (0700, short path for the unix socket),
//  2. spawns Contents/Helpers/monio-host itself as a child with the token on an inherited pipe (fd 3),
//     plus --require-challenge, an anchored --peer-requirement and --helper Contents/Helpers/monio-capture-helper,
//  3. connects as a client (challenge handshake, HMAC proofs; same framing as swift/MonioHostClient),
//  4. calls host.describe and permissions.check(screen.read) and prints them as JSON lines (stdout + log file),
//  5. never calls capture unless OWNER_GRANTED=1 AND permissions.check already reports "granted",
//  6. kills the host child and removes the runtime dir on exit, including SIGTERM and SIGINT.
// It never answers or triggers a permission prompt. Nothing here calls a prompting API.
import Foundation
import CryptoKit
import Darwin

struct DemoError: Error, CustomStringConvertible {
  let msg: String
  var description: String { msg }
}

// MARK: configuration

let env = ProcessInfo.processInfo.environment
let tmpBase = env["EMBED_TMP_BASE"] ?? (NSHomeDirectory() + "/.xross-tmp")
let ownerGranted = env["OWNER_GRANTED"] == "1"
let myPid = getpid()
let runtimeDir = "\(tmpBase)/embed-\(myPid)"
let logPath = "\(tmpBase)/embed-\(myPid).log"
let hostLogPath = "\(tmpBase)/embed-\(myPid).host.log"
let clientName = "embedded-host-demo"
let peerRequirement = "anchor apple generic and identifier \"one.monio.embedded-host-demo\""
let exeURL = (Bundle.main.executableURL ?? URL(fileURLWithPath: CommandLine.arguments[0])).resolvingSymlinksInPath()
let helpersDir = exeURL.deletingLastPathComponent().deletingLastPathComponent().appendingPathComponent("Helpers").path
let hostBin = helpersDir + "/monio-host"
let helperBin = helpersDir + "/monio-capture-helper"

// MARK: output (stdout and the log file, one JSON object per line)

let outLock = NSLock()

func appendToFile(_ path: String, _ data: Data) {
  if !FileManager.default.fileExists(atPath: path) {
    FileManager.default.createFile(atPath: path, contents: nil, attributes: [.posixPermissions: 0o600])
  }
  if let h = FileHandle(forWritingAtPath: path) {
    h.seekToEndOfFile()
    h.write(data)
    try? h.close()
  }
}

func emit(_ step: String, _ fields: [String: Any] = [:]) {
  var obj = fields
  obj["step"] = step
  obj["pid"] = Int(myPid)
  obj["ts"] = Date().timeIntervalSince1970
  var line: Data
  if JSONSerialization.isValidJSONObject(obj), let d = try? JSONSerialization.data(withJSONObject: obj, options: [.sortedKeys]) {
    line = d
  } else {
    line = Data("{\"step\":\"\(step)\",\"error\":\"not serialisable\"}".utf8)
  }
  line.append(0x0a)
  outLock.lock()
  FileHandle.standardOutput.write(line)
  appendToFile(logPath, line)
  outLock.unlock()
}

// MARK: helpers

func randomHex(_ n: Int) -> String {
  var b = [UInt8](repeating: 0, count: n)
  arc4random_buf(&b, n)
  return b.map { String(format: "%02x", $0) }.joined()
}

/// HMAC-SHA256 over labelled, length-prefixed parts (same construction as monio-native-core `proof`).
func proof(token: String, label: String, parts: [String]) -> String {
  var h = HMAC<SHA256>(key: SymmetricKey(data: Data(token.utf8)))
  for p in [label] + parts {
    let b = Data(p.utf8)
    var len = UInt32(b.count).bigEndian
    h.update(data: Data(bytes: &len, count: 4))
    h.update(data: b)
  }
  return h.finalize().map { String(format: "%02x", $0) }.joined()
}

func constantTimeEqual(_ a: String, _ b: String) -> Bool {
  let x = Array(a.utf8), y = Array(b.utf8)
  guard x.count == y.count else { return false }
  var d: UInt8 = 0
  for i in 0..<x.count { d |= x[i] ^ y[i] }
  return d == 0
}

// MARK: framed JSON-RPC over the host's unix socket

final class Wire {
  private var fd: Int32 = -1
  private var next = 1

  init(path: String) throws {
    fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw DemoError(msg: "socket() failed") }
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    guard bytes.count < MemoryLayout.size(ofValue: addr.sun_path) else {
      Darwin.close(fd); throw DemoError(msg: "socket path too long")
    }
    withUnsafeMutableBytes(of: &addr.sun_path) { p in
      for (i, b) in bytes.enumerated() { p[i] = b }
      p[bytes.count] = 0
    }
    let rc = withUnsafePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) {
        connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size))
      }
    }
    guard rc == 0 else {
      let e = errno
      Darwin.close(fd); fd = -1
      throw DemoError(msg: "connect failed errno=\(e)")
    }
  }

  func close() {
    if fd >= 0 { Darwin.shutdown(fd, SHUT_RDWR); Darwin.close(fd); fd = -1 }
  }

  private func writeAll(_ d: Data) throws {
    var off = 0
    try d.withUnsafeBytes { (p: UnsafeRawBufferPointer) in
      while off < d.count {
        let n = write(fd, p.baseAddress! + off, d.count - off)
        if n < 0 && errno == EINTR { continue }
        if n <= 0 { throw DemoError(msg: "write failed") }
        off += n
      }
    }
  }

  private func readExact(_ n: Int) throws -> Data {
    var out = Data(count: n)
    var off = 0
    try out.withUnsafeMutableBytes { (p: UnsafeMutableRawBufferPointer) in
      while off < n {
        let r = read(fd, p.baseAddress! + off, n - off)
        if r < 0 && errno == EINTR { continue }
        if r <= 0 { throw DemoError(msg: "connection closed") }
        off += r
      }
    }
    return out
  }

  func call(_ method: String, _ params: [String: Any] = [:]) throws -> Any {
    let id = String(next); next += 1
    let body = try JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": id, "method": method, "params": params])
    guard body.count <= 256 * 1024 else { throw DemoError(msg: "request too large") }
    var len = UInt32(body.count).bigEndian
    try writeAll(Data(bytes: &len, count: 4) + body)
    let h = try readExact(4)
    let n = Int(UInt32(h[0]) << 24 | UInt32(h[1]) << 16 | UInt32(h[2]) << 8 | UInt32(h[3]))
    guard n > 0, n <= 256 * 1024 else { throw DemoError(msg: "illegal frame length \(n)") }
    let obj = try JSONSerialization.jsonObject(with: try readExact(n), options: [.fragmentsAllowed])
    guard let msg = obj as? [String: Any], "\(msg["id"] ?? "")" == id else { throw DemoError(msg: "id mismatch or malformed frame") }
    if let err = msg["error"] {
      throw DemoError(msg: "rpc \(method) error: \(err)")
    }
    return msg["result"] ?? NSNull()
  }
}

/// Challenge handshake with the token that arrived over fd 3. The token never crosses the socket.
func handshake(_ w: Wire, token: String) throws -> [String: Any] {
  guard let ch = try w.call("host.challenge") as? [String: Any], let sn = ch["serverNonce"] as? String else {
    throw DemoError(msg: "no serverNonce")
  }
  let cn = randomHex(32)
  guard let h = try w.call("host.hello", [
    "major": 0, "minor": 1, "clientName": clientName, "clientNonce": cn,
    "proof": proof(token: token, label: "client", parts: [sn, cn, clientName]),
  ]) as? [String: Any], let epoch = h["hostEpoch"] as? String else {
    throw DemoError(msg: "bad hello")
  }
  let want = proof(token: token, label: "host", parts: [cn, sn, epoch])
  guard constantTimeEqual(want, String(describing: h["hostProof"] ?? "")) else {
    throw DemoError(msg: "host failed to prove it holds the token")
  }
  return h
}

// MARK: host child

var hostPid: pid_t = 0
var wireRef: Wire?
var keepAlive: [DispatchSourceSignal] = []

/// Spawn monio-host with the read end of a pipe as fd 3 (token) and stdout/stderr to the host log file.
func spawnHost(args: [String], tokenReadFd: Int32) throws -> pid_t {
  var fa: posix_spawn_file_actions_t? = nil
  guard posix_spawn_file_actions_init(&fa) == 0 else { throw DemoError(msg: "file actions init") }
  defer { posix_spawn_file_actions_destroy(&fa) }
  guard posix_spawn_file_actions_adddup2(&fa, tokenReadFd, 3) == 0 else { throw DemoError(msg: "adddup2 fd3") }
  guard posix_spawn_file_actions_addopen(&fa, 1, hostLogPath, O_WRONLY | O_CREAT | O_APPEND, 0o600) == 0 else {
    throw DemoError(msg: "addopen host log")
  }
  guard posix_spawn_file_actions_adddup2(&fa, 1, 2) == 0 else { throw DemoError(msg: "adddup2 stderr") }
  let argv: [UnsafeMutablePointer<CChar>?] = ([hostBin] + args).map { strdup($0) } + [nil]
  let envStrings = [
    "PATH=/usr/bin:/bin:/usr/sbin:/sbin",
    "HOME=\(NSHomeDirectory())",
    "TMPDIR=\(tmpBase)",
  ]
  let envp: [UnsafeMutablePointer<CChar>?] = envStrings.map { strdup($0) } + [nil]
  // Ignored signals are inherited across exec: reset SIGTERM/SIGINT to default in the host so it can be stopped.
  var attr: posix_spawnattr_t? = nil
  posix_spawnattr_init(&attr)
  defer { posix_spawnattr_destroy(&attr) }
  var defaults = sigset_t()
  sigemptyset(&defaults)
  sigaddset(&defaults, SIGTERM)
  sigaddset(&defaults, SIGINT)
  posix_spawnattr_setsigdefault(&attr, &defaults)
  posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_SETSIGDEF))
  var pid: pid_t = 0
  let rc = posix_spawn(&pid, hostBin, &fa, &attr, argv, envp)
  for p in argv { free(p) }
  for p in envp { free(p) }
  guard rc == 0 else { throw DemoError(msg: "posix_spawn monio-host failed rc=\(rc)") }
  return pid
}

/// Stop the host child (SIGTERM, then SIGKILL after 5 s), remove the runtime dir, exit.
func shutdown(_ reason: String, code: Int32) -> Never {
  emit("shutdown-begin", ["reason": reason, "hostPid": Int(hostPid), "hostAliveBefore": hostPid > 0 && kill(hostPid, 0) == 0])
  wireRef?.close()
  if hostPid > 0 {
    kill(hostPid, SIGTERM)
    var reaped = false
    for _ in 0..<50 {
      let r = waitpid(hostPid, nil, WNOHANG)
      if r == hostPid || r == -1 { reaped = true; break }
      usleep(100_000)
    }
    if !reaped {
      kill(hostPid, SIGKILL)
      _ = waitpid(hostPid, nil, 0)
      reaped = true
    }
    emit("host-reaped", ["hostPid": Int(hostPid), "aliveAfter": kill(hostPid, 0) == 0])
  }
  try? FileManager.default.removeItem(atPath: runtimeDir)
  emit("shutdown-done", [
    "runtimeDirRemoved": !FileManager.default.fileExists(atPath: runtimeDir),
    "reason": reason,
  ])
  exit(code)
}

// MARK: flow

func run() throws {
  guard FileManager.default.isExecutableFile(atPath: hostBin) else { throw DemoError(msg: "missing \(hostBin)") }
  guard FileManager.default.isExecutableFile(atPath: helperBin) else { throw DemoError(msg: "missing \(helperBin)") }
  try FileManager.default.createDirectory(atPath: tmpBase, withIntermediateDirectories: true)
  guard mkdir(runtimeDir, 0o700) == 0 else { throw DemoError(msg: "mkdir runtime dir failed errno=\(errno)") }
  chmod(runtimeDir, 0o700)
  emit("start", [
    "exe": exeURL.path, "helpersDir": helpersDir, "runtimeDir": runtimeDir,
    "ownerGranted": ownerGranted, "peerRequirement": peerRequirement,
  ])

  // Token over an inherited pipe: both ends close-on-exec, the child gets the read end as fd 3 only.
  let token = randomHex(32)
  var fds: [Int32] = [0, 0]
  guard pipe(&fds) == 0 else { throw DemoError(msg: "pipe failed") }
  let rfd = fcntl(fds[0], F_DUPFD_CLOEXEC, 10)
  let wfd = fcntl(fds[1], F_DUPFD_CLOEXEC, 10)
  close(fds[0]); close(fds[1])
  guard rfd >= 10, wfd >= 10 else { throw DemoError(msg: "fcntl dup failed") }

  var args = [
    "--runtime-dir", runtimeDir, "--token-fd", "3", "--require-challenge",
    "--peer-requirement", peerRequirement, "--helper", helperBin,
  ]
  if ownerGranted {
    // Owner-only path: the host ceiling must allow screen.read, and approval is needed for a target.
    args += ["--grant", "screen.read", "--approve", "all"]
  }
  hostPid = try spawnHost(args: args, tokenReadFd: rfd)
  close(rfd)
  let tokenBytes = Array(token.utf8)
  _ = tokenBytes.withUnsafeBytes { write(wfd, $0.baseAddress!, $0.count) }
  close(wfd)  // EOF for the host's token read
  emit("host-spawned", ["hostPid": Int(hostPid), "hostBin": hostBin, "args": args])

  // Wait for "ready" in the host log, then connect.
  var ready = false
  for _ in 0..<150 {
    if let s = try? String(contentsOfFile: hostLogPath, encoding: .utf8), s.contains("ready") { ready = true; break }
    if kill(hostPid, 0) != 0 { break }
    usleep(100_000)
  }
  guard ready else { throw DemoError(msg: "host did not report ready; see \(hostLogPath)") }
  let w = try Wire(path: runtimeDir + "/host.sock")
  wireRef = w
  let hello = try handshake(w, token: token)
  emit("handshake", ["hostEpoch": hello["hostEpoch"] ?? "", "features": hello["features"] ?? []])

  // Read-only calls only. No capture unless the owner enabled it AND permission is already granted.
  let describe = try w.call("host.describe")
  emit("host.describe", ["result": describe])
  let perm = try w.call("permissions.check", ["capability": "screen.read"])
  emit("permissions.check", ["capability": "screen.read", "result": perm])
  let state = (perm as? [String: Any])?["state"] as? String ?? "unknown"

  if ownerGranted && state == "granted" {
    emit("owner-capture-begin", ["state": state])
    let s = try w.call("session.open", ["purpose": "preview", "request": ["metadata.list", "target.select", "screen.read"]])
    let session = (s as? [String: Any])?["session"] as? String ?? ""
    let t = try w.call("targets.list") as? [String: Any]
    let targets = t?["targets"] as? [[String: Any]] ?? []
    emit("owner-capture-targets", ["session": session, "count": targets.count])
    if let first = targets.first, let tid = first["target"] as? String {
      _ = try w.call("targets.pick", ["target": tid])
      let sub = try w.call("capture.subscribe", ["target": tid, "maxFps": 5]) as? [String: Any]
      let subId = sub?["subscription"] as? String ?? ""
      let frame = try w.call("capture.next", ["subscription": subId, "timeoutMs": 4000])
      emit("owner-capture-frame", ["result": frame])
      _ = try? w.call("capture.unsubscribe", ["subscription": subId])
    } else {
      emit("owner-capture-skipped", ["reason": "no target listed"])
    }
    _ = try? w.call("session.stop")
  } else if ownerGranted {
    emit("owner-capture-skipped", ["reason": "permission state is \(state), not granted; no capture attempted"])
  }

  emit("idle", ["hostPid": Int(hostPid), "runtimeDir": runtimeDir, "note": "waiting for SIGTERM or SIGINT"])
}

// Signals: SIGTERM and SIGINT stop the host child and remove the runtime dir.
// The app ignores the signals so dispatch delivers them (the default action would kill it first). The child host
// gets SIG_DFL back via posix_spawnattr_setsigdefault above, so SIG_IGN is not inherited by the host.
signal(SIGTERM, SIG_IGN)
signal(SIGINT, SIG_IGN)
for sig in [SIGTERM, SIGINT] {
  let src = DispatchSource.makeSignalSource(signal: sig, queue: .main)
  src.setEventHandler { shutdown("signal \(sig)", code: 0) }
  src.resume()
  keepAlive.append(src)
}

do {
  try run()
} catch {
  emit("error", ["message": "\(error)"])
  shutdown("error", code: 1)
}

dispatchMain()
