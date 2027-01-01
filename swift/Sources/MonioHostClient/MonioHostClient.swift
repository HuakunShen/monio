// Swift client of monio-host: 4-byte big-endian length framing, JSON-RPC 2.0 over a unix socket.
// Port of bindings/ts/src/index.ts (handshake, private-endpoint check, data channel). Foundation + CryptoKit only.
import Foundation
import CryptoKit
#if canImport(CoreGraphics)
import CoreGraphics
#endif
#if canImport(Darwin)
import Darwin
#endif

public let monioProtocolMajor = 0
/// Protocol 0.3: per-connection `connKey` derived at handshake, `connKey`-bound `data.attach` proofs, fail-closed peer binding.
public let monioProtocolMinor = 3
public let monioProtocolVersion = "\(monioProtocolMajor).\(monioProtocolMinor)"
let monioDataConnKeyFeature = "data.attach.connKey.v1"
let maxControlFrame = 256 * 1024

public struct MonioHostError: Error, CustomStringConvertible {
  public let code: String
  public let stage: String
  public let message: String
  public let retryable: Bool
  /// The host's `reason` refinement, e.g. `hostRestarted`, `versionMismatch`, `unknownCapability`. Nil when absent.
  public let reason: String?

  public init(code: String, stage: String, message: String, retryable: Bool, reason: String? = nil) {
    self.code = code; self.stage = stage; self.message = message; self.retryable = retryable; self.reason = reason
  }
  /// `stopped` + `hostRestarted`: the host this client (or id) was bound to was replaced. Connect again; nothing re-binds.
  public var isHostRestarted: Bool { code == "stopped" && reason == "hostRestarted" }
  /// `versionMismatch`: the host needs a different client protocol (checked locally at connect, or refused by the host).
  public var isVersionMismatch: Bool { reason == "versionMismatch" }
  public var description: String { "\(code) at \(stage): \(message)" }
}

/// The typed `stopped` + `hostRestarted` refusal, raised by the client itself (invalidated client, or a pin that no longer matches).
func monioHostRestarted(stage: String) -> MonioHostError {
  MonioHostError(code: "stopped", stage: stage, message: "the host restarted; this client's session and ids are void",
                 retryable: false, reason: "hostRestarted")
}

/// Parses a protocol version `"M.m"` or `"M.m.p"` (patch ignored). Anything else is nil.
func monioParseVersion(_ s: String) -> (major: Int, minor: Int)? {
  let parts = s.split(separator: ".", omittingEmptySubsequences: false).map(String.init)
  guard parts.count == 2 || parts.count == 3, let a = Int(parts[0]), let b = Int(parts[1]), a >= 0, b >= 0 else { return nil }
  if parts.count == 3 { guard Int(parts[2]) != nil else { return nil } }
  return (a, b)
}

public enum MonioHostClientError: Error, Equatable, CustomStringConvertible {
  case untrustedEndpoint(String)
  case io(String)
  case protocolViolation(String)
  case authFailed(String)
  public var description: String {
    switch self {
    case .untrustedEndpoint(let m): return "untrusted host endpoint: \(m)"
    case .io(let m): return "io: \(m)"
    case .protocolViolation(let m): return "protocol: \(m)"
    case .authFailed(let m): return "auth failed: \(m)"
    }
  }
}

public enum HostSecureState: String, Sendable, Equatable {
  case secure
  case notSecure
  case unknown

  /// Fail-closed: both `.secure` and `.unknown` protect element value/url and block input.
  public var isProtected: Bool { self != .notSecure }
}

public struct HostTarget: Sendable, Equatable {
  public let target: String, kind: String, app: String, title: String?
  public let geometryRevision: Int
  public let pid: Int32?
  public let procStartTime: String?

  public init(
    target: String,
    kind: String,
    app: String,
    title: String?,
    geometryRevision: Int,
    pid: Int32? = nil,
    procStartTime: String? = nil
  ) {
    self.target = target
    self.kind = kind
    self.app = app
    self.title = title
    self.geometryRevision = geometryRevision
    self.pid = pid
    self.procStartTime = procStartTime
  }
}

public struct HostObsPublication: Sendable, Equatable {
  public let id: String
  public let url: String
  public let video: String?
  public let audio: String?
  public let port: Int
  public let viewerCount: Int

  public init(id: String, url: String, video: String? = nil, audio: String? = nil, port: Int = 0, viewerCount: Int = 0) {
    self.id = id
    self.url = url
    self.video = video
    self.audio = audio
    self.port = port
    self.viewerCount = viewerCount
  }
}

public struct HostObsStatus: Sendable, Equatable {
  public let listening: Bool
  public let port: Int
  public let viewerCount: Int
  public let publications: [HostObsPublication]
}

/// One step in a `batch.run` request (G11).
public struct HostBatchStep {
  public let method: String
  public let params: [String: Any]
  public init(method: String, params: [String: Any] = [:]) {
    self.method = method
    self.params = params
  }
}

/// Result of a single step returned by `batch.run`.
public enum HostBatchStepResult {
  case ok(Any)
  case error(MonioHostError)

  public var isOk: Bool {
    if case .ok = self { return true }
    return false
  }
  public var value: Any? {
    if case .ok(let v) = self { return v }
    return nil
  }
  public var hostError: MonioHostError? {
    if case .error(let e) = self { return e }
    return nil
  }
}

/// Reply of `batch.run`: ordered step results plus whether execution stopped early on a failure.
public struct HostBatchResult {
  public let steps: [HostBatchStepResult]
  public let stoppedAt: Int?
  public let stopOnError: Bool
}

/// Result of a single `call` step returned by `batch.script` (G11).
public struct HostScriptStepResult {
  public enum Outcome {
    case ok(Any)
    case error(MonioHostError)
  }

  public let method: String
  public let saveAs: String?
  public let outcome: Outcome

