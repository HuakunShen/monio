import Foundation
import MonioHostClient
import MonioHostHandle
import XCTest

final class RuntimeManagerTests: XCTestCase {
  private func makeTempDir(_ tag: String) throws -> URL {
    let url = FileManager.default.temporaryDirectory
      .appendingPathComponent("mrt-\(tag)-\(arc4random() % 100_000)")
    try? FileManager.default.removeItem(at: url)
    try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
    try FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: url.path)
    return url
  }

  private func writeFakeHostScript(in dir: URL, name: String, delayMs: Int, failFirst: Bool = false) throws -> (bin: URL, log: URL) {
    let bin = dir.appendingPathComponent(name)
    let log = dir.appendingPathComponent("\(name).pids")
    let failFlag = dir.appendingPathComponent("\(name).failonce")
    if failFirst {
      try Data("1".utf8).write(to: failFlag)
    }
    let delaySec = String(format: "%.3f", Double(delayMs) / 1000.0)
    let script = """
    #!/bin/sh
    echo $$ >> "\(log.path)"
    if [ -f "\(failFlag.path)" ]; then
      rm -f "\(failFlag.path)"
      echo "simulated fail" >&2
      exit 1
    fi
    sleep \(delaySec)
    echo "ready" >&2
    trap 'exit 0' TERM INT
    while true; do sleep 1; done
    """
    try Data(script.utf8).write(to: bin)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: bin.path)
    return (bin, log)
  }

  private func spawnCount(_ log: URL) -> Int {
    guard let s = try? String(contentsOf: log, encoding: .utf8) else { return 0 }
    return s.split(whereSeparator: \.isNewline).filter { !$0.trimmingCharacters(in: .whitespaces).isEmpty }.count
  }

  func test32ConcurrentAcquiresHalfCancelledSharesSinglePid() async throws {
    let tmp = try makeTempDir("32way")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let rt = tmp.appendingPathComponent("rt")
    let (bin, log) = try writeFakeHostScript(in: tmp, name: "fake-host", delayMs: 200)

    let mgr = RuntimeManager(
      configuration: RuntimeConfiguration(
        hostOptions: HostOptions(hostBinary: bin, runtimeDir: rt),
        idleTimeoutSeconds: 5,
        maxStartRetries: 0,
        drainTimeoutSeconds: 0.5
      )
    )

    var tasks: [Task<RuntimeLease, Error>] = []
    for _ in 0..<32 {
      tasks.append(Task { try await mgr.acquire(profile: "studio") })
    }

    try await Task.sleep(nanoseconds: 60_000_000)
    for i in 0..<16 {
      tasks[i].cancel()
    }

    var leases: [RuntimeLease] = []
    var cancelledCount = 0
    for (i, t) in tasks.enumerated() {
      do {
        let lease = try await t.value
        leases.append(lease)
      } catch {
        XCTAssertLessThan(i, 16, "uncancelled task \(i) failed: \(error)")
        cancelledCount += 1
      }
    }

    XCTAssertEqual(cancelledCount, 16)
    XCTAssertEqual(leases.count, 16)
    XCTAssertEqual(Set(leases.map(\.pid)).count, 1)
    XCTAssertEqual(Set(leases.map(\.generation)), [1])
    XCTAssertEqual(spawnCount(log), 1)

    let snap = await mgr.snapshot()
    XCTAssertEqual(snap.state, .ready)
    XCTAssertEqual(snap.activeLeases, 16)

    for l in leases { l.close() }
    leases.removeAll()
    await mgr.shutdown()
    let endSnap = await mgr.snapshot()
    XCTAssertEqual(endSnap.state, .stopped)
  }

  func testBoundedRetryIdleReclaimAndStaleLeaseDrop() async throws {
    let tmp = try makeTempDir("retry-idle")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let rt = tmp.appendingPathComponent("rt")
    let (bin, log) = try writeFakeHostScript(in: tmp, name: "retry-host", delayMs: 20, failFirst: true)

    let mgr = RuntimeManager(
      configuration: RuntimeConfiguration(
        hostOptions: HostOptions(hostBinary: bin, runtimeDir: rt),
        idleTimeoutSeconds: 0.12,
        maxStartRetries: 1,
        drainTimeoutSeconds: 0.3
      )
    )

    let lease1 = try await mgr.acquire(profile: "cua")
    let pid1 = lease1.pid
    XCTAssertEqual(lease1.generation, 1)
    XCTAssertEqual(spawnCount(log), 2)

    let work = try await lease1.retainWork()
    lease1.close()
    try await Task.sleep(nanoseconds: 200_000_000)
    var snap = await mgr.snapshot()
    XCTAssertEqual(snap.state, .ready, "work guard must keep host alive across lease drop")
    XCTAssertEqual(snap.activeWork, 1)

    work.release()
    let deadline = Date().addingTimeInterval(2.0)
    while Date() < deadline {
      snap = await mgr.snapshot()
      if snap.state == .idle { break }
      try await Task.sleep(nanoseconds: 20_000_000)
    }
    XCTAssertEqual(snap.state, .idle)

    let lease2 = try await mgr.acquire(profile: "cua")
    XCTAssertEqual(lease2.generation, 2)
    XCTAssertNotEqual(lease2.pid, pid1)

    // Stale release of lease1 (already closed) or another gen-1 lease must not decrement gen-2 count.
    lease1.close()
    try await Task.sleep(nanoseconds: 30_000_000)
    snap = await mgr.snapshot()
    XCTAssertEqual(snap.activeLeases, 1)

    lease2.close()
    await mgr.shutdown()
    do {
      _ = try await mgr.acquire(profile: "cua")
      XCTFail("acquire after owner shutdown must fail")
    } catch {}
  }

  func testRealMonioHost32ConcurrentAcquiresAndClientSessions() async throws {
    guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
      throw XCTSkip("MONIO_HOST_BIN unset")
    }
    let tmp = try makeTempDir("real")
    defer { try? FileManager.default.removeItem(at: tmp) }
    let rt = tmp.appendingPathComponent("rt")
    let mgr = RuntimeManager(
      configuration: RuntimeConfiguration(
        hostOptions: HostOptions(
          hostBinary: URL(fileURLWithPath: p),
          runtimeDir: rt,
          extraArguments: ["--synthetic", "--approve", "all", "--grant", "metadata.list,target.select,screen.read"]
        ),
        idleTimeoutSeconds: 5,
        maxStartRetries: 0,
        drainTimeoutSeconds: 0.5
      )
    )

    var leases: [RuntimeLease] = []
    try await withThrowingTaskGroup(of: RuntimeLease.self) { group in
      for i in 0..<8 {
        group.addTask { try await mgr.acquire(profile: i.isMultiple(of: 2) ? "studio" : "cua") }
      }
      for try await l in group { leases.append(l) }
    }
    XCTAssertEqual(Set(leases.map(\.pid)).count, 1)
    let clientA = try await leases[0].openClient(purpose: "client-a")
    let clientB = try await leases[1].openClient(purpose: "client-b")
    let _ = try clientA.openSession(request: ["metadata.list", "target.select"])
    let _ = try clientB.openSession(request: ["metadata.list", "target.select", "screen.read"])
    XCTAssertFalse(try clientB.targets().isEmpty)
    for l in leases { l.close() }
    await mgr.shutdown()
  }
}
