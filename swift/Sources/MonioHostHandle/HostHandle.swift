// HostHandle: owns one monio-host child process for an embedder. Swift twin of native/client/src/handle.rs.
// The child is a real process; which provider it serves depends on `extraArguments` (`--synthetic` is SIMULATED).
// The token is generated per launch and handed to the child over fd 3. It is never written to disk or argv.
import Darwin
import Foundation
import MonioHostClient

// MARK: public types

/// How to start one host. `--runtime-dir DIR`, `--token-fd 3` and `--require-challenge` are added by `HostHandle.start`.
public struct HostOptions: Sendable {
  public var hostBinary: URL
  public var runtimeDir: URL
  /// Extra host flags, e.g. `["--synthetic", "--approve", "all", "--grant", "screen.read"]`.
  public var extraArguments: [String]
  /// Child environment. Defaults to this process's environment.
  public var environment: [String: String]
  /// Optional external approver binary for dynamic per-target prompts (`--target-approval-cmd`).
  public var targetApproverBinary: URL?

  public init(
    hostBinary: URL,
    runtimeDir: URL,
    extraArguments: [String] = [],
    environment: [String: String] = ProcessInfo.processInfo.environment,
    targetApproverBinary: URL? = nil
  ) {
    self.hostBinary = hostBinary
    self.runtimeDir = runtimeDir
    self.extraArguments = extraArguments
    self.environment = environment
    self.targetApproverBinary = targetApproverBinary
  }
}

public enum HostError: Error, Equatable, CustomStringConvertible {
  /// The child did not print its "ready" line within 10 s (it is killed).
  case startTimeout
  /// The handle has no live child (stopped, crashed, or never started).
  case notRunning
  /// The child could not be spawned, or exited before it was ready.
  case spawn(String)
  /// Connecting or other I/O against the host failed.
  case io(String)
  /// Another live host already owns this runtime dir with different launch options.
  case optionsMismatch(String)

  public var description: String {
    switch self {
    case .startTimeout: return "host did not report ready within 10 s"
    case .notRunning: return "host is not running"
    case .spawn(let s): return "cannot start host: \(s)"
    case .io(let s): return "host i/o: \(s)"
    case .optionsMismatch(let s): return "host options mismatch: \(s)"
    }
  }
}

public enum HostExitStatus: Sendable, Equatable {
  case exited(code: Int32)
  case signaled(signal: Int32)
}

/// `.restarted` fires once per successful `restart()`, after the new child is ready. `.exited` fires only when a child
/// exits on its own (a crash or an outside kill). A stop or restart that this handle initiated is not reported as `.exited`.
/// Embedders drop sessions, tickets and MCP connections on either event.
public enum HostEvent: Sendable, Equatable {
  case restarted(generation: UInt64)
  case exited(status: HostExitStatus)
}

// MARK: child process

/// One spawned child plus a thread that reaps it. Exit is observed on that thread, never polled.
final class ChildProcess: @unchecked Sendable {
  let pid: pid_t
  private let cond = NSCondition()
  private var exitStatus: HostExitStatus?
  private var finished = false
  /// Set before this handle kills the child itself (restart, stop, start failure, deinit).
  private var expected = false

  init(pid: pid_t, onExit: @escaping @Sendable (ChildProcess, HostExitStatus) -> Void) {
    self.pid = pid
    Thread { [self] in
      var raw: Int32 = 0
      var r: pid_t
      repeat { r = waitpid(pid, &raw, 0) } while r == -1 && errno == EINTR
      let status = decodeWaitStatus(raw)
      cond.lock()
      exitStatus = status
      cond.unlock()
      onExit(self, status)  // reports the exit before waiters are released, so waitForExit implies the event was sent
      cond.lock()
      finished = true
      cond.broadcast()
      cond.unlock()
    }.start()
  }

  var status: HostExitStatus? {
    cond.lock()
    defer { cond.unlock() }
    return exitStatus
  }

  var wasExpected: Bool {
    cond.lock()
    defer { cond.unlock() }
    return expected
  }

  /// Marks the exit as expected, then SIGKILLs the child unless it has already been reaped.
  func markExpectedAndKill() {
    cond.lock()
    defer { cond.unlock() }
    expected = true
    if exitStatus == nil { _ = kill(pid, SIGKILL) }
  }