  public init(method: String, saveAs: String? = nil, outcome: Outcome) {
    self.method = method
    self.saveAs = saveAs
    self.outcome = outcome
  }

  public var isOk: Bool {
    if case .ok = outcome { return true }
    return false
  }
  public var value: Any? {
    if case .ok(let v) = outcome { return v }
    return nil
  }
  public var hostError: MonioHostError? {
    if case .error(let e) = outcome { return e }
    return nil
  }
}

/// Reply of `batch.script`: ordered executed call results, saved variables, call count, and early-stop metadata.
public struct HostScriptResult {
  public let steps: [HostScriptStepResult]
  public let vars: [String: Any]
  public let executedCalls: Int
  public let stoppedAt: Int?
  public let stopOnError: Bool
}

private func jsonBool(_ raw: Any?) -> Bool? {
  guard let raw else { return nil }
  if let n = raw as? NSNumber {
    return CFGetTypeID(n) == CFBooleanGetTypeID() ? n.boolValue : nil
  }
  return raw as? Bool
}

private func jsonNonNegativeInt(_ raw: Any?) -> Int? {
  guard let n = raw as? NSNumber,
        CFGetTypeID(n) != CFBooleanGetTypeID() else { return nil }
  let d = n.doubleValue
  guard d.isFinite, d >= 0, d < 9_223_372_036_854_775_808.0, floor(d) == d else { return nil }
  let i = n.intValue
  return i >= 0 && Double(i) == d ? i : nil
}

public struct HostFrameMeta: Sendable {
  public let seq: UInt64
  public let captureMonotonicNs: UInt64
  public let format: String
  public let width: Int, height: Int
  public let status: String
}
public struct HostFrame: Sendable {
  public let meta: HostFrameMeta
  public let payload: Data
}

/// One block of host system audio: float32 little-endian, interleaved. `ptsNs` is on the host monotonic clock.
public struct HostAudioChunk: Sendable {
  public let seq: UInt64
  public let ptsNs: UInt64
  public let sampleRate: Int, channels: Int, frames: Int
  /// Chunks the host dropped (oldest first) because this reader was too slow since its previous read.
  public let droppedBefore: UInt64
  public let format: String
  public let payload: Data
}

