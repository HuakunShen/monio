import XCTest
import Foundation
@testable import MonioRecordManifest

/// Locates the single source of truth for manifest vectors: `native/record-manifest/shared-fixtures/`.
/// Found from this file's path (#filePath), so it works from any checkout. Fails loudly if missing.
enum SharedFixtureLocation {
  static var directory: URL {
    URL(fileURLWithPath: #filePath)
      .deletingLastPathComponent()  // MonioRecordManifestTests
      .deletingLastPathComponent()  // Tests
      .deletingLastPathComponent()  // swift
      .deletingLastPathComponent()  // repository root
      .appendingPathComponent("native/record-manifest/shared-fixtures", isDirectory: true)
  }

  static func data(_ name: String) throws -> Data {
    let url = directory.appendingPathComponent("\(name).json")
    return try XCTUnwrap(try? Data(contentsOf: url), "shared fixture missing: \(url.path)")
  }

  static func expectation(_ name: String) throws -> [String: Any] {
    let url = directory.appendingPathComponent("\(name).expect.json")
    let data = try XCTUnwrap(try? Data(contentsOf: url), "expectation file missing: \(url.path)")
    return try XCTUnwrap(try JSONSerialization.jsonObject(with: data) as? [String: Any], "bad expectation: \(url.path)")
  }

  /// Fixture names (without `.json`), from a directory scan. Excludes `.expect.json` files.
  static func names() throws -> [String] {
    let items = try XCTUnwrap(try? FileManager.default.contentsOfDirectory(atPath: directory.path),
                              "shared fixtures directory missing: \(directory.path)")
    let names = items.filter { $0.hasSuffix(".json") && !$0.hasSuffix(".expect.json") }
      .map { String($0.dropLast(".json".count)) }
      .sorted()
    XCTAssertGreaterThanOrEqual(names.count, 6, "expected at least 6 shared fixtures, found \(names)")
    return names
  }

  static func decodes(_ name: String) throws -> Bool {
    try XCTUnwrap(try expectation(name)["decodes"] as? Bool, "\(name).expect.json needs decodes")
  }
}

final class SharedFixturesTests: XCTestCase {
  /// Checks one document against the expectation file. `label` names the source in failures.
  private func check(_ label: String, _ data: Data, _ expect: [String: Any]) {
    let shouldDecode = expect["decodes"] as? Bool ?? true
    if (expect["schema"] as? String) == PointerTrackSidecar.schemaName {
      XCTAssertThrowsError(try ManifestCodec.decode(data), "\(label): pointer sidecar must not decode as recording manifest") {
        XCTAssertEqual($0 as? ManifestError, .notAManifest)
      }
      do {
        let s = try PointerTrackCodec.decode(data)
        XCTAssertTrue(shouldDecode, "\(label): expected a pointer sidecar refusal, but it decoded")
        XCTAssertEqual(s.coordinateSpace, expect["coordinateSpace"] as? String, "\(label): coordinateSpace")
        XCTAssertEqual(s.includeClicks, expect["includeClicks"] as? Bool, "\(label): includeClicks")
        XCTAssertEqual(s.includeKeys, expect["includeKeys"] as? Bool, "\(label): includeKeys")
        XCTAssertEqual(s.samples.count, expect["sampleCount"] as? Int, "\(label): sampleCount")
        XCTAssertEqual(s.problemCodes, ((expect["problemCodes"] as? [String]) ?? []).sorted(), "\(label): problemCodes")
      } catch {
        XCTAssertFalse(shouldDecode, "\(label): expected pointer sidecar to decode, got \(error)")
        let refusal: String
        switch error as? ManifestError {
        case .notAManifest?: refusal = "notAManifest"
        case .unsupportedManifestVersion?: refusal = "unsupportedManifestVersion"
        case nil: refusal = "other"
        }
        XCTAssertEqual(refusal, expect["refusal"] as? String, "\(label): refusal")
      }
      return
    }
    do {
      let m = try ManifestCodec.decode(data)
      XCTAssertTrue(shouldDecode, "\(label): expected a refusal, but it decoded")
      XCTAssertEqual(m.complete, expect["complete"] as? Bool, "\(label): complete")
      XCTAssertEqual(m.recovered, expect["recovered"] as? Bool, "\(label): recovered")
      XCTAssertEqual(m.state.rawValue, expect["state"] as? String, "\(label): state")
      XCTAssertEqual(m.durationSec, expect["durationSec"] as? Double ?? .nan, accuracy: 1e-9, "\(label): durationSec")
      XCTAssertEqual(m.tracks.count, expect["trackCount"] as? Int, "\(label): trackCount")
      XCTAssertEqual(m.problemCodes, ((expect["problemCodes"] as? [String]) ?? []).sorted(), "\(label): problemCodes")
      XCTAssertEqual(m.extensions.keys.sorted(), ((expect["extensionKeys"] as? [String]) ?? []).sorted(),
                     "\(label): extensionKeys")
    } catch {
      XCTAssertFalse(shouldDecode, "\(label): expected to decode, got \(error)")
      let refusal: String
      switch error as? ManifestError {
      case .notAManifest?: refusal = "notAManifest"
      case .unsupportedManifestVersion?: refusal = "unsupportedManifestVersion"
      case nil: refusal = "other"
      }
      XCTAssertEqual(refusal, expect["refusal"] as? String, "\(label): refusal")
    }
  }

