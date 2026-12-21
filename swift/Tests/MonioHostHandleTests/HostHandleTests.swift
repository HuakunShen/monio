// HostHandle lifecycle against a REAL monio-host child process (SIMULATED provider: --synthetic).
// Needs MONIO_HOST_BIN=<path to monio-host>. Without it the host tests are skipped with a loud message.
import Darwin
import Foundation
import XCTest
import MonioHostClient
@testable import MonioHostHandle

private final class EventLog: @unchecked Sendable {
  private let lock = NSLock()
  private var items: [HostEvent] = []
  func append(_ e: HostEvent) {
    lock.lock()
    items.append(e)
    lock.unlock()
  }
  var all: [HostEvent] {
    lock.lock()
    defer { lock.unlock() }
    return items
  }
  var restarted: [UInt64] {
    all.compactMap { if case .restarted(let g) = $0 { return g } else { return nil } }
  }
  var exitedCount: Int {
    all.filter { if case .exited = $0 { return true } else { return false } }.count
  }
}

private func hostBinaryOrSkip() throws -> URL {
  guard let p = ProcessInfo.processInfo.environment["MONIO_HOST_BIN"], !p.isEmpty else {
    FileHandle.standardError.write(Data(
      "!!! MONIO_HOST_BIN is unset: HostHandle tests that need a real monio-host are SKIPPED. Set MONIO_HOST_BIN.\n".utf8))
    throw XCTSkip("MONIO_HOST_BIN unset")
  }
  return URL(fileURLWithPath: p)
}

/// Short unique root (the unix socket path is limited to 104 bytes).
private func scratchRoot(_ name: String) throws -> URL {
  let base = URL(fileURLWithPath: ProcessInfo.processInfo.environment["TMPDIR"] ?? "/Users/hk/.xross-tmp")
  let dir = base.appendingPathComponent("hh-\(getpid())-\(name)")
  try? FileManager.default.removeItem(at: dir)
  try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
  return dir
}