/// HMAC-SHA256 over labelled, length-prefixed parts (must match monio-native-core `proof`).
func monioProof(token: String, label: String, parts: [String]) -> String {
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

/// Refuse to send anything to an impostor: private dir and socket owned by us.
func assertPrivateEndpoint(_ dir: String) throws {
  let me = getuid()
  var d = stat(), s = stat()
  guard lstat(dir, &d) == 0 else { throw MonioHostClientError.untrustedEndpoint("runtime dir missing") }
  guard lstat(dir + "/host.sock", &s) == 0 else { throw MonioHostClientError.untrustedEndpoint("host.sock missing") }
  if (d.st_mode & S_IFMT) != S_IFDIR || d.st_uid != me || (d.st_mode & 0o077) != 0 {
    throw MonioHostClientError.untrustedEndpoint("runtime dir must be a private directory owned by the current user")
  }
  if (s.st_mode & S_IFMT) == S_IFLNK || s.st_uid != me || (s.st_mode & 0o077) != 0 {
    throw MonioHostClientError.untrustedEndpoint("socket must be owned by the current user and private")
  }
}

/// Blocking framed unix-socket connection. Not thread safe by itself; owners serialize access.
final class FramedSocket: @unchecked Sendable {
  private var fd: Int32
  init(path: String) throws {
    fd = socket(AF_UNIX, SOCK_STREAM, 0)
    guard fd >= 0 else { throw MonioHostClientError.io("socket() failed") }
    // F19: prevent child processes from inheriting authenticated control/data sockets.
    let fdFlags = fcntl(fd, F_GETFD)
    guard fdFlags >= 0, fcntl(fd, F_SETFD, fdFlags | FD_CLOEXEC) == 0 else {
      Darwin.close(fd)
      fd = -1
      throw MonioHostClientError.io("fcntl(FD_CLOEXEC) failed")
    }
    var one: Int32 = 1
    setsockopt(fd, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
    var addr = sockaddr_un()
    addr.sun_family = sa_family_t(AF_UNIX)
    let bytes = Array(path.utf8)
    let cap = MemoryLayout.size(ofValue: addr.sun_path)
    guard bytes.count < cap else { Darwin.close(fd); throw MonioHostClientError.io("socket path too long") }
    withUnsafeMutableBytes(of: &addr.sun_path) { p in
      for (i, b) in bytes.enumerated() { p[i] = b }
      p[bytes.count] = 0
    }
    let r = withUnsafePointer(to: &addr) {
      $0.withMemoryRebound(to: sockaddr.self, capacity: 1) { connect(fd, $0, socklen_t(MemoryLayout<sockaddr_un>.size)) }
    }
    guard r == 0 else { let e = String(cString: strerror(errno)); Darwin.close(fd); fd = -1; throw MonioHostClientError.io("connect: \(e)") }
  }
  func close() { if fd >= 0 { shutdown(fd, SHUT_RDWR); Darwin.close(fd); fd = -1 } }
  var rawFDForTesting: Int32 { fd }
  /// Wakes a blocked reader without closing the descriptor (used when the handle invalidates a client).
  func shutdownConnection() { let f = fd; if f >= 0 { shutdown(f, SHUT_RDWR) } }
  deinit { if fd >= 0 { Darwin.close(fd) } }

  func writeAll(_ d: Data) throws {
    var off = 0
    try d.withUnsafeBytes { (p: UnsafeRawBufferPointer) in
      while off < d.count {
        let n = write(fd, p.baseAddress! + off, d.count - off)
        if n <= 0 { if n < 0 && errno == EINTR { continue }; throw MonioHostClientError.io("write failed") }
        off += n
      }
    }
  }
  func readExact(_ n: Int) throws -> Data {
    var out = Data(count: n)
    var off = 0
    try out.withUnsafeMutableBytes { (p: UnsafeMutableRawBufferPointer) in
      while off < n {
        let r = read(fd, p.baseAddress! + off, n - off)
        if r == 0 { throw MonioHostClientError.io("connection closed") }
        if r < 0 { if errno == EINTR { continue }; throw MonioHostClientError.io("read failed") }
        off += r
      }
    }
    return out
  }
  func sendRequest(id: String, method: String, params: [String: Any]) throws {
    let body = try JSONSerialization.data(withJSONObject: ["jsonrpc": "2.0", "id": id, "method": method, "params": params])
    guard body.count <= maxControlFrame else { throw MonioHostClientError.protocolViolation("request too large") }
    var len = UInt32(body.count).bigEndian
    try writeAll(Data(bytes: &len, count: 4) + body)
  }
  func readReply(id: String) throws -> Any {
    let h = try readExact(4)
    let n = Int(h.withUnsafeBytes { UInt32(bigEndian: $0.loadUnaligned(as: UInt32.self)) })
    guard n > 0, n <= maxControlFrame else { throw MonioHostClientError.protocolViolation("illegal frame length") }
    let obj = try JSONSerialization.jsonObject(with: try readExact(n), options: [.fragmentsAllowed])
    guard let msg = obj as? [String: Any] else { throw MonioHostClientError.protocolViolation("malformed frame") }
    guard "\(msg["id"] ?? "")" == id else { throw MonioHostClientError.protocolViolation("id mismatch") }
    if let err = msg["error"] as? [String: Any] {
      guard let e = err["data"] as? [String: Any], let code = e["code"] as? String else {
        throw MonioHostClientError.protocolViolation("malformed error")
      }
      throw MonioHostError(code: code, stage: e["stage"] as? String ?? "", message: e["message"] as? String ?? "",
                           retryable: e["retryable"] as? Bool ?? false, reason: e["reason"] as? String)
    }
    return msg["result"] ?? NSNull()
  }
}

public final class MonioHostClient: @unchecked Sendable {
  private let sock: FramedSocket
  private let sockPath: String
  private let lock = NSLock()
  private let stateLock = NSLock()
  private var next = 1
  private var invalidated = false
  private var connKey = ""
  private var dataConnKeySupported = false
  public private(set) var hostEpoch = ""
  /// The host process this client is pinned to: the host's `hostId` (the epoch when the host is older than 0.2).
  public private(set) var hostId = ""
  /// The host's own protocol version `"M.m"`, as it reported it at hello.
  public private(set) var hostVersion = ""
  public private(set) var features: [String] = []

  private init(sock: FramedSocket, path: String) { self.sock = sock; self.sockPath = path }

  /// Connect with a token the embedder holds in memory (it passed the token to the host over `--token-fd`, so there is
  /// no token file). The same endpoint checks and challenge handshake as `connect(runtimeDir:name:)` apply.
  /// `expectedHostId` pins the host process: a different host id is refused as `stopped` + `hostRestarted`.
  public init(runtimeDir: String, label: String, token: String, expectedHostId: String? = nil) throws {
    try assertPrivateEndpoint(runtimeDir)
    let path = runtimeDir + "/host.sock"
    self.sock = try FramedSocket(path: path)
    self.sockPath = path
    do { try handshake(token: token, name: label, expectedHostId: expectedHostId) } catch { sock.close(); throw error }
  }

  /// Connect with the token file in `runtimeDir` (same-user filesystem access).
  /// `expectedHostId` pins the host process (see `init(runtimeDir:label:token:expectedHostId:)`).
  public static func connect(runtimeDir: String, name: String = "swift", expectedHostId: String? = nil) throws -> MonioHostClient {
    try assertPrivateEndpoint(runtimeDir)
    let token = try String(contentsOfFile: runtimeDir + "/host.token", encoding: .utf8)
    let path = runtimeDir + "/host.sock"
    let c = MonioHostClient(sock: try FramedSocket(path: path), path: path)
    do { try c.handshake(token: token, name: name, expectedHostId: expectedHostId) } catch { c.close(); throw error }
    return c
  }

  /// Challenge handshake, host identity, version check and pin. Refuses a host that needs a newer client BEFORE any session.
  private func handshake(token: String, name: String, expectedHostId: String?) throws {
    guard let ch = try call("host.challenge") as? [String: Any], let serverNonce = ch["serverNonce"] as? String else {
      throw MonioHostClientError.protocolViolation("no serverNonce")
    }
    var nonce = [UInt8](repeating: 0, count: 32)
    guard SecRandomCopyBytes(kSecRandomDefault, 32, &nonce) == errSecSuccess else { throw MonioHostClientError.io("random failed") }
    let clientNonce = nonce.map { String(format: "%02x", $0) }.joined()
    let hello = try call("host.hello", [
      "major": monioProtocolMajor, "minor": monioProtocolMinor, "clientName": name, "clientNonce": clientNonce,
      "proof": monioProof(token: token, label: "client", parts: [serverNonce, clientNonce, name]),
    ])
    guard let h = hello as? [String: Any], let epoch = h["hostEpoch"] as? String else {
      throw MonioHostClientError.protocolViolation("bad hello")
    }
    let want = monioProof(token: token, label: "host", parts: [clientNonce, serverNonce, epoch])
    guard constantTimeEqual(want, String(describing: h["hostProof"] ?? "")) else {
      throw MonioHostClientError.authFailed("host failed to prove it holds the token")
    }
    if let minStr = h["minClientVersion"] as? String {
      guard let min = monioParseVersion(minStr) else { throw MonioHostClientError.protocolViolation("host sent a malformed minClientVersion") }
      if min.major != monioProtocolMajor || min.minor > monioProtocolMinor {
        throw MonioHostError(code: "unsupported", stage: "client", message: "host needs client protocol \(minStr) or newer",
                             retryable: false, reason: "versionMismatch")
      }
    }
    let id = (h["hostId"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? epoch
    if let expected = expectedHostId, expected != id { throw monioHostRestarted(stage: "connect") }
    let hvStr = (h["protocolVersion"] as? String) ?? "\(h["major"] ?? 0).\(h["minor"] ?? 0)"
    let feats = h["features"] as? [String] ?? []
    let hv = monioParseVersion(hvStr) ?? (major: 0, minor: 0)
    // A6.2: check host version/feature support for connKey-bound data channels BEFORE dropping raw token.
    let supportsConnKey = (hv.major > 0 || hv.minor >= 3) && feats.contains(monioDataConnKeyFeature)
    let derivedConnKey = monioProof(token: token, label: "conn", parts: [serverNonce, clientNonce])
    stateLock.lock()
    connKey = derivedConnKey
    dataConnKeySupported = supportsConnKey
    stateLock.unlock()
    hostEpoch = epoch
    hostId = id
    hostVersion = hvStr
    features = feats
  }

  private func requireConnKey(stage: String) throws -> String {
    stateLock.lock(); defer { stateLock.unlock() }
    guard dataConnKeySupported, !connKey.isEmpty else {
      throw MonioHostError(
        code: "unsupported",
        stage: stage,
        message: "host does not support protocol 0.3 connKey data-channel proofs",
        retryable: false,
        reason: "versionMismatch"
      )
    }
    return connKey
  }

  /// Called by the handle BEFORE it kills the old child: from now on every call on this client fails `hostRestarted`.
  public func invalidateForRestart() {
    stateLock.lock(); invalidated = true; stateLock.unlock()
    sock.shutdownConnection()
  }

  private var isInvalidated: Bool {
    stateLock.lock(); defer { stateLock.unlock() }
    return invalidated
  }

  @discardableResult
  public func call(_ method: String, _ params: [String: Any] = [:]) throws -> Any {
    if isInvalidated { throw monioHostRestarted(stage: method) }
    lock.lock(); defer { lock.unlock() }
    if isInvalidated { throw monioHostRestarted(stage: method) }
    let id = String(next); next += 1
    do {
      try sock.sendRequest(id: id, method: method, params: params)
      return try sock.readReply(id: id)
    } catch let e as MonioHostClientError {
      // The connection broke because the handle restarted the host: say so, typed (never a generic I/O error).
      if isInvalidated { throw monioHostRestarted(stage: method) }
      throw e
    }
  }

  /// Every `session.open` names the pinned host and the protocol version this client speaks.
  private func sessionParams(purpose: String, request: [String]) -> [String: Any] {
    ["purpose": purpose, "request": request, "hostId": hostId, "protocolVersion": monioProtocolVersion]
  }

  public func openSession(request: [String] = ["metadata.list", "target.select", "screen.read"]) throws -> String {
    let r = try call("session.open", sessionParams(purpose: "preview", request: request)) as? [String: Any]
    guard let s = r?["session"] as? String else { throw MonioHostClientError.protocolViolation("no session") }
    return s
  }
  /// Like `openSession`, but also returns the capabilities the host actually granted (the host may grant fewer).
  public func openSessionGranted(request: [String]) throws -> (session: String, granted: [String]) {
    let r = try call("session.open", sessionParams(purpose: "audio", request: request)) as? [String: Any]
    guard let s = r?["session"] as? String else { throw MonioHostClientError.protocolViolation("no session") }
    return (s, r?["granted"] as? [String] ?? [])
  }
  /// System audio (needs the `audio.system` session grant). The host starts ONE capture shared by all subscribers.
  public func audioSubscribe() throws -> String {
    guard let r = try call("audio.subscribe") as? [String: Any], let s = r["subscription"] as? String else {
      throw MonioHostClientError.protocolViolation("no audio subscription")
    }
    return s
  }
  public func audioUnsubscribe(_ subscription: String) { _ = try? call("audio.unsubscribe", ["subscription": subscription]) }
  public func openAudioChannel(subscription: String) throws -> HostAudioChannel {
    let key = try requireConnKey(stage: "audio.dataChannel")
    guard let t = try call("audio.dataChannel", ["subscription": subscription]) as? [String: Any],
          let ticket = t["ticket"] as? String else { throw MonioHostClientError.protocolViolation("no ticket") }
    let max = (t["maxFrameBytes"] as? NSNumber)?.intValue ?? 64 << 20
    let proof = monioProof(token: key, label: "audio", parts: [subscription, ticket])
    return try HostAudioChannel.attach(path: sockPath, subscription: subscription, ticket: ticket, proof: proof, maxFrameBytes: max)
  }
  public func targets() throws -> [HostTarget] {
    guard let r = try call("targets.list") as? [String: Any], let arr = r["targets"] as? [[String: Any]] else {
      throw MonioHostClientError.protocolViolation("bad targets")
    }
    return arr.map {
      let pidNum = ($0["pid"] as? NSNumber).flatMap {
        CFGetTypeID($0) != CFBooleanGetTypeID() && $0.int64Value > 0 && $0.int64Value <= Int64(Int32.max)
          ? Int32($0.int64Value) : nil
      }
      return HostTarget(
        target: $0["target"] as? String ?? "",
        kind: $0["kind"] as? String ?? "",
        app: $0["app"] as? String ?? "",
        title: $0["title"] as? String,
        geometryRevision: ($0["geometryRevision"] as? NSNumber)?.intValue ?? 0,
        pid: pidNum,
        procStartTime: $0["procStartTime"] as? String
      )
    }
  }
  public func pick(_ target: String) throws { try call("targets.pick", ["target": target]) }
  public func subscribe(target: String, maxFps: Int = 30) throws -> String {
    guard let r = try call("capture.subscribe", ["target": target, "maxFps": maxFps]) as? [String: Any],
          let s = r["subscription"] as? String else { throw MonioHostClientError.protocolViolation("no subscription") }
    return s
  }
  public func unsubscribe(_ subscription: String) { _ = try? call("capture.unsubscribe", ["subscription": subscription]) }
  public func stopSession() { _ = try? call("session.stop") }

  @discardableResult
  public func obsStart() throws -> (listening: Bool, port: Int) {
    guard let r = try call("obs.start") as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("bad obs.start")
    }
    return ((r["listening"] as? Bool) ?? false, (r["port"] as? NSNumber)?.intValue ?? 0)
  }

  public func obsPublish(video: String? = nil, audio: String? = nil) throws -> HostObsPublication {
    var params: [String: Any] = [:]
    if let video { params["video"] = video }
    if let audio { params["audio"] = audio }
    guard let r = try call("obs.publish", params) as? [String: Any],
          let id = r["id"] as? String,
          let url = r["url"] as? String else {
      throw MonioHostClientError.protocolViolation("bad obs.publish")
    }
    let spec = r["spec"] as? [String: Any]
    return HostObsPublication(
      id: id, url: url, video: spec?["video"] as? String, audio: spec?["audio"] as? String,
      port: (r["port"] as? NSNumber)?.intValue ?? 0)
  }

  public func obsUnpublish(id: String) throws { _ = try call("obs.unpublish", ["id": id]) }

  public func obsStop() throws { _ = try call("obs.stop") }

  public func obsStatus() throws -> HostObsStatus {
    guard let r = try call("obs.status") as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("bad obs.status")
    }
    let rawPubs = r["publications"] as? [[String: Any]] ?? []
    let pubs = rawPubs.compactMap { entry -> HostObsPublication? in
      guard let id = entry["id"] as? String else { return nil }
      let spec = entry["spec"] as? [String: Any]
      return HostObsPublication(
        id: id, url: entry["url"] as? String ?? "",
        video: spec?["video"] as? String, audio: spec?["audio"] as? String,
        port: (r["port"] as? NSNumber)?.intValue ?? 0,
        viewerCount: (entry["viewerCount"] as? NSNumber)?.intValue ?? 0)
    }
    return HostObsStatus(
      listening: (r["listening"] as? Bool) ?? false,
      port: (r["port"] as? NSNumber)?.intValue ?? 0,
      viewerCount: (r["viewerCount"] as? NSNumber)?.intValue ?? 0,
      publications: pubs)
  }

  @discardableResult
  public func obsPushFrame(id: String, jpeg: Data, width: Int, height: Int, ptsNs: UInt64 = 0) throws -> Int {
    guard let r = try call("obs.pushFrame", [
      "id": id, "width": width, "height": height, "ptsNs": ptsNs, "dataB64": jpeg.base64EncodedString(),
    ]) as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("bad obs.pushFrame")
    }
    return (r["pushed"] as? NSNumber)?.intValue ?? 0
  }

  @discardableResult
  public func obsPushAudio(id: String, pcmF32: Data, sampleRate: Int, channels: Int, frames: Int, ptsNs: UInt64 = 0) throws -> Int {
    guard let r = try call("obs.pushAudio", [
      "id": id, "sampleRate": sampleRate, "channels": channels, "frames": frames, "ptsNs": ptsNs,
      "dataB64": pcmF32.base64EncodedString(),
    ]) as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("bad obs.pushAudio")
    }
    return (r["pushed"] as? NSNumber)?.intValue ?? 0
  }

  /// Runs up to 32 RPC steps in order on this session through the host's single-call dispatch (`batch.run`, G11).
  public func batch(_ steps: [HostBatchStep], stopOnError: Bool = true, maxSteps: Int? = nil) throws -> HostBatchResult {
    var params: [String: Any] = [
      "steps": steps.map { ["method": $0.method, "params": $0.params] },
      "stopOnError": stopOnError,
    ]
    if let maxSteps { params["maxSteps"] = maxSteps }
    guard let reply = try call("batch.run", params) as? [String: Any],
          let rawSteps = reply["steps"] as? [[String: Any]],
          let stopVal = reply["stopOnError"] as? Bool else {
      throw MonioHostClientError.protocolViolation("bad batch.run reply")
    }
    let stoppedAt: Int?
    if let rawStopped = reply["stoppedAt"], !(rawStopped is NSNull) {
      guard let n = rawStopped as? NSNumber,
            CFGetTypeID(n) != CFBooleanGetTypeID(),
            n.intValue >= 0 else {
        throw MonioHostClientError.protocolViolation("bad batch.run stoppedAt")
      }
      stoppedAt = n.intValue
    } else {
      stoppedAt = nil
    }
    var parsed: [HostBatchStepResult] = []
    parsed.reserveCapacity(rawSteps.count)
    for entry in rawSteps {
      guard let ok = entry["ok"] as? Bool else {
        throw MonioHostClientError.protocolViolation("bad batch.run step ok")
      }
      if ok {
        parsed.append(.ok(entry["result"] ?? NSNull()))
      } else {
        guard let e = entry["error"] as? [String: Any],
              let code = e["code"] as? String,
              let stage = e["stage"] as? String,
              let message = e["message"] as? String,
              let retryable = e["retryable"] as? Bool else {
          throw MonioHostClientError.protocolViolation("bad batch.run step error")
        }
        parsed.append(.error(MonioHostError(
          code: code, stage: stage, message: message, retryable: retryable, reason: e["reason"] as? String)))
      }
    }
    return HostBatchResult(steps: parsed, stoppedAt: stoppedAt, stopOnError: stopVal)
  }

  /// Runs a bounded control-flow script (`batch.script`, G11) with `$var` interpolation, `if` branches, and `repeat` loops.
  public func runScript(_ steps: [[String: Any]], stopOnError: Bool = true, maxSteps: Int? = nil) throws -> HostScriptResult {
    var params: [String: Any] = [
      "steps": steps,
      "stopOnError": stopOnError,
    ]
    if let maxSteps { params["maxSteps"] = maxSteps }
    guard let reply = try call("batch.script", params) as? [String: Any],
          let rawSteps = reply["steps"] as? [[String: Any]],
          let vars = reply["vars"] as? [String: Any],
          let executedCalls = jsonNonNegativeInt(reply["executedCalls"]),
          let stopVal = jsonBool(reply["stopOnError"]) else {
      throw MonioHostClientError.protocolViolation("bad batch.script reply")
    }
    let stoppedAt: Int?
    if let rawStopped = reply["stoppedAt"], !(rawStopped is NSNull) {
      guard let n = jsonNonNegativeInt(rawStopped) else {
        throw MonioHostClientError.protocolViolation("bad batch.script stoppedAt")
      }
      stoppedAt = n
    } else {
      stoppedAt = nil
    }
    var parsed: [HostScriptStepResult] = []
    parsed.reserveCapacity(rawSteps.count)
    for entry in rawSteps {
      guard let ok = jsonBool(entry["ok"]),
            let method = entry["method"] as? String else {
        throw MonioHostClientError.protocolViolation("bad batch.script step")
      }
      let saveAs: String?
      if let rawSaveAs = entry["saveAs"], !(rawSaveAs is NSNull) {
        guard let s = rawSaveAs as? String else {
          throw MonioHostClientError.protocolViolation("bad batch.script step saveAs")
        }
        saveAs = s
      } else {
        saveAs = nil
      }
      if ok {
        parsed.append(HostScriptStepResult(method: method, saveAs: saveAs, outcome: .ok(entry["result"] ?? NSNull())))
      } else {
        guard let e = entry["error"] as? [String: Any],
              let code = e["code"] as? String,
              let stage = e["stage"] as? String,
              let message = e["message"] as? String,
              let retryable = jsonBool(e["retryable"]) else {
          throw MonioHostClientError.protocolViolation("bad batch.script step error")
        }
        let err = MonioHostError(
          code: code, stage: stage, message: message, retryable: retryable, reason: e["reason"] as? String)
        parsed.append(HostScriptStepResult(method: method, saveAs: saveAs, outcome: .error(err)))
      }
    }
    return HostScriptResult(
      steps: parsed,
      vars: vars,
      executedCalls: executedCalls,
      stoppedAt: stoppedAt,
      stopOnError: stopVal
    )
  }

  public func openDataChannel(subscription: String) throws -> HostDataChannel {
    let key = try requireConnKey(stage: "capture.dataChannel")
    guard let t = try call("capture.dataChannel", ["subscription": subscription]) as? [String: Any],
          let ticket = t["ticket"] as? String else { throw MonioHostClientError.protocolViolation("no ticket") }
    let max = (t["maxFrameBytes"] as? NSNumber)?.intValue ?? 64 << 20
    let proof = monioProof(token: key, label: "capture", parts: [subscription, ticket])
    return try HostDataChannel.attach(path: sockPath, subscription: subscription, ticket: ticket, proof: proof, maxFrameBytes: max)
  }
  public func close() {
    stateLock.lock()
    connKey = ""
    dataConnKeySupported = false
    stateLock.unlock()
    sock.close()
  }
}

