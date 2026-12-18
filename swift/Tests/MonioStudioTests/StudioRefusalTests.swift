import MonioHostClient
import XCTest

@testable import MonioStudio

/// The code and reason lists are DERIVED from the Rust sources and the docs at test time, so a new host reason that has
/// no sentence fails here instead of reaching a user as raw text.
enum RustSources {
  static let root: URL = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()

  static func text(_ relative: String) -> String {
    (try? String(contentsOf: root.appendingPathComponent(relative), encoding: .utf8)) ?? ""
  }

  static func rustFiles(in relative: String) -> [String] {
    let dir = root.appendingPathComponent(relative)
    let names = (try? FileManager.default.contentsOfDirectory(atPath: dir.path)) ?? []
    return names.filter { $0.hasSuffix(".rs") }.sorted().map { "\(relative)/\($0)" }
  }

  static func matches(_ pattern: String, in text: String, group: Int = 1) -> [String] {
    guard let regex = try? NSRegularExpression(pattern: pattern, options: [.dotMatchesLineSeparators]) else { return [] }
    let range = NSRange(text.startIndex..., in: text)
    return regex.matches(in: text, range: range).compactMap { match in
      Range(match.range(at: group), in: text).map { String(text[$0]) }
    }
  }

  /// `ErrorCode` variants as wire strings (camelCase), from native/core/src/error.rs.
  static func errorCodes() -> [String] {
    let src = text("native/core/src/error.rs")
    guard let start = src.range(of: "pub enum ErrorCode {"), let end = src.range(of: "\n}\n", range: start.upperBound..<src.endIndex) else { return [] }
    let body = String(src[start.upperBound..<end.lowerBound])
    return body.split(separator: "\n").compactMap { line -> String? in
      let t = line.trimmingCharacters(in: .whitespaces)
      guard !t.hasPrefix("//"), t.hasSuffix(","), let first = t.first, first.isUppercase else { return nil }
      let name = String(t.dropLast())
      return name.prefix(1).lowercased() + name.dropFirst()
    }
  }

