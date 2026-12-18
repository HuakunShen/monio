// App-level shared private host lifecycle manager for Swift hosts (H1):
// actor-backed Idle -> Starting -> Ready -> Draining -> Stopped state machine sharing one
// HostHandle per owner domain, with cancellation-safe concurrent acquire coalescing,
// generation-scoped leases and work references, bounded launch retry, and idle reclaim.
import Foundation
import MonioHostClient

public enum RuntimeState: String, Sendable, Equatable {
  case idle
  case starting
  case ready
  case draining
  case stopped
}

public struct RuntimeConfiguration: Sendable {
  public let hostOptions: HostOptions
  public let idleTimeoutSeconds: TimeInterval
  public let maxStartRetries: Int
  public let drainTimeoutSeconds: TimeInterval

  public init(
    hostOptions: HostOptions,
    idleTimeoutSeconds: TimeInterval = 30,
    maxStartRetries: Int = 1,
    drainTimeoutSeconds: TimeInterval = 5
  ) {
    self.hostOptions = hostOptions
    self.idleTimeoutSeconds = max(0, idleTimeoutSeconds)
    self.maxStartRetries = max(0, maxStartRetries)
    self.drainTimeoutSeconds = max(0.1, drainTimeoutSeconds)
  }
}

public enum RuntimeLifecycleEvent: Sendable, Equatable {
  case starting(attempt: Int)
  case ready(generation: UInt64, pid: pid_t)
  case draining(generation: UInt64)
  case hostLost(generation: UInt64)
  case stopped
}

public struct RuntimeSnapshot: Sendable, Equatable {
  public let state: RuntimeState
  public let generation: UInt64
  public let pid: pid_t?
  public let activeLeases: Int
  public let activeWork: Int
}

private enum AcquireWaitError: Error {
  case ownerStopped
}

/// Generation-scoped capability lease returned by `RuntimeManager.acquire(profile:)`.
/// Does not expose stop, restart, launch options, or boot tokens.
public final class RuntimeLease: @unchecked Sendable {
  private let manager: RuntimeManager
  private let id: UInt64
  public let generation: UInt64
  public let pid: pid_t
  public let profile: String
  private let lock = NSLock()
  private var released = false

  fileprivate init(manager: RuntimeManager, id: UInt64, generation: UInt64, pid: pid_t, profile: String) {
    self.manager = manager
    self.id = id
    self.generation = generation
    self.pid = pid
    self.profile = profile
  }

  deinit {
    close()
  }

  public func openClient(purpose: String, expectedHostId: String? = nil) async throws -> MonioHostClient {
    let alreadyReleased: Bool = lock.withLock { released }
    if alreadyReleased { throw HostError.notRunning }
    return try await manager.openClient(leaseGeneration: generation, purpose: purpose, expectedHostId: expectedHostId)
  }

  public func retainWork() async throws -> RuntimeWorkGuard {
    let alreadyReleased: Bool = lock.withLock { released }
    if alreadyReleased { throw HostError.notRunning }
    return try await manager.retainWork(leaseGeneration: generation)
  }

  public func close() {
    let first: Bool = lock.withLock {
      if released { return false }
      released = true
      return true
    }
    guard first else { return }
    let m = manager, id = id, gen = generation
    Task { await m.releaseRef(id: id, generation: gen, isWork: false) }
  }
}

/// Keeps the host alive after clients disconnect while finalizing or exporting.
public final class RuntimeWorkGuard: @unchecked Sendable {
  private let manager: RuntimeManager
  private let id: UInt64
  public let generation: UInt64
  private let lock = NSLock()
  private var released = false

  fileprivate init(manager: RuntimeManager, id: UInt64, generation: UInt64) {
    self.manager = manager
    self.id = id
    self.generation = generation
  }

  deinit {
    release()
  }

  public func release() {
    let first: Bool = lock.withLock {
      if released { return false }
      released = true
      return true
    }
    guard first else { return }
    let m = manager, id = id, gen = generation
    Task { await m.releaseRef(id: id, generation: gen, isWork: true) }
  }
}