/// Data connection bound to one session and subscription by a single-use ticket (pull model, latest wins).
public final class HostDataChannel: @unchecked Sendable {
  private let sock: FramedSocket
  private let max: Int
  private let lock = NSLock()
  private var next = 1
  private init(sock: FramedSocket, max: Int) { self.sock = sock; self.max = max }

  static func attach(path: String, subscription: String, ticket: String, proof: String, maxFrameBytes: Int) throws -> HostDataChannel {
    let d = HostDataChannel(sock: try FramedSocket(path: path), max: maxFrameBytes)
    do {
      _ = try d.rpc("data.attach", [
        "kind": "capture",
        "subscription": subscription,
        "ticket": ticket,
        "proof": proof,
      ])
    } catch { d.close(); throw error }
    return d
  }
  private func rpc(_ method: String, _ params: [String: Any]) throws -> Any {
    let id = String(next); next += 1
    try sock.sendRequest(id: id, method: method, params: params)
    return try sock.readReply(id: id)
  }
  /// Next frame. Throws MonioHostError(code "freshUnavailable") when nothing arrived within `timeoutMs`.
  public func next(timeoutMs: Int = 1000, latest: Bool = false) throws -> HostFrame {
    lock.lock(); defer { lock.unlock() }
    guard let r = try rpc("data.read", ["timeoutMs": timeoutMs, "latest": latest]) as? [String: Any],
          let m = r["meta"] as? [String: Any] else { throw MonioHostClientError.protocolViolation("bad data.read") }
    let len = (r["len"] as? NSNumber)?.intValue ?? -1
    guard len >= 0, len <= max else { sock.close(); throw MonioHostClientError.protocolViolation("frame larger than advertised cap") }
    let payload = try sock.readExact(len)
    let size = m["pixelSize"] as? [NSNumber] ?? []
    let meta = HostFrameMeta(
      seq: (m["seq"] as? NSNumber)?.uint64Value ?? 0,
      captureMonotonicNs: UInt64("\(m["captureMonotonicNs"] ?? "0")") ?? 0,
      format: m["format"] as? String ?? "", width: size.first?.intValue ?? 0, height: size.count > 1 ? size[1].intValue : 0,
      status: m["status"] as? String ?? "")
    return HostFrame(meta: meta, payload: payload)
  }
  public func close() { sock.close() }
}