private func options(_ bin: URL, _ root: URL) -> HostOptions {
  HostOptions(
    hostBinary: bin,
    runtimeDir: root.appendingPathComponent("rt"),
    extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"])
}

private func processAlive(_ pid: pid_t) -> Bool { kill(pid, 0) == 0 }

final class HostHandleTests: XCTestCase {
  func testStartGivesGenerationOneAndDescribeWorks() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t1")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(options(bin, root))
    XCTAssertEqual(h.generation, 1)
    XCTAssertTrue(h.isRunning)
    let c = try h.connect(label: "hh-t1")
    let d = try c.call("host.describe") as? [String: Any]
    let methods = d?["methods"] as? [String] ?? []
    XCTAssertTrue(methods.contains("host.describe"), "host.describe must be listed, got \(methods.count) methods")
    c.close()
    try h.stop()
  }

  func testEightConcurrentStartsShareOneChild() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t2")
    defer { try? FileManager.default.removeItem(at: root) }
    let opts = options(bin, root)
    let gate = DispatchSemaphore(value: 0)
    let group = DispatchGroup()
    let lock = NSLock()
    var handles: [HostHandle] = []
    defer {
      for h in handles { try? h.stop() }
      handles.removeAll()
      try? FileManager.default.removeItem(at: root)
    }
    var failures = 0
    for _ in 0..<8 {
      group.enter()
      Thread {
        gate.wait()
        do {
          let h = try HostHandle.start(opts)
          lock.lock(); handles.append(h); lock.unlock()
        } catch {
          lock.lock(); failures += 1; lock.unlock()
        }
        group.leave()
      }.start()
    }
    for _ in 0..<8 { gate.signal() }
    group.wait()
    XCTAssertEqual(failures, 0)
    XCTAssertEqual(handles.count, 8)
    let pids = Set(handles.map { $0.pid })
    XCTAssertEqual(pids.count, 1, "exactly one child, got \(pids)")
    XCTAssertTrue(handles.allSatisfy { $0.generation == 1 })
    XCTAssertTrue(handles.allSatisfy { $0 === handles[0] }, "every start returns the same handle")
    try handles[0].stop()
  }

  func testRestartBumpsGenerationInvalidatesOldClientAndEmitsRestartedOnce() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t3")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(options(bin, root))
    let log = EventLog()
    h.onEvent { log.append($0) }
    let old = try h.connect(label: "hh-old")
    _ = try old.call("host.describe")

    let g = try h.restart()
    XCTAssertEqual(g, 2)
    XCTAssertEqual(h.generation, 2)
    XCTAssertThrowsError(try old.call("host.describe"), "a client connected before restart must fail its next call")

    let new = try h.connect(label: "hh-new")
    XCTAssertNotNil(try new.call("host.describe") as? [String: Any])
    XCTAssertEqual(log.restarted, [2], ".restarted emitted exactly once, with the new generation")
    XCTAssertEqual(log.exitedCount, 0, "a restart this handle initiated is not reported as a crash")
    old.close()
    new.close()
    try h.stop()
  }

  func testStopIsIdempotentAndConnectAfterStopIsNotRunning() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t4")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(options(bin, root))
    try h.stop()
    try h.stop()
    XCTAssertFalse(h.isRunning)
    XCTAssertThrowsError(try h.connect(label: "hh-t4")) { error in
      XCTAssertEqual(error as? HostError, .notRunning)
    }
  }

  func testSigkillOfChildIsDetectedAsCrashWithinThreeSeconds() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t5")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(options(bin, root))
    let log = EventLog()
    h.onEvent { log.append($0) }
    let pid = h.pid
    XCTAssertEqual(kill(pid, SIGKILL), 0)
    let status = h.waitForExit(timeout: 3)
    XCTAssertEqual(status, .signaled(signal: SIGKILL), "the crash must be visible within 3 s")
    XCTAssertFalse(h.isRunning)
    XCTAssertEqual(log.exitedCount, 1, ".exited emitted once for the crash")
    XCTAssertThrowsError(try h.connect(label: "hh-t5")) { error in
      XCTAssertEqual(error as? HostError, .notRunning)
    }
  }

  func testReleasingTheLastHandleLeavesNoProcess() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t6")
    defer { try? FileManager.default.removeItem(at: root) }
    var h: HostHandle? = try HostHandle.start(options(bin, root))
    let pid = h!.pid
    XCTAssertTrue(processAlive(pid))
    h = nil
    XCTAssertFalse(processAlive(pid), "no host process may outlive the last handle")
  }

  func testMissingBinaryIsATypedSpawnError() throws {
    let root = try scratchRoot("t7")
    defer { try? FileManager.default.removeItem(at: root) }
    let o = HostOptions(hostBinary: root.appendingPathComponent("no-such-monio-host"),
                        runtimeDir: root.appendingPathComponent("rt"),
                        extraArguments: ["--synthetic"])
    XCTAssertThrowsError(try HostHandle.start(o)) { error in
      guard case HostError.spawn = error else {
        return XCTFail("expected HostError.spawn, got \(error)")
      }
    }
  }

  func testHostIsStartedWithTokenFd() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t8")
    defer { try? FileManager.default.removeItem(at: root) }
    let h = try HostHandle.start(options(bin, root))
    defer { try? h.stop() }
    let ps = Process()
    ps.executableURL = URL(fileURLWithPath: "/bin/ps")
    ps.arguments = ["-o", "command=", "-p", "\(h.pid)"]
    let out = Pipe()
    ps.standardOutput = out
    try ps.run()
    let data = out.fileHandleForReading.readDataToEndOfFile()
    ps.waitUntilExit()
    let command = String(decoding: data, as: UTF8.self)
    XCTAssertTrue(command.contains("--token-fd 3"), "child command line: \(command)")
    XCTAssertTrue(command.contains("--require-challenge"), "child command line: \(command)")
    XCTAssertFalse(FileManager.default.fileExists(atPath: root.appendingPathComponent("rt/host.token").path),
                   "the token must not be written to disk by this handle")
  }

  func testTargetApproverBinaryFlagPassedWhenConfigured() throws {
    let bin = try hostBinaryOrSkip()
    let root = try scratchRoot("t9")
    defer { try? FileManager.default.removeItem(at: root) }
    var defaultOpts = options(bin, root)
    XCTAssertNil(defaultOpts.targetApproverBinary)
    let approver = root.appendingPathComponent("approver.sh")
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: approver)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: approver.path)
    defaultOpts.extraArguments = ["--synthetic", "--grant", "screen.read"]
    defaultOpts.targetApproverBinary = approver
    let h = try HostHandle.start(defaultOpts)
    defer { try? h.stop() }
    let ps = Process()
    ps.executableURL = URL(fileURLWithPath: "/bin/ps")
    ps.arguments = ["-o", "command=", "-p", "\(h.pid)"]
    let out = Pipe()
    ps.standardOutput = out
    try ps.run()
    let data = out.fileHandleForReading.readDataToEndOfFile()
    ps.waitUntilExit()
    let command = String(decoding: data, as: UTF8.self)
    XCTAssertTrue(command.contains("--target-approval-cmd \(approver.path)"), "child command line: \(command)")
  }

  func testRegistryKeyNormalizesSymlinkAncestorsAndNonexistentNestedPaths() throws {
    let base = URL(fileURLWithPath: "/private/tmp/hh-key-\(getpid())-\(UUID().uuidString.prefix(8))")
    let realDir = base.appendingPathComponent("real")
    let realSubDir = realDir.appendingPathComponent("sub")
    let linkDir = base.appendingPathComponent("link")
    let linkSubDir = base.appendingPathComponent("link-sub")
    let chainLink1 = base.appendingPathComponent("chain1")
    let chainLink2 = base.appendingPathComponent("chain2")
    let danglingLink = base.appendingPathComponent("dangling")
    let missingTarget = base.appendingPathComponent("missing/target")
    defer { try? FileManager.default.removeItem(at: base) }
    try FileManager.default.createDirectory(at: realSubDir, withIntermediateDirectories: true)
    try FileManager.default.createSymbolicLink(at: linkDir, withDestinationURL: realDir)
    try FileManager.default.createSymbolicLink(at: linkSubDir, withDestinationURL: realSubDir)
    try FileManager.default.createSymbolicLink(at: chainLink1, withDestinationURL: realDir)
    try FileManager.default.createSymbolicLink(at: chainLink2, withDestinationURL: chainLink1)
    try FileManager.default.createSymbolicLink(at: danglingLink, withDestinationURL: missingTarget)

    let canonicalNested = realDir.appendingPathComponent("nested/deep/rt")
    let symlinkNested = linkDir.appendingPathComponent("nested/deep/rt")
    let messySymlink = URL(fileURLWithPath: linkDir.path + "/./skip/../nested/deep/rt/")
    let expected = canonicalNested.path

    // Before the nested runtimeDir exists on disk, all forms must match.
    XCTAssertEqual(registryKey(canonicalNested), expected)
    XCTAssertEqual(registryKey(symlinkNested), expected)
    XCTAssertEqual(registryKey(messySymlink), expected)

    // After creation on disk, the key must stay identical.
    try FileManager.default.createDirectory(at: canonicalNested, withIntermediateDirectories: true)
    XCTAssertEqual(registryKey(canonicalNested), expected)
    XCTAssertEqual(registryKey(symlinkNested), expected)
    XCTAssertEqual(registryKey(messySymlink), expected)

    // P1: `..` after an existing symlink must follow the symlink first (POSIX semantics).
    let dotDotViaLink = URL(fileURLWithPath: linkSubDir.path + "/../other/rt")
    let realOtherRt = realDir.appendingPathComponent("other/rt")
    let wrongLexicalOtherRt = base.appendingPathComponent("other/rt")
    XCTAssertEqual(registryKey(dotDotViaLink), realOtherRt.path)
    XCTAssertNotEqual(registryKey(dotDotViaLink), wrongLexicalOtherRt.path)

    // Symlink chain: link2 -> link1 -> real/rt
    XCTAssertEqual(registryKey(chainLink2.appendingPathComponent("nested/deep/rt")), expected)

    // Dangling symlink stays distinct under its resolved parent and never maps to "/".
    let danglingKey = registryKey(danglingLink)
    XCTAssertEqual(danglingKey, base.appendingPathComponent("dangling").path)
    XCTAssertNotEqual(danglingKey, "/")
    XCTAssertNotEqual(danglingKey, missingTarget.path)

    // Root and repeated/trailing slashes.
    XCTAssertEqual(registryKey(URL(fileURLWithPath: "/")), "/")
    XCTAssertEqual(registryKey(URL(fileURLWithPath: "///")), "/")

    // Empty path must not collapse to "/".
    XCTAssertEqual(registryKey(URL(string: "http://example.invalid")!), "")

    // Relative non-file URL resolves against current working directory.
    let relativeURL = URL(string: "relative/rt")!
    let expectedRelative = registryKey(
      URL(fileURLWithPath: FileManager.default.currentDirectoryPath).appendingPathComponent("relative/rt")
    )
    XCTAssertEqual(registryKey(relativeURL), expectedRelative)

    // Check /tmp -> /private/tmp alias for a non-existent child when /tmp is symlinked.
    let tmpProbe = URL(fileURLWithPath: "/tmp/hh-nonexistent-\(getpid())-\(UUID().uuidString.prefix(8))/rt")
    let privateProbe = URL(fileURLWithPath: "/private" + tmpProbe.path)
    XCTAssertEqual(registryKey(tmpProbe), registryKey(privateProbe))
  }

  func testConcurrentStartsViaSymlinkAndCanonicalPathsShareOneChild() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("t10")
    var handles: [HostHandle] = []
    defer {
      for h in handles { try? h.stop() }
      handles.removeAll()
      try? FileManager.default.removeItem(at: base)
    }
    let realBase = base.appendingPathComponent("r")
    let linkBase = base.appendingPathComponent("l")
    try FileManager.default.createDirectory(at: realBase, withIntermediateDirectories: true)
    try FileManager.default.createSymbolicLink(at: linkBase, withDestinationURL: realBase)

    let realRt = realBase.appendingPathComponent("rt")
    let linkRt = linkBase.appendingPathComponent("rt")
    let messyRt = URL(fileURLWithPath: linkBase.path + "/./a/../rt/")
    let optVariants = [
      HostOptions(hostBinary: bin, runtimeDir: realRt,
                  extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]),
      HostOptions(hostBinary: bin, runtimeDir: linkRt,
                  extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]),
      HostOptions(hostBinary: bin, runtimeDir: messyRt,
                  extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]),
    ]

    let gate = DispatchSemaphore(value: 0)
    let group = DispatchGroup()
    let lock = NSLock()
    var failures = 0
    for i in 0..<8 {
      let opts = optVariants[i % optVariants.count]
      group.enter()
      Thread {
        gate.wait()
        do {
          let h = try HostHandle.start(opts)
          lock.lock(); handles.append(h); lock.unlock()
        } catch {
          lock.lock(); failures += 1; lock.unlock()
        }
        group.leave()
      }.start()
    }
    for _ in 0..<8 { gate.signal() }
    group.wait()
    XCTAssertEqual(failures, 0)
    XCTAssertEqual(handles.count, 8)
    let pids = Set(handles.map { $0.pid })
    XCTAssertEqual(pids.count, 1, "exactly one child, got \(pids)")
    XCTAssertTrue(handles.allSatisfy { $0.generation == 1 })
    XCTAssertTrue(handles.allSatisfy { $0 === handles[0] }, "every start returns the same handle")
    try handles[0].stop()
  }

  func testConcurrentStartsViaSymlinkDotDotAndCanonicalPathsShareOneChild() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("t11")
    var handles: [HostHandle] = []
    defer {
      for h in handles { try? h.stop() }
      handles.removeAll()
      try? FileManager.default.removeItem(at: base)
    }
    let realBase = base.appendingPathComponent("r")
    let realSub = realBase.appendingPathComponent("sub")
    let linkSub = base.appendingPathComponent("ls")
    try FileManager.default.createDirectory(at: realSub, withIntermediateDirectories: true)
    try FileManager.default.createSymbolicLink(at: linkSub, withDestinationURL: realSub)

    let canonicalRt = realBase.appendingPathComponent("o/rt")
    let dotDotViaLinkRt = URL(fileURLWithPath: linkSub.path + "/../o/rt")
    let optVariants = [
      HostOptions(hostBinary: bin, runtimeDir: canonicalRt,
                  extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]),
      HostOptions(hostBinary: bin, runtimeDir: dotDotViaLinkRt,
                  extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]),
    ]

    let gate = DispatchSemaphore(value: 0)
    let group = DispatchGroup()
    let lock = NSLock()
    var failures = 0
    for i in 0..<8 {
      let opts = optVariants[i % optVariants.count]
      group.enter()
      Thread {
        gate.wait()
        do {
          let h = try HostHandle.start(opts)
          lock.lock(); handles.append(h); lock.unlock()
        } catch {
          lock.lock(); failures += 1; lock.unlock()
        }
        group.leave()
      }.start()
    }
    for _ in 0..<8 { gate.signal() }
    group.wait()
    XCTAssertEqual(failures, 0)
    XCTAssertEqual(handles.count, 8)
    let pids = Set(handles.map { $0.pid })
    XCTAssertEqual(pids.count, 1, "exactly one child, got \(pids)")
    XCTAssertTrue(handles.allSatisfy { $0.generation == 1 })
    XCTAssertTrue(handles.allSatisfy { $0 === handles[0] }, "every start returns the same handle")
    try handles[0].stop()
  }

  func testSharedOptionsSymlinkEquivalentPathsReuseOneHandle() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("opt-same")
    var h1: HostHandle?
    var h2: HostHandle?
    defer {
      try? h2?.stop()
      try? h1?.stop()
      h2 = nil
      h1 = nil
      try? FileManager.default.removeItem(at: base)
    }

    let approver = base.appendingPathComponent("approver.sh")
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: approver)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: approver.path)

    let binLink = base.appendingPathComponent("monio-host-link")
    let approverLink = base.appendingPathComponent("approver-link.sh")
    try FileManager.default.createSymbolicLink(at: binLink, withDestinationURL: bin)
    try FileManager.default.createSymbolicLink(at: approverLink, withDestinationURL: approver)

    let rt = base.appendingPathComponent("rt")
    let args = ["--synthetic", "--grant", "screen.read"]
    h1 = try HostHandle.start(HostOptions(
      hostBinary: bin, runtimeDir: rt, extraArguments: args, targetApproverBinary: approver))
    // Symlink-equivalent hostBinary & targetApproverBinary plus different environment must still share.
    h2 = try HostHandle.start(HostOptions(
      hostBinary: binLink, runtimeDir: rt, extraArguments: args,
      environment: ProcessInfo.processInfo.environment.merging(["MONIO_ENV_PROBE": "1"]) { _, new in new },
      targetApproverBinary: approverLink))
    XCTAssertTrue(h1 === h2)
    XCTAssertEqual(h1?.pid, h2?.pid)
    XCTAssertEqual(h1?.generation, 1)
  }

  func testSharedOptionsMismatchThrowsTypedErrorWithoutReplacingLiveChild() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("opt-diff")
    var h1: HostHandle?
    defer {
      try? h1?.stop()
      h1 = nil
      try? FileManager.default.removeItem(at: base)
    }

    let approverA = base.appendingPathComponent("approver-a.sh")
    let approverB = base.appendingPathComponent("approver-b.sh")
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: approverA)
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: approverB)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: approverA.path)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: approverB.path)

    let rt = base.appendingPathComponent("rt")
    let baseArgs = ["--synthetic", "--approve", "all", "--grant", "screen.read"]
    h1 = try HostHandle.start(HostOptions(
      hostBinary: bin, runtimeDir: rt, extraArguments: baseArgs, targetApproverBinary: nil))
    let originalPid = h1!.pid

    // 1. Differing hostBinary
    let diffBinOpts = HostOptions(
      hostBinary: base.appendingPathComponent("other-monio-host"),
      runtimeDir: rt, extraArguments: baseArgs, targetApproverBinary: nil)
    XCTAssertThrowsError(try HostHandle.start(diffBinOpts)) { error in
      guard case HostError.optionsMismatch(let msg) = error else {
        return XCTFail("expected HostError.optionsMismatch, got \(error)")
      }
      XCTAssertTrue(msg.contains("hostBinary"), "expected hostBinary in \(msg)")
    }

    // 2. Differing extraArguments
    let diffArgsOpts = HostOptions(
      hostBinary: bin, runtimeDir: rt,
      extraArguments: ["--synthetic", "--approve", "none", "--grant", "metadata.list"],
      targetApproverBinary: nil)
    XCTAssertThrowsError(try HostHandle.start(diffArgsOpts)) { error in
      guard case HostError.optionsMismatch(let msg) = error else {
        return XCTFail("expected HostError.optionsMismatch, got \(error)")
      }
      XCTAssertTrue(msg.contains("extraArguments"), "expected extraArguments in \(msg)")
    }

    // 3. Differing targetApproverBinary (nil vs path A)
    let diffApproverNilOpts = HostOptions(
      hostBinary: bin, runtimeDir: rt, extraArguments: baseArgs, targetApproverBinary: approverA)
    XCTAssertThrowsError(try HostHandle.start(diffApproverNilOpts)) { error in
      guard case HostError.optionsMismatch(let msg) = error else {
        return XCTFail("expected HostError.optionsMismatch, got \(error)")
      }
      XCTAssertTrue(msg.contains("targetApproverBinary"), "expected targetApproverBinary in \(msg)")
    }

    // Live handle must remain untouched.
    XCTAssertTrue(h1!.isRunning)
    XCTAssertEqual(h1!.pid, originalPid)
    XCTAssertEqual(h1!.generation, 1)

    // 4. Differing targetApproverBinary (path A vs path B) after restart with approverA
    try h1!.stop()
    let approverArgs = ["--synthetic", "--grant", "screen.read"]
    var hA: HostHandle? = try HostHandle.start(HostOptions(
      hostBinary: bin, runtimeDir: rt, extraArguments: approverArgs, targetApproverBinary: approverA))
    defer { try? hA?.stop(); hA = nil }
    let diffApproverBOpts = HostOptions(
      hostBinary: bin, runtimeDir: rt, extraArguments: approverArgs, targetApproverBinary: approverB)
    XCTAssertThrowsError(try HostHandle.start(diffApproverBOpts)) { error in
      guard case HostError.optionsMismatch(let msg) = error else {
        return XCTFail("expected HostError.optionsMismatch, got \(error)")
      }
      XCTAssertTrue(msg.contains("targetApproverBinary"), "expected targetApproverBinary in \(msg)")
    }
    XCTAssertTrue(hA!.isRunning)
  }

  func testConcurrentStartsWithMismatchedOptionsSpawnOneChildAndRejectConflicts() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("opt-race")
    var handles: [HostHandle] = []
    defer {
      for h in handles { try? h.stop() }
      handles.removeAll()
      try? FileManager.default.removeItem(at: base)
    }

    let rt = base.appendingPathComponent("rt")
    let optsA = HostOptions(
      hostBinary: bin, runtimeDir: rt,
      extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"])
    let optsB = HostOptions(
      hostBinary: bin, runtimeDir: rt,
      extraArguments: ["--synthetic", "--approve", "none", "--grant", "metadata.list"])

    let gate = DispatchSemaphore(value: 0)
    let group = DispatchGroup()
    let lock = NSLock()
    var mismatches = 0
    var otherErrors: [Error] = []

    for i in 0..<8 {
      let opts = i.isMultiple(of: 2) ? optsA : optsB
      group.enter()
      Thread {
        gate.wait()
        do {
          let h = try HostHandle.start(opts)
          lock.lock(); handles.append(h); lock.unlock()
        } catch HostError.optionsMismatch {
          lock.lock(); mismatches += 1; lock.unlock()
        } catch {
          lock.lock(); otherErrors.append(error); lock.unlock()
        }
        group.leave()
      }.start()
    }
    for _ in 0..<8 { gate.signal() }
    group.wait()

    XCTAssertTrue(otherErrors.isEmpty, "unexpected errors: \(otherErrors)")
    XCTAssertEqual(handles.count, 4, "exactly one option group (4 threads) must succeed")
    XCTAssertEqual(mismatches, 4, "the conflicting option group (4 threads) must fail with optionsMismatch")
    XCTAssertEqual(Set(handles.map(\.pid)).count, 1)
    XCTAssertTrue(handles.allSatisfy { $0 === handles[0] })
    XCTAssertTrue(handles.allSatisfy { $0.generation == 1 })
  }

  func testStartWithDifferentOptionsSucceedsAfterStop() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("opt-after-stop")
    var h1: HostHandle?
    var h2: HostHandle?
    defer {
      try? h2?.stop()
      try? h1?.stop()
      h2 = nil
      h1 = nil
      try? FileManager.default.removeItem(at: base)
    }

    let rt = base.appendingPathComponent("rt")
    h1 = try HostHandle.start(HostOptions(
      hostBinary: bin, runtimeDir: rt,
      extraArguments: ["--synthetic", "--approve", "all", "--grant", "screen.read"]))
    let pid1 = h1!.pid
    try h1!.stop()
    XCTAssertFalse(h1!.isRunning)

    h2 = try HostHandle.start(HostOptions(
      hostBinary: bin, runtimeDir: rt,
      extraArguments: ["--synthetic", "--approve", "none", "--grant", "metadata.list"]))
    XCTAssertTrue(h2!.isRunning)
    XCTAssertFalse(h2 === h1)
    XCTAssertNotEqual(h2!.pid, pid1)
    XCTAssertEqual(h2!.generation, 1)
  }

  func testOptionsMismatchRedactsOldAndNewSentinelsInDescriptionAndDebug() throws {
    let base = try scratchRoot("opt-redact")
    var h1: HostHandle?
    defer {
      try? h1?.stop()
      h1 = nil
      try? FileManager.default.removeItem(at: base)
    }

    let oldBinSentinel = "OLD_SENTINEL_BIN_ALPHA"
    let newBinSentinel = "NEW_SENTINEL_BIN_BETA"
    let oldArgSentinel = "OLD_SENTINEL_ARG_ALPHA"
    let newArgSentinel = "NEW_SENTINEL_ARG_BETA"
    let oldApproverSentinel = "OLD_SENTINEL_APPROVER_ALPHA"
    let newApproverSentinel = "NEW_SENTINEL_APPROVER_BETA"

    let stubHost = base.appendingPathComponent("stub-host.sh")
    try Data("#!/bin/sh\necho ready >&2\ntrap 'exit 0' TERM INT\nwhile true; do sleep 1; done\n".utf8).write(to: stubHost)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: stubHost.path)

    let oldBinLink = base.appendingPathComponent(oldBinSentinel)
    let newBinPath = base.appendingPathComponent(newBinSentinel)
    let oldApprover = base.appendingPathComponent(oldApproverSentinel)
    let newApprover = base.appendingPathComponent(newApproverSentinel)
    try FileManager.default.createSymbolicLink(at: oldBinLink, withDestinationURL: stubHost)
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: oldApprover)
    try Data("#!/bin/sh\nexit 1\n".utf8).write(to: newApprover)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: oldApprover.path)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: newApprover.path)

    let rt = base.appendingPathComponent("rt")
    h1 = try HostHandle.start(HostOptions(
      hostBinary: oldBinLink,
      runtimeDir: rt,
      extraArguments: ["--synthetic", oldArgSentinel],
      targetApproverBinary: oldApprover
    ))

    let conflicting = HostOptions(
      hostBinary: newBinPath,
      runtimeDir: rt,
      extraArguments: ["--synthetic", newArgSentinel],
      targetApproverBinary: newApprover
    )
    var captured: Error?
    XCTAssertThrowsError(try HostHandle.start(conflicting)) { captured = $0 }
    guard let err = captured as? HostError, case .optionsMismatch = err else {
      return XCTFail("expected HostError.optionsMismatch, got \(String(describing: captured))")
    }

    let descriptionText = String(describing: err)
    let debugText = String(reflecting: err)
    for text in [descriptionText, debugText] {
      XCTAssertTrue(text.contains("hostBinary"))
      XCTAssertTrue(text.contains("extraArguments"))
      XCTAssertTrue(text.contains("targetApproverBinary"))
      for secret in [oldBinSentinel, newBinSentinel, oldArgSentinel, newArgSentinel, oldApproverSentinel, newApproverSentinel] {
        XCTAssertFalse(text.contains(secret), "redaction failed for sentinel")
      }
    }
  }

  func testSymlinkAliasReusesHandleAndRetargetedSymlinkIsRejected() throws {
    let bin = try hostBinaryOrSkip()
    let base = try scratchRoot("opt-retarget")
    var h1: HostHandle?
    var h2: HostHandle?
    defer {
      try? h2?.stop()
      try? h1?.stop()
      h2 = nil
      h1 = nil
      try? FileManager.default.removeItem(at: base)
    }

    let target2 = base.appendingPathComponent("target2-host")
    try Data("#!/bin/sh\necho ready >&2\nexit 0\n".utf8).write(to: target2)
    try FileManager.default.setAttributes([.posixPermissions: 0o755], ofItemAtPath: target2.path)

    let aliasA = base.appendingPathComponent("aliasA")
    let aliasB = base.appendingPathComponent("aliasB")
    try FileManager.default.createSymbolicLink(at: aliasA, withDestinationURL: bin)
    try FileManager.default.createSymbolicLink(at: aliasB, withDestinationURL: bin)

    let rt = base.appendingPathComponent("rt")
    let args = ["--synthetic", "--approve", "all", "--grant", "screen.read"]
    h1 = try HostHandle.start(HostOptions(hostBinary: aliasA, runtimeDir: rt, extraArguments: args))
    let originalPid = h1!.pid

    // aliasB -> target1 reuses the exact same handle & PID.
    h2 = try HostHandle.start(HostOptions(hostBinary: aliasB, runtimeDir: rt, extraArguments: args))
    XCTAssertTrue(h1 === h2)
    XCTAssertEqual(h2!.pid, originalPid)

    // Repoint BOTH aliasA (original startup symlink) and aliasB to target2 while live.
    try FileManager.default.removeItem(at: aliasA)
    try FileManager.default.removeItem(at: aliasB)
    try FileManager.default.createSymbolicLink(at: aliasA, withDestinationURL: target2)
    try FileManager.default.createSymbolicLink(at: aliasB, withDestinationURL: target2)

    for retargeted in [aliasA, aliasB] {
      XCTAssertThrowsError(try HostHandle.start(HostOptions(
        hostBinary: retargeted, runtimeDir: rt, extraArguments: args
      ))) { error in
        guard case HostError.optionsMismatch(let fields) = error else {
          return XCTFail("expected HostError.optionsMismatch, got \(error)")
        }
        XCTAssertEqual(fields, "hostBinary")
      }
    }

    // Original live handle, identity, and child PID stay completely unchanged.
    XCTAssertTrue(h1!.isRunning)
    XCTAssertTrue(h1 === h2)
    XCTAssertEqual(h1!.pid, originalPid)
    XCTAssertEqual(h1!.generation, 1)
  }
}