public actor RuntimeManager {
  private let config: RuntimeConfiguration
  private var state: RuntimeState = .idle
  private var generation: UInt64 = 0
  private var handle: HostHandle?
  private var activeLeases: Set<UInt64> = []
  private var activeWork: Set<UInt64> = []
  private var nextId: UInt64 = 1
  private var startTask: Task<HostHandle, Error>?
  private var launchAttemptId: UInt64 = 0
  private var drainWaitTask: Task<Void, Never>?
  private var idleTask: Task<Void, Never>?
  private var observers: [@Sendable (RuntimeLifecycleEvent) -> Void] = []
  private var drainWaiters: [CheckedContinuation<Void, Never>] = []

  public init(configuration: RuntimeConfiguration) {
    self.config = configuration
  }

  public func onEvent(_ handler: @escaping @Sendable (RuntimeLifecycleEvent) -> Void) {
    observers.append(handler)
  }

  private func emit(_ ev: RuntimeLifecycleEvent) {
    for fn in observers { fn(ev) }
  }

  public func snapshot() -> RuntimeSnapshot {
    RuntimeSnapshot(
      state: state,
      generation: generation,
      pid: (handle?.isRunning == true) ? handle?.pid : nil,
      activeLeases: activeLeases.count,
      activeWork: activeWork.count
    )
  }

  public func acquire(profile: String) async throws -> RuntimeLease {
    while true {
      try Task.checkCancellation()

      switch state {
      case .stopped:
        throw HostError.notRunning
      case .draining:
        await waitForDrainCompletion()
        continue
      case .ready:
        if let h = handle, h.isRunning {
          idleTask?.cancel()
          idleTask = nil
          let id = nextId
          nextId += 1
          activeLeases.insert(id)
          return RuntimeLease(manager: self, id: id, generation: generation, pid: h.pid, profile: profile)
        }
        // Child exited unexpectedly.
        let lostGen = generation
        handle = nil
        activeLeases.removeAll()
        activeWork.removeAll()
        idleTask?.cancel()
        idleTask = nil
        state = .idle
        emit(.hostLost(generation: lostGen))
        continue
      case .starting:
        guard let inFlight = startTask else {
          state = .idle
          continue
        }
        // Await completion safely: individual waiter cancellation never aborts the shared launch.
        _ = try await awaitSharedLaunch(inFlight)
        try Task.checkCancellation()
        continue
      case .idle:
        state = .starting
        idleTask?.cancel()
        idleTask = nil
        launchAttemptId += 1
        let attemptId = launchAttemptId
        let task = launchSharedTask(attemptId: attemptId)
        startTask = task
        _ = try await awaitSharedLaunch(task)
        try Task.checkCancellation()
        continue
      }
    }
  }

  private func launchSharedTask(attemptId: UInt64) -> Task<HostHandle, Error> {
    let opts = config.hostOptions
    let maxAttempts = config.maxStartRetries + 1
    let manager = self
    return Task.detached(priority: .userInitiated) {
      var lastErr: Error = HostError.notRunning
      var launched: HostHandle?
      for attempt in 1...maxAttempts {
        await manager.notifyStarting(attempt: attempt)
        do {
          launched = try HostHandle.start(opts)
          break
        } catch {
          lastErr = error
          Self.cleanStaleFiles(in: opts.runtimeDir)
        }
      }
      if let h = launched {
        await manager.completeLaunchSuccess(attemptId: attemptId, handle: h)
        return h
      } else {
        await manager.completeLaunchFailure(attemptId: attemptId)
        throw lastErr
      }
    }
  }

  private func completeLaunchSuccess(attemptId: UInt64, handle h: HostHandle) {
    guard launchAttemptId == attemptId else {
      try? h.stop()
      return
    }
    startTask = nil
    if state == .stopped || state == .draining {
      try? h.stop()
      return
    }
    generation += 1
    handle = h
    activeLeases.removeAll()
    activeWork.removeAll()
    state = .ready
    emit(.ready(generation: generation, pid: h.pid))
  }

  private func completeLaunchFailure(attemptId: UInt64) {
    guard launchAttemptId == attemptId else { return }
    startTask = nil
    if state == .starting {
      state = .idle
    }
  }

  private func notifyStarting(attempt: Int) {
    emit(.starting(attempt: attempt))
  }

  private static func cleanStaleFiles(in dir: URL) {
    for name in ["host.sock", "host.tmp", "host.token", "host.token.tmp", "host.lock"] {
      try? FileManager.default.removeItem(at: dir.appendingPathComponent(name))
    }
  }

  private func awaitSharedLaunch(_ task: Task<HostHandle, Error>) async throws -> HostHandle {
    try await withTaskCancellationHandler {
      try await task.value
    } onCancel: {
      // Deliberately do NOT cancel `task`: other concurrent acquires share the single launch.
    }
  }

  private func waitForDrainCompletion() async {
    await withCheckedContinuation { cont in
      drainWaiters.append(cont)
    }
  }

  private func resumeDrainWaiters() {
    let w = drainWaiters
    drainWaiters.removeAll()
    for c in w { c.resume() }
  }

  fileprivate func openClient(
    leaseGeneration: UInt64,
    purpose: String,
    expectedHostId: String?
  ) throws -> MonioHostClient {
    guard state == .ready, leaseGeneration == generation, let h = handle, h.isRunning else {
      throw HostError.notRunning
    }
    return try h.connect(label: purpose, expectedHostId: expectedHostId)
  }

  fileprivate func retainWork(leaseGeneration: UInt64) throws -> RuntimeWorkGuard {
    guard state == .ready, leaseGeneration == generation, let h = handle, h.isRunning else {
      throw HostError.notRunning
    }
    idleTask?.cancel()
    idleTask = nil
    let id = nextId
    nextId += 1
    activeWork.insert(id)
    return RuntimeWorkGuard(manager: self, id: id, generation: leaseGeneration)
  }

  fileprivate func releaseRef(id: UInt64, generation refGen: UInt64, isWork: Bool) {
    guard refGen == generation else { return }
    if isWork {
      activeWork.remove(id)
    } else {
      activeLeases.remove(id)
    }
    resumeDrainWaiters()
    if state == .ready, activeLeases.isEmpty, activeWork.isEmpty {
      scheduleIdleReclaim(expectedGeneration: generation)
    }
  }

  private func scheduleIdleReclaim(expectedGeneration: UInt64) {
    idleTask?.cancel()
    let timeoutNs = UInt64(config.idleTimeoutSeconds * 1_000_000_000)
    idleTask = Task {
      if timeoutNs > 0 {
        try? await Task.sleep(nanoseconds: timeoutNs)
      }
      if Task.isCancelled { return }
      await performIdleReclaim(expectedGeneration: expectedGeneration)
    }
  }

  private func performIdleReclaim(expectedGeneration: UInt64) async {
    guard state == .ready, generation == expectedGeneration, activeLeases.isEmpty, activeWork.isEmpty else {
      return
    }
    state = .draining
    emit(.draining(generation: expectedGeneration))
    let h = handle
    handle = nil
    if let h {
      _ = await Task.detached { try? h.stop() }.value
    }
    if state == .draining {
      state = .idle
    }
    resumeDrainWaiters()
  }

  public func shutdown() async {
    if state == .stopped { return }
    idleTask?.cancel()
    idleTask = nil
    let curGen = generation
    if state == .ready || state == .starting {
      state = .draining
      emit(.draining(generation: curGen))
    }

    let deadline = Date().addingTimeInterval(config.drainTimeoutSeconds)
    while (!activeLeases.isEmpty || !activeWork.isEmpty) && Date() < deadline {
      try? await Task.sleep(nanoseconds: 15_000_000)
    }

    activeLeases.removeAll()
    activeWork.removeAll()
    let h = handle
    handle = nil
    state = .stopped
    if let h {
      _ = await Task.detached { try? h.stop() }.value
    }
    resumeDrainWaiters()
    emit(.stopped)
  }
}