/// Data connection bound to one audio subscription: a FIFO read, never latest-wins.
public final class HostAudioChannel: @unchecked Sendable {
  private let sock: FramedSocket
  private let max: Int
  private let lock = NSLock()
  private var next = 1
  private init(sock: FramedSocket, max: Int) { self.sock = sock; self.max = max }

  static func attach(path: String, subscription: String, ticket: String, proof: String, maxFrameBytes: Int) throws -> HostAudioChannel {
    let d = HostAudioChannel(sock: try FramedSocket(path: path), max: maxFrameBytes)
    do {
      let id = "1"
      try d.sock.sendRequest(id: id, method: "data.attach", params: [
        "kind": "audio",
        "subscription": subscription,
        "ticket": ticket,
        "proof": proof,
      ])
      _ = try d.sock.readReply(id: id)
      d.next = 2
    } catch { d.close(); throw error }
    return d
  }
  /// Oldest unread chunk. Throws MonioHostError(code "freshUnavailable") when nothing arrived within `timeoutMs`.
  public func next(timeoutMs: Int = 1000) throws -> HostAudioChunk {
    lock.lock(); defer { lock.unlock() }
    let id = String(next); next += 1
    try sock.sendRequest(id: id, method: "data.readAudio", params: ["timeoutMs": timeoutMs])
    guard let r = try sock.readReply(id: id) as? [String: Any], let m = r["meta"] as? [String: Any] else {
      throw MonioHostClientError.protocolViolation("bad data.readAudio")
    }
    let len = (r["len"] as? NSNumber)?.intValue ?? -1
    guard len >= 0, len <= max else { sock.close(); throw MonioHostClientError.protocolViolation("chunk larger than advertised cap") }
    let payload = try sock.readExact(len)
    let ch = (m["channels"] as? NSNumber)?.intValue ?? 0, frames = (m["frames"] as? NSNumber)?.intValue ?? 0
    guard ch > 0, frames > 0, payload.count == frames * ch * 4 else {
      throw MonioHostClientError.protocolViolation("audio payload does not match its meta")
    }
    return HostAudioChunk(
      seq: (m["seq"] as? NSNumber)?.uint64Value ?? 0, ptsNs: UInt64("\(m["ptsNs"] ?? "0")") ?? 0,
      sampleRate: (m["sampleRate"] as? NSNumber)?.intValue ?? 0, channels: ch, frames: frames,
      droppedBefore: (m["droppedBefore"] as? NSNumber)?.uint64Value ?? 0, format: m["format"] as? String ?? "", payload: payload)
  }
  public func close() { sock.close() }
}