  /// Waits up to `timeout` for the reaper to finish. Returns the exit status, or nil on timeout.
  func wait(timeout: TimeInterval) -> HostExitStatus? {
    cond.lock()
    defer { cond.unlock() }
    let deadline = Date(timeIntervalSinceNow: timeout)
    while !finished {
      if !cond.wait(until: deadline) { break }
    }
    return finished ? exitStatus : nil
  }
}

private func decodeWaitStatus(_ raw: Int32) -> HostExitStatus {
  let low = raw & 0x7f
  if low == 0 { return .exited(code: (raw >> 8) & 0xff) }
  return .signaled(signal: low)
}

// MARK: launch

/// Decides once whether the child reported "ready" on stderr or closed stderr first.
final class ReadyGate: @unchecked Sendable {
  enum Outcome: Sendable { case ready, closed }
  let semaphore = DispatchSemaphore(value: 0)
  private let lock = NSLock()
  private var outcome: Outcome?

  func decide(_ value: Outcome) {
    lock.lock()
    guard outcome == nil else { lock.unlock(); return }
    outcome = value
    lock.unlock()
    semaphore.signal()
  }

  var decided: Bool {
    lock.lock()
    defer { lock.unlock() }
    return outcome != nil
  }

  var value: Outcome? {
    lock.lock()
    defer { lock.unlock() }
    return outcome
  }
}

enum HostLauncher {
  static let startTimeout: TimeInterval = 10

  /// Spawns the host with the token on fd 3 and waits for its ready line. On failure the child is killed and reaped.
  static func launch(
    _ options: HostOptions,
    onExit: @escaping @Sendable (ChildProcess, HostExitStatus) -> Void
  ) throws -> (child: ChildProcess, token: String) {
    let fm = FileManager.default
    if !fm.fileExists(atPath: options.runtimeDir.path) {
      do {
        try fm.createDirectory(at: options.runtimeDir, withIntermediateDirectories: true,
                               attributes: [.posixPermissions: 0o700])
      } catch {
        throw HostError.spawn("runtime dir: \(error.localizedDescription)")
      }
    }
    let token = randomHex(32)
    let tokenPipe = try tokenChannel()
    let errPipe: (read: Int32, write: Int32)
    do {
      errPipe = try cloexecPipe()
    } catch {
      Darwin.close(tokenPipe.read)
      Darwin.close(tokenPipe.write)
      throw error
    }

    var pid: pid_t = 0
    let rc = spawnHost(options, tokenRead: tokenPipe.read, stderrWrite: errPipe.write, pid: &pid)
    Darwin.close(tokenPipe.read)
    Darwin.close(errPipe.write)
    guard rc == 0 else {
      Darwin.close(tokenPipe.write)
      Darwin.close(errPipe.read)
      throw HostError.spawn("posix_spawn failed: \(String(cString: strerror(rc)))")
    }
    let child = ChildProcess(pid: pid, onExit: onExit)

    // Token over fd 3, then EOF, so the host's bounded read returns at once.
    let wrote = writeAll(tokenPipe.write, Array(token.utf8))
    Darwin.close(tokenPipe.write)
    let gate = ReadyGate()
    pumpStderr(fd: errPipe.read, gate: gate)
    if !wrote {
      child.markExpectedAndKill()
      _ = child.wait(timeout: 5)
      throw HostError.spawn("could not hand the token to the host")
    }
    if gate.semaphore.wait(timeout: .now() + startTimeout) == .timedOut {
      child.markExpectedAndKill()
      _ = child.wait(timeout: 5)
      throw HostError.startTimeout
    }
    guard gate.value == .ready else {
      child.markExpectedAndKill()
      _ = child.wait(timeout: 5)
      throw HostError.spawn("host exited before it was ready")
    }
    return (child, token)
  }

