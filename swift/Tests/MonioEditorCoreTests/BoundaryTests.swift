import XCTest

/// Grep-enforced boundaries (design 05 section 4): the core is pure, the editor is a leaf nobody depends on.
final class BoundaryTests: XCTestCase {
  private func swiftFiles(_ sub: String) -> [URL] {
    let dir = swiftRoot.appendingPathComponent(sub)
    let e = FileManager.default.enumerator(at: dir, includingPropertiesForKeys: nil)
    return (e?.allObjects as? [URL] ?? []).filter { $0.pathExtension == "swift" }
  }

  func testCoreImportsOnlyFoundationAndManifest() throws {
    let files = swiftFiles("Sources/MonioEditorCore")
    XCTAssertGreaterThanOrEqual(files.count, 5)
    let allowed: Set<String> = ["Foundation", "MonioRecordManifest"]
    for f in files {
      for line in try String(contentsOf: f, encoding: .utf8).split(separator: "\n") {
        let t = line.trimmingCharacters(in: .whitespaces)
        guard t.hasPrefix("import ") || t.hasPrefix("@_exported import ") || t.hasPrefix("@testable import ") else { continue }
        let mod = String(t.split(separator: " ").last ?? "")
        XCTAssertTrue(allowed.contains(mod), "\(f.lastPathComponent) imports \(mod)")
      }
    }
    for banned in ["AVFoundation", "AppKit", "CoreImage", "CoreGraphics", "UIKit", "CoreText"] {
      for f in files { XCTAssertFalse(try String(contentsOf: f, encoding: .utf8).contains("import \(banned)"), "\(f.lastPathComponent) imports \(banned)") }
    }
  }

  /// Parses the `.target(name:...)` / `.executableTarget` / `.testTarget` lines of Package.swift.
  private func packageTargets() throws -> [(name: String, deps: [String], line: String)] {
    let text = try String(contentsOf: swiftRoot.appendingPathComponent("Package.swift"), encoding: .utf8)
    var out: [(String, [String], String)] = []
    for line in text.split(separator: "\n") {
      let l = String(line)
      guard l.contains("Target(name:") || l.contains(".target(name:") else { continue }
      guard let r = l.range(of: #"name: "([A-Za-z0-9]+)""#, options: .regularExpression) else { continue }
      let name = l[r].replacingOccurrences(of: "name: ", with: "").replacingOccurrences(of: "\"", with: "")
      var deps: [String] = []
      if let d = l.range(of: #"dependencies: \[[^\]]*\]"#, options: .regularExpression) {
        deps = l[d].components(separatedBy: "\"").enumerated().filter { $0.offset % 2 == 1 }.map(\.element)
      }
      out.append((name, deps, l))
    }
    return out
  }

  func testNothingDependsOnTheEditor() throws {
    let targets = try packageTargets()
    XCTAssertTrue(targets.contains { $0.name == "MonioEditorCore" }, "parser found the editor targets")
    let allowedUsers: Set<String> = ["MonioEditorCore", "MonioEditorRender", "MonioEditorCoreTests", "MonioEditorRenderTests",
                                    "MonioRenderKit", "MonioRender", "MonioRenderKitTests"]
    for t in targets where !allowedUsers.contains(t.name) {
      XCTAssertFalse(t.deps.contains("MonioEditorCore") || t.deps.contains("MonioEditorRender"), "\(t.name) depends on the editor")
    }
    // the recorder and host-facing pieces specifically
    for n in ["MonioRecorder", "MonioRecorderKillProbe", "MonioRecordManifest", "MonioHostClient", "MonioHostHandle"] {
      let t = try XCTUnwrap(targets.first { $0.name == n }, n)
      XCTAssertFalse(t.deps.contains { $0.hasPrefix("MonioEditor") }, n)
    }
  }

  func testEditorDependsOnlyDownward() throws {
    let targets = try packageTargets()
    let core = try XCTUnwrap(targets.first { $0.name == "MonioEditorCore" })
    XCTAssertEqual(Set(core.deps), ["MonioRecordManifest"])
    let render = try XCTUnwrap(targets.first { $0.name == "MonioEditorRender" })
    XCTAssertEqual(Set(render.deps), ["MonioEditorCore", "MonioRecordManifest"])
  }

  func testNativeRustSideNeverMentionsTheEditor() throws {
    let native = swiftRoot.deletingLastPathComponent().appendingPathComponent("native")
    let e = FileManager.default.enumerator(at: native, includingPropertiesForKeys: nil)
    for case let u as URL in e ?? FileManager.DirectoryEnumerator() where ["toml", "rs"].contains(u.pathExtension) && !u.path.contains("/target/") {
      let s = (try? String(contentsOf: u, encoding: .utf8)) ?? ""
      XCTAssertFalse(s.contains("MonioEditor") || s.contains("monio-editor"), u.path)
    }
  }
}