public enum HostSnapshotEncoding: String, Sendable {
  case png = "png"
  case bgra8Premul = "bgra8-premul"
}

public struct HostDisplayInfo: Sendable, Equatable {
  public let displayId: String
  public let primary: Bool
  public let scale: Double
  public let pixelWidth: Int
  public let pixelHeight: Int
  public let approved: Bool

  public init(
    displayId: String,
    primary: Bool,
    scale: Double,
    pixelWidth: Int,
    pixelHeight: Int,
    approved: Bool
  ) {
    self.displayId = displayId
    self.primary = primary
    self.scale = scale
    self.pixelWidth = pixelWidth
    self.pixelHeight = pixelHeight
    self.approved = approved
  }
}

public struct HostSnapshot: Sendable {
  public let snapshotId: String
  public let width: Int
  public let height: Int
  public let stride: Int
  public let encoding: String
  public let colorSpace: String
  public let capturedAtMonotonicNs: UInt64
  public let sha256: String
  public let bytes: Data

  public init(
    snapshotId: String,
    width: Int,
    height: Int,
    stride: Int,
    encoding: String,
    colorSpace: String,
    capturedAtMonotonicNs: UInt64,
    sha256: String,
    bytes: Data
  ) {
    self.snapshotId = snapshotId
    self.width = width
    self.height = height
    self.stride = stride
    self.encoding = encoding
    self.colorSpace = colorSpace
    self.capturedAtMonotonicNs = capturedAtMonotonicNs
    self.sha256 = sha256
    self.bytes = bytes
  }