  static func reasons() -> Set<String> {
    var found = Set<String>()
    let files = rustFiles(in: "native/host/src") + rustFiles(in: "native/core/src") + rustFiles(in: "native/client/src")
    for file in files {
      let src = text(file)
      found.formUnion(matches(#"\.reason\(\s*"([A-Za-z]+)"\s*\)"#, in: src))
      found.formUnion(matches(#"\berr\(\s*ErrorCode::\w+,\s*[^,]+,\s*"([A-Za-z]+)""#, in: src))
      found.formUnion(matches(#"reasons\.insert\([^,]+,\s*json!\("([A-Za-z]+)"\)\)"#, in: src))
      found.formUnion(matches(#""([a-z]+NotGranted)""#, in: src))
      // Setup problems named as the first element of a tuple, e.g. `("indicatorMissing", "no recording indicator installed")`.
      if file == "native/host/src/record.rs" {
        found.formUnion(matches(#"\(\s*"([a-z]+[A-Z][A-Za-z]*)",\s*(?:"|format!|String)"#, in: src))
      }
      found.formUnion(matches(#""(notCompiledIn|backendUnavailable|policy)""#, in: src))
      if file.hasSuffix("input_hook.rs") || file.hasSuffix("trajectory.rs") || file.hasSuffix("inputhook.rs") {
        found.formUnion(matches(#"Some\("([a-z]+[A-Z][A-Za-z]*)"\)"#, in: src))
      }
    }
    // Typed record errors and the reasons a recording can end with, from core/src/record.rs.
    let record = text("native/core/src/record.rs")
    if let a = record.range(of: "impl RecordReason {"), let b = record.range(of: "/// Events the machine accepts") {
      found.formUnion(matches(#"=> "([A-Za-z]+)""#, in: String(record[a.upperBound..<b.lowerBound])))
    }
    if let a = record.range(of: "pub fn reason(&self) -> &'static str {"), let b = record.range(of: "impl From<std::io::Error>") {
      found.formUnion(matches(#"=> "([A-Za-z]+)""#, in: String(record[a.upperBound..<b.lowerBound])))
    }
    // Docs: `code/reason` pairs.
    let codes = errorCodes().joined(separator: "|")
    for doc in ["native/README.md", "native/EMBEDDING.md"] {
      found.formUnion(matches("`(?:\(codes))/([A-Za-z]+)`", in: text(doc)))
    }
    // Not reasons: a Rust unit-test value, and event or code names that the pattern above also matches.
    found.subtract(["bogus", "internal", "keyDown", "keyUp"])
    return found
  }
}

final class RefusalTextTests: XCTestCase {
  func testTheRustSourcesAreFoundAndYieldTheKnownCodes() {
    let codes = RustSources.errorCodes()
    XCTAssertEqual(codes.count, 20, "ErrorCode has 20 variants today; update RefusalText if it changed: \(codes)")
    for expected in ["consentNeeded", "conflict", "internal", "hostRestarted", "notAuthorized", "busy"] {
      XCTAssertTrue(codes.contains(expected), expected)
    }
  }

  func testEveryErrorCodeHasASentence() {
    for code in RustSources.errorCodes() {
      XCTAssertNotNil(RefusalText.codes[code], "no sentence for ErrorCode \(code)")
    }
    XCTAssertEqual(Set(RefusalText.codes.keys), Set(RustSources.errorCodes()), "no stale code in the table either")
  }

  func testEveryReasonTheHostCanReturnHasASentence() {
    let found = RustSources.reasons()
    XCTAssertGreaterThan(found.count, 40, "the derivation found too little: \(found.sorted())")
    for required in ["indicatorMissing", "storageUnavailable", "alreadyRecording", "consentNeeded", "wrongState", "limitAboveCeiling",
                     "diskLow", "backendUnavailable", "notCompiledIn", "hostRestarted", "unknownRecording", "finalizeFailed", "hostExit"] {
      XCTAssertTrue(found.contains(required), "derivation missed \(required)")
    }
    let missing = found.filter { RefusalText.reasons[$0] == nil }.sorted()
    XCTAssertEqual(missing, [], "reasons with no sentence in RefusalText.reasons")
  }

  func testEverySentenceIsProseNotARawToken() {
    for (key, text) in RefusalText.codes.merging(RefusalText.reasons, uniquingKeysWith: { a, _ in a }) {
      XCTAssertGreaterThan(text.count, 12, key)
      XCTAssertNotEqual(text, key)
      XCTAssertTrue(text.hasSuffix("."), "\(key): \(text)")
      XCTAssertFalse(text.contains("nil"), key)
    }
  }

  func testReasonWinsOverCodeAndFallbacksNameTheRawValues() {
    XCTAssertEqual(RefusalText.describe(code: "conflict", reason: "wrongState"), RefusalText.reasons["wrongState"])
    XCTAssertEqual(RefusalText.describe(code: "conflict", reason: nil), RefusalText.codes["conflict"])
    XCTAssertEqual(RefusalText.describe(code: "conflict", reason: "newReasonFromAFutureHost"), RefusalText.codes["conflict"] ?? "", "an unknown reason falls back to the code")
    XCTAssertEqual(RefusalText.describe(code: "weird", reason: "alsoWeird"), "The host refused (weird, alsoWeird).")
    XCTAssertEqual(RefusalText.describe(code: "weird", reason: nil), "The host refused (weird).")
  }

  func testHostErrorsAndTransportErrorsBecomeRefusals() {
    let typed = RefusalText.refusal(from: MonioHostError(code: "busy", stage: "record.start", message: "m", retryable: false, reason: "alreadyRecording"))
    XCTAssertEqual(typed.code, "busy")
    XCTAssertEqual(typed.reason, "alreadyRecording")
    XCTAssertTrue(typed.text.contains("already running"))
    let restarted = RefusalText.refusal(from: MonioHostError(code: "stopped", stage: "x", message: "m", retryable: false, reason: "hostRestarted"))
    XCTAssertTrue(restarted.text.contains("restarted"))
    let io = RefusalText.refusal(from: MonioHostClientError.io("connection closed"))
    XCTAssertTrue(io.text.contains("connection closed"))
    XCTAssertEqual(RefusalText.endReason(nil), nil)
    XCTAssertEqual(RefusalText.endReason("requested"), "You stopped it.")
    XCTAssertEqual(RefusalText.endReason("somethingNew"), "It ended (somethingNew).")
  }
}