  private static func spawnHost(
    _ options: HostOptions, tokenRead: Int32, stderrWrite: Int32, pid: inout pid_t
  ) -> Int32 {
    var fa: posix_spawn_file_actions_t? = nil
    posix_spawn_file_actions_init(&fa)
    defer { posix_spawn_file_actions_destroy(&fa) }
    posix_spawn_file_actions_addopen(&fa, 0, "/dev/null", O_RDONLY, 0)
    posix_spawn_file_actions_addopen(&fa, 1, "/dev/null", O_WRONLY, 0)
    posix_spawn_file_actions_adddup2(&fa, stderrWrite, 2)
    posix_spawn_file_actions_adddup2(&fa, tokenRead, 3)

    var argvStrings = [options.hostBinary.path, "--runtime-dir", options.runtimeDir.path,
                       "--token-fd", "3", "--require-challenge"] + options.extraArguments
    if let approver = options.targetApproverBinary {
      argvStrings += ["--target-approval-cmd", approver.path]
    }
    let argv: [UnsafeMutablePointer<CChar>?] = argvStrings.map { strdup($0) } + [nil]
    defer { for p in argv { free(p) } }
    let envStrings = options.environment.map { "\($0.key)=\($0.value)" }
    let envp: [UnsafeMutablePointer<CChar>?] = envStrings.map { strdup($0) } + [nil]
    defer { for p in envp { free(p) } }

    // The child must not inherit SIG_IGN for SIGPIPE/SIGTERM/SIGINT, nor a blocked signal mask.
    var attr: posix_spawnattr_t? = nil
    posix_spawnattr_init(&attr)
    defer { posix_spawnattr_destroy(&attr) }
    var defaults = sigset_t()
    sigemptyset(&defaults)
    sigaddset(&defaults, SIGPIPE)
    sigaddset(&defaults, SIGTERM)
    sigaddset(&defaults, SIGINT)
    var none = sigset_t()
    sigemptyset(&none)
    posix_spawnattr_setsigdefault(&attr, &defaults)
    posix_spawnattr_setsigmask(&attr, &none)
    posix_spawnattr_setflags(&attr, Int16(POSIX_SPAWN_SETSIGDEF | POSIX_SPAWN_SETSIGMASK))
    return posix_spawn(&pid, options.hostBinary.path, &fa, &attr, argv, envp)
  }
}

/// Reads the child's stderr for its whole life (so the pipe never fills) and reports "ready" once.
private func pumpStderr(fd: Int32, gate: ReadyGate) {
  Thread {
    var buf = [UInt8](repeating: 0, count: 4096)
    var tail: [UInt8] = []
    while true {
      let n = read(fd, &buf, buf.count)
      if n < 0 && errno == EINTR { continue }
      if n <= 0 { break }
      let window = tail + buf[0..<n]
      if !gate.decided, String(decoding: window, as: UTF8.self).contains("ready") {
        gate.decide(.ready)
      }
      tail = Array(window.suffix(4))
    }
    Darwin.close(fd)
    gate.decide(.closed)
  }.start()
}

private func cloexecPipe() throws -> (read: Int32, write: Int32) {
  var fds: [Int32] = [0, 0]
  guard pipe(&fds) == 0 else { throw HostError.spawn("pipe failed") }
  let r = fcntl(fds[0], F_DUPFD_CLOEXEC, 10)
  let w = fcntl(fds[1], F_DUPFD_CLOEXEC, 10)
  Darwin.close(fds[0])
  Darwin.close(fds[1])
  guard r >= 10, w >= 10 else {
    if r >= 0 { Darwin.close(r) }
    if w >= 0 { Darwin.close(w) }
    throw HostError.spawn("fcntl failed")
  }
  return (r, w)
}

/// Token channel: a socketpair, so writing to a child that already died returns EPIPE instead of raising SIGPIPE.
private func tokenChannel() throws -> (read: Int32, write: Int32) {
  var fds: [Int32] = [0, 0]
  guard socketpair(AF_UNIX, SOCK_STREAM, 0, &fds) == 0 else { throw HostError.spawn("socketpair failed") }
  let r = fcntl(fds[0], F_DUPFD_CLOEXEC, 10)
  let w = fcntl(fds[1], F_DUPFD_CLOEXEC, 10)
  Darwin.close(fds[0])
  Darwin.close(fds[1])
  guard r >= 10, w >= 10 else {
    if r >= 0 { Darwin.close(r) }
    if w >= 0 { Darwin.close(w) }
    throw HostError.spawn("fcntl failed")
  }
  var one: Int32 = 1
  setsockopt(w, SOL_SOCKET, SO_NOSIGPIPE, &one, socklen_t(MemoryLayout<Int32>.size))
  return (r, w)
}