  #if canImport(CoreGraphics)
  public func makeCGImage() -> CGImage? {
    guard width > 0, height > 0 else { return nil }
    if encoding == HostSnapshotEncoding.png.rawValue {
      guard let provider = CGDataProvider(data: bytes as CFData) else { return nil }
      return CGImage(
        pngDataProviderSource: provider, decode: nil, shouldInterpolate: false, intent: .defaultIntent
      )
    }
    guard encoding == HostSnapshotEncoding.bgra8Premul.rawValue, bytes.count == stride * height else { return nil }
    guard let provider = CGDataProvider(data: bytes as CFData) else { return nil }
    let info = CGBitmapInfo(
      rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
    )
    let space = colorSpace == "Display P3"
      ? (CGColorSpace(name: CGColorSpace.displayP3) ?? CGColorSpaceCreateDeviceRGB())
      : CGColorSpaceCreateDeviceRGB()
    return CGImage(
      width: width,
      height: height,
      bitsPerComponent: 8,
      bitsPerPixel: 32,
      bytesPerRow: stride,
      space: space,
      bitmapInfo: info,
      provider: provider,
      decode: nil,
      shouldInterpolate: false,
      intent: .defaultIntent
    )
  }
  #endif
}

extension MonioHostClient {
  public func displayList() throws -> (displays: [HostDisplayInfo], layoutGeneration: UInt64) {
    guard let r = try call("display.list") as? [String: Any],
          let arr = r["displays"] as? [[String: Any]] else {
      throw MonioHostClientError.protocolViolation("bad display.list")
    }
    let gen = (r["layoutGeneration"] as? NSNumber)?.uint64Value ?? 0
    let list = arr.compactMap { d -> HostDisplayInfo? in
      guard let id = d["displayId"] as? String else { return nil }
      let px = d["pixelSize"] as? [String: Any]
      return HostDisplayInfo(
        displayId: id,
        primary: (d["primary"] as? Bool) ?? false,
        scale: (d["scale"] as? NSNumber)?.doubleValue ?? 1.0,
        pixelWidth: (px?["w"] as? NSNumber)?.intValue ?? 0,
        pixelHeight: (px?["h"] as? NSNumber)?.intValue ?? 0,
        approved: (d["approved"] as? Bool) ?? false
      )
    }
    return (list, gen)
  }