  func testEverySharedFixtureMatchesItsExpectation() throws {
    for name in try SharedFixtureLocation.names() {
      check(name, try SharedFixtureLocation.data(name), try SharedFixtureLocation.expectation(name))
    }
  }

  func testEveryDecodableFixtureRoundTrips() throws {
    for name in try SharedFixtureLocation.names() where try SharedFixtureLocation.decodes(name) {
      let expect = try SharedFixtureLocation.expectation(name)
      if (expect["schema"] as? String) == PointerTrackSidecar.schemaName {
        let a = try PointerTrackCodec.decode(try SharedFixtureLocation.data(name))
        let encoded = try PointerTrackCodec.encode(a)
        let b = try PointerTrackCodec.decode(encoded)
        XCTAssertEqual(a, b, "\(name): decode(encode(x)) != x")
        XCTAssertEqual(encoded, try PointerTrackCodec.encode(b), "\(name): encoding is not stable")
        check("\(name) re-encoded", encoded, expect)
        continue
      }
      let a = try ManifestCodec.decode(try SharedFixtureLocation.data(name))
      let encoded = try ManifestCodec.encode(a)
      let b = try ManifestCodec.decode(encoded)
      XCTAssertEqual(a, b, "\(name): decode(encode(x)) != x")
      XCTAssertEqual(encoded, try ManifestCodec.encode(b), "\(name): encoding is not stable")
      check("\(name) re-encoded", encoded, expect)
    }
  }

  func testLocalFixturesBundleCopiesMatchSharedFixtures() throws {
    for file in [
      "pointer-and-drift.json",
      "pointer-and-drift.expect.json",
      "pointer-sidecar.json",
      "pointer-sidecar.expect.json",
    ] {
      let bundled = try XCTUnwrap(Bundle.module.url(forResource: file, withExtension: nil, subdirectory: "Fixtures"), "missing bundled \(file)")
      let shared = SharedFixtureLocation.directory.appendingPathComponent(file)
      XCTAssertEqual(try Data(contentsOf: bundled), try Data(contentsOf: shared), "\(file) differs between Fixtures/ and shared-fixtures/")
    }
  }

  /// Cross-encode, Rust to Swift and back. Runs only when MONIO_COMPAT_DIR is set (skipped otherwise):
  /// it reads `$MONIO_COMPAT_DIR/rust/<name>.json` (written by the Rust test `compat_write_rust_encoded`)
  /// and writes `$MONIO_COMPAT_DIR/swift/<name>.json` (read by the Rust test `compat_read_swift_encoded`).
  func testCrossEncodeReadsRustAndWritesSwift() throws {
    guard let dir = ProcessInfo.processInfo.environment["MONIO_COMPAT_DIR"], !dir.isEmpty else {
      throw XCTSkip("MONIO_COMPAT_DIR unset: cross-encode check not run")
    }
    let root = URL(fileURLWithPath: dir, isDirectory: true)
    let rustDir = root.appendingPathComponent("rust", isDirectory: true)
    let swiftDir = root.appendingPathComponent("swift", isDirectory: true)
    try FileManager.default.createDirectory(at: swiftDir, withIntermediateDirectories: true)
    for name in try SharedFixtureLocation.names() where try SharedFixtureLocation.decodes(name) {
      let expect = try SharedFixtureLocation.expectation(name)
      let rustFile = rustDir.appendingPathComponent("\(name).json")
      let rustData = try XCTUnwrap(try? Data(contentsOf: rustFile), "Rust-encoded file missing: \(rustFile.path)")
      check("rust-encoded \(name)", rustData, expect)
      let swiftEncoded: Data
      if (expect["schema"] as? String) == PointerTrackSidecar.schemaName {
        swiftEncoded = try PointerTrackCodec.encode(try PointerTrackCodec.decode(rustData))
      } else {
        swiftEncoded = try ManifestCodec.encode(try ManifestCodec.decode(rustData))
      }
      try swiftEncoded.write(to: swiftDir.appendingPathComponent("\(name).json"))
    }
  }
}