private func writeAll(_ fd: Int32, _ bytes: [UInt8]) -> Bool {
  var off = 0
  while off < bytes.count {
    let n = bytes.withUnsafeBytes { Darwin.write(fd, $0.baseAddress! + off, bytes.count - off) }
    if n < 0 && errno == EINTR { continue }
    if n <= 0 { return false }
    off += n
  }
  return true
}

private func randomHex(_ n: Int) -> String {
  var b = [UInt8](repeating: 0, count: n)
  arc4random_buf(&b, n)
  return b.map { String(format: "%02x", $0) }.joined()
}

// MARK: state

/// Shared state of one host. It never refers to the `HostHandle`, so dropping the handle can stop the child.
final class HostCore: @unchecked Sendable {
  let options: HostOptions
  let launchHostBinaryKey: String
  let launchApproverKey: String?
  private let lock = NSLock()
  private var child: ChildProcess?
  private var token = ""
  private var lastPid: pid_t = 0
  private var generation: UInt64 = 0
  private var stopped = false
  private var observers: [UUID: @Sendable (HostEvent) -> Void] = [:]
  private var streams: [UUID: AsyncStream<HostEvent>.Continuation] = [:]

  init(options: HostOptions) {
    self.options = options
    self.launchHostBinaryKey = registryKey(options.hostBinary)
    self.launchApproverKey = options.targetApproverBinary.map(registryKey)
  }

  /// Returns a conflict description if `requested` differs from this handle's launch options.
  /// Compares canonicalized `hostBinary`, exact ordered `extraArguments`, and optional
  /// canonicalized `targetApproverBinary`. `environment` comparison is intentionally deferred
  /// pending a separate API decision.
  func optionsConflictReason(for requested: HostOptions) -> String? {
    var diffs: [String] = []
    let requestedBin = registryKey(requested.hostBinary)
    if launchHostBinaryKey != requestedBin {
      diffs.append("hostBinary (\(launchHostBinaryKey) != \(requestedBin))")
    }
    if options.extraArguments != requested.extraArguments {
      diffs.append("extraArguments (\(options.extraArguments) != \(requested.extraArguments))")
    }
    let requestedApprover = requested.targetApproverBinary.map(registryKey)
    if launchApproverKey != requestedApprover {
      diffs.append("targetApproverBinary (\(launchApproverKey ?? "nil") != \(requestedApprover ?? "nil"))")
    }
    return diffs.isEmpty ? nil : diffs.joined(separator: ", ")
  }

  private func exitHandler() -> @Sendable (ChildProcess, HostExitStatus) -> Void {
    return { [weak self] child, status in self?.childExited(child, status) }
  }

  func launchFirst() throws {
    let (c, t) = try HostLauncher.launch(options, onExit: exitHandler())
    lock.lock()
    child = c
    token = t
    lastPid = c.pid
    generation = 1
    stopped = false
    lock.unlock()
  }

  /// Clients connected through this handle. Weak: a client the caller drops is forgotten.
  private var clients: [WeakClient] = []

  func track(_ client: MonioHostClient) {
    lock.lock()
    clients.removeAll { $0.client == nil }
    clients.append(WeakClient(client))
    lock.unlock()
  }

  /// Invalidates every client connected before a restart. Runs BEFORE the old child is killed (fail closed), so their
  /// next call fails `stopped` + `hostRestarted` even when it races the kill.
  func invalidateClients() {
    lock.lock()
    let live = clients.compactMap { $0.client }
    clients = []
    lock.unlock()
    for c in live { c.invalidateForRestart() }
  }

  /// Kills the old child (not reported as a crash), launches a new one and bumps the generation.
  func relaunch() throws -> UInt64 {
    invalidateClients()
    lock.lock()
    let old = child
    child = nil
    lock.unlock()
    if let old {
      old.markExpectedAndKill()
      _ = old.wait(timeout: 5)
    }
    let (c, t) = try HostLauncher.launch(options, onExit: exitHandler())
    lock.lock()
    child = c
    token = t
    lastPid = c.pid
    generation += 1
    stopped = false
    let g = generation
    lock.unlock()
    return g
  }

  /// Kills and reaps the child. Idempotent.
  func stop() throws {
    lock.lock()
    if stopped {
      lock.unlock()
      return
    }
    stopped = true
    let c = child
    child = nil
    lock.unlock()
    guard let c else { return }
    c.markExpectedAndKill()
    if c.wait(timeout: 5) == nil { throw HostError.io("host did not exit after SIGKILL") }
  }