  public func displayPick(displayId: String) throws {
    _ = try call("display.pick", ["displayId": displayId])
  }

  public func displaySnapshotRelease(snapshotId: String) throws {
    _ = try call("display.snapshotRelease", ["snapshotId": snapshotId])
  }

  public func displaySnapshot(
    displayId: String,
    region: (x: Int, y: Int, w: Int, h: Int)? = nil,
    encoding: HostSnapshotEncoding = .bgra8Premul,
    layoutGeneration: UInt64? = nil,
    maxBytes: Int = 160 * 1024 * 1024
  ) throws -> HostSnapshot {
    var params: [String: Any] = [
      "displayId": displayId,
      "encoding": encoding.rawValue,
      "delivery": "binary-v1",
      "maxBytes": maxBytes,
    ]
    if let layoutGeneration { params["layoutGeneration"] = layoutGeneration }
    if let r = region {
      params["region"] = ["x": r.x, "y": r.y, "w": r.w, "h": r.h]
    }
    let key = try requireConnKey(stage: "display.snapshot")
    guard let meta = try call("display.snapshot", params) as? [String: Any],
          let snapshotId = meta["snapshotId"] as? String,
          let ticket = meta["ticket"] as? String else {
      throw MonioHostClientError.protocolViolation("bad display.snapshot reply")
    }
    let ch = try HostSnapshotChannel.attach(
      path: sockPath,
      connKey: key,
      snapshotId: snapshotId,
      ticket: ticket
    )
    defer { ch.close() }
    let attachMs = (meta["attachWithinMs"] as? NSNumber)?.intValue ?? 5_000
    return try ch.read(timeoutMs: max(5_000, attachMs))
  }
}

public final class HostSnapshotChannel: @unchecked Sendable {
  private let sock: FramedSocket
  private var next = 1
  private init(sock: FramedSocket) { self.sock = sock }

  static func attach(path: String, connKey: String, snapshotId: String, ticket: String) throws -> HostSnapshotChannel {
    let d = HostSnapshotChannel(sock: try FramedSocket(path: path))
    let proof = monioProof(token: connKey, label: "snapshot", parts: [snapshotId, ticket])
    do {
      _ = try d.rpc("data.attach", [
        "kind": "snapshot",
        "snapshotId": snapshotId,
        "ticket": ticket,
        "proof": proof,
      ])
    } catch {
      d.close()
      throw error
    }
    return d
  }

  private func rpc(_ method: String, _ params: [String: Any]) throws -> Any {
    let id = String(next); next += 1
    try sock.sendRequest(id: id, method: method, params: params)
    return try sock.readReply(id: id)
  }

  public func read(timeoutMs: Int = 5_000) throws -> HostSnapshot {
    guard let meta = try rpc("data.readSnapshot", ["timeoutMs": timeoutMs]) as? [String: Any],
          let snapshotId = meta["snapshotId"] as? String,
          let encoding = meta["encoding"] as? String,
          let expectedSha = meta["sha256"] as? String else {
      throw MonioHostClientError.protocolViolation("bad data.readSnapshot reply")
    }
    let total = (meta["length"] as? NSNumber)?.intValue ?? -1
    let maxBytes = 160 * 1024 * 1024
    guard total > 0, total <= maxBytes else {
      sock.close()
      throw MonioHostClientError.protocolViolation("snapshot length out of bounds")
    }
    let chunkCap = min(1024 * 1024, (meta["chunkSize"] as? NSNumber)?.intValue ?? (1024 * 1024))
    let width = (meta["width"] as? NSNumber)?.intValue ?? 0
    let height = (meta["height"] as? NSNumber)?.intValue ?? 0
    let stride = (meta["stride"] as? NSNumber)?.intValue ?? (width * 4)
    let colorSpace = (meta["colorSpace"] as? String) ?? "sRGB"
    let tsNs = UInt64("\(meta["capturedAtMonotonicNs"] ?? "0")") ?? 0

    var out = Data()
    out.reserveCapacity(total)
    var received: UInt64 = 0
    while true {
      let hdr = try sock.readExact(12)
      let offset = hdr.prefix(8).withUnsafeBytes { UInt64(bigEndian: $0.loadUnaligned(as: UInt64.self)) }
      let count = hdr.suffix(4).withUnsafeBytes { UInt32(bigEndian: $0.loadUnaligned(as: UInt32.self)) }
      guard offset == received else {
        sock.close()
        throw MonioHostClientError.protocolViolation("non-contiguous snapshot chunk")
      }
      if count == 0 {
        guard offset == UInt64(total) else {
          sock.close()
          throw MonioHostClientError.protocolViolation("premature end frame")
        }
        break
      }
      let n = Int(count)
      guard n <= chunkCap, Int(received) + n <= total else {
        sock.close()
        throw MonioHostClientError.protocolViolation("chunk exceeds cap or total")
      }
      out.append(try sock.readExact(n))
      received += UInt64(n)
    }
    let actualSha = SHA256.hash(data: out).map { String(format: "%02x", $0) }.joined()
    guard actualSha == expectedSha else {
      throw MonioHostClientError.protocolViolation("snapshot sha256 mismatch")
    }
    return HostSnapshot(
      snapshotId: snapshotId,
      width: width,
      height: height,
      stride: stride,
      encoding: encoding,
      colorSpace: colorSpace,
      capturedAtMonotonicNs: tsNs,
      sha256: expectedSha,
      bytes: out
    )
  }

  public func close() { sock.close() }
}