  var isRunning: Bool {
    lock.lock()
    defer { lock.unlock() }
    guard !stopped, let c = child else { return false }
    return c.status == nil
  }

  /// The in-memory token while the child is live; nil otherwise.
  func liveToken() -> String? {
    lock.lock()
    defer { lock.unlock() }
    guard !stopped, let c = child, c.status == nil else { return nil }
    return token
  }

  var currentPid: pid_t {
    lock.lock()
    defer { lock.unlock() }
    return lastPid
  }

  var currentGeneration: UInt64 {
    lock.lock()
    defer { lock.unlock() }
    return generation
  }

  func currentChild() -> ChildProcess? {
    lock.lock()
    defer { lock.unlock() }
    return child
  }

  private func childExited(_ c: ChildProcess, _ status: HostExitStatus) {
    guard !c.wasExpected else { return }
    lock.lock()
    let current = child === c
    lock.unlock()
    if current { emit(.exited(status: status)) }
  }

  func addObserver(_ handler: @escaping @Sendable (HostEvent) -> Void) {
    lock.lock()
    observers[UUID()] = handler
    lock.unlock()
  }

  func makeStream() -> AsyncStream<HostEvent> {
    let id = UUID()
    return AsyncStream { continuation in
      self.lock.lock()
      self.streams[id] = continuation
      self.lock.unlock()
      continuation.onTermination = { [weak self] _ in self?.removeStream(id) }
    }
  }

  private func removeStream(_ id: UUID) {
    lock.lock()
    streams[id] = nil
    lock.unlock()
  }

  /// Delivers outside the lock, so a handler may call back into the handle.
  func emit(_ event: HostEvent) {
    lock.lock()
    let obs = Array(observers.values)
    let conts = Array(streams.values)
    lock.unlock()
    for o in obs { o(event) }
    for c in conts { c.yield(event) }
  }
}

/// Process-wide registry: standardized runtime dir -> the live handle that owns its child. Weak, never keeps a host alive.
final class HostRegistry: @unchecked Sendable {
  static let shared = HostRegistry()
  let lock = NSLock()
  var table: [String: WeakHandle] = [:]
}

final class WeakHandle: @unchecked Sendable {
  weak var handle: HostHandle?
  init(handle: HostHandle) { self.handle = handle }
}

final class WeakClient: @unchecked Sendable {
  weak var client: MonioHostClient?
  init(_ client: MonioHostClient) { self.client = client }
}

func registryKey(_ dir: URL) -> String {
  // Resolve component-by-component left-to-right with POSIX `realpath(3)` before
  // folding `..`. Avoid `URL.standardizedFileURL`: it collapses `symlink/..`
  // lexically (mismatching POSIX and risking cross-dir handle aliasing) and
  // strips `/private` from `/private/tmp/...` on macOS.
  //
  // Known nuances:
  // - Dangling symlinks, `ELOOP`, or `EACCES` cause `realpath(3)` to return nil,
  //   leaving that component and its descendants as a lexical tail under the
  //   last resolved ancestor rather than colliding with `/`.
  // - On default case-insensitive APFS, differing casing on a non-existent
  //   component yields distinct keys before creation; once created, `realpath(3)`
  //   returns the on-disk casing for both.
  let inputPath = dir.path
  guard !inputPath.isEmpty else { return "" }
  let rawPath: String
  if inputPath.hasPrefix("/") {
    rawPath = inputPath
  } else {
    let cwd = FileManager.default.currentDirectoryPath
    rawPath = (cwd == "/" ? "" : cwd) + "/" + inputPath
  }

  var prefix = "/"
  var tail: [String] = []
  for part in rawPath.split(separator: "/", omittingEmptySubsequences: true) {
    let component = String(part)
    if component == "." { continue }
    if tail.isEmpty {
      if component == ".." {
        if prefix != "/" {
          let parent = URL(fileURLWithPath: prefix).deletingLastPathComponent().path
          prefix = parent.isEmpty ? "/" : parent
        }
      } else {
        let candidate = (prefix == "/" ? "" : prefix) + "/" + component
        if let resolved = realpathString(candidate) {
          prefix = resolved
        } else {
          tail.append(component)
        }
      }
    } else if component == ".." {
      tail.removeLast()
    } else {
      tail.append(component)
    }
  }
  return joinResolved(base: prefix, tail: tail)
}

private func realpathString(_ path: String) -> String? {
  guard let ptr = realpath(path, nil) else { return nil }
  defer { free(ptr) }
  return String(cString: ptr)
}

private func joinResolved(base: String, tail: [String]) -> String {
  guard !tail.isEmpty else { return base }
  let prefix = base == "/" ? "" : base
  return prefix + "/" + tail.joined(separator: "/")
}

// MARK: handle

/// One monio-host child, shared by every caller that starts the same runtime dir.
/// Dropping the last reference kills the child and reaps it.
public final class HostHandle: @unchecked Sendable {
  private let core: HostCore

  private init(core: HostCore) { self.core = core }

  deinit { try? core.stop() }

  /// Starts a host for `options.runtimeDir`, or returns the live handle that already owns it
  /// when launch options match (`hostBinary` and `targetApproverBinary` canonicalized, plus
  /// exact ordered `extraArguments`). If the live handle was started with differing options,
  /// throws `HostError.optionsMismatch` without spawning a second child or modifying the live
  /// handle. Note: `environment` comparison is intentionally deferred pending a separate API
  /// decision. Concurrent callers are serialized by the registry lock, so only one child is
  /// spawned.
  public static func start(_ options: HostOptions) throws -> HostHandle {
    let reg = HostRegistry.shared
    reg.lock.lock()
    defer { reg.lock.unlock() }
    let key = registryKey(options.runtimeDir)
    if let live = reg.table[key]?.handle, live.isRunning {
      if let reason = live.core.optionsConflictReason(for: options) {
        throw HostError.optionsMismatch(reason)
      }
      return live
    }
    let core = HostCore(options: options)
    try core.launchFirst()
    let handle = HostHandle(core: core)
    reg.table = reg.table.filter { $0.value.handle != nil }
    reg.table[key] = WeakHandle(handle: handle)
    return handle
  }

  /// 1 after start, +1 on every successful restart.
  public var generation: UInt64 { core.currentGeneration }

  /// Process id of the current (or last) child.
  public var pid: pid_t { core.currentPid }

  /// True while the child process is alive and the handle was not stopped.
  public var isRunning: Bool { core.isRunning }

  /// Connects a new authenticated client. The token is passed in memory and never written to disk.
  /// `expectedHostId` pins the host process: a different host (restarted) is refused as `stopped` + `hostRestarted`.
  public func connect(label: String, expectedHostId: String? = nil) throws -> MonioHostClient {
    guard let token = core.liveToken() else { throw HostError.notRunning }
    do {
      let client = try MonioHostClient(runtimeDir: core.options.runtimeDir.path, label: label, token: token,
                                       expectedHostId: expectedHostId)
      core.track(client)
      return client
    } catch let typed as MonioHostError {
      throw typed
    } catch {
      throw HostError.io(String(describing: error))
    }
  }

  /// Kills the old child, starts a new one and bumps the generation. Clients connected before this call fail their
  /// next call. Returns the new generation and emits `.restarted` once.
  public func restart() throws -> UInt64 {
    let gen: UInt64 = try {
      let reg = HostRegistry.shared
      reg.lock.lock()
      defer { reg.lock.unlock() }
      let key = registryKey(core.options.runtimeDir)
      if let other = reg.table[key]?.handle, other !== self, other.isRunning {
        throw HostError.io("another live handle owns this runtime dir")
      }
      let g = try core.relaunch()
      reg.table[key] = WeakHandle(handle: self)
      return g
    }()
    core.emit(.restarted(generation: gen))
    return gen
  }

  /// Kills and reaps the child. Idempotent: a second call returns without error.
  public func stop() throws {
    try core.stop()
  }

  /// Waits up to `timeout` for the child to exit (for example a crash). Returns its status, or nil on timeout.
  public func waitForExit(timeout: TimeInterval) -> HostExitStatus? {
    core.currentChild()?.wait(timeout: timeout)
  }

  /// Registers a callback for `HostEvent`s. Callbacks are kept for the life of the handle.
  public func onEvent(_ handler: @escaping @Sendable (HostEvent) -> Void) {
    core.addObserver(handler)
  }

  /// A stream of `HostEvent`s from now on. It ends when the consumer stops iterating.
  public func events() -> AsyncStream<HostEvent> {
    core.makeStream()
  }
}
