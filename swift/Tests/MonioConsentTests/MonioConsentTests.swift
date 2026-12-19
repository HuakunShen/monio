import XCTest

@testable import MonioConsent

final class MonioConsentTests: XCTestCase {
  func testUnknownCapabilityIsUnsupported() {
    let s = MonioConsent.check("bogus")
    XCTAssertEqual(s.state, .unsupported)
    XCTAssertFalse(s.supported)
    XCTAssertFalse(s.canRequest)
  }

  func testPolicyCapabilitiesNeedNoOSPermission() {
    XCTAssertEqual(MonioConsent.check("metadata.list").state, .granted)
    XCTAssertEqual(MonioConsent.check("target.select").evidence, .inferred)
  }

  func testCheckIsReadOnlyAndRepeatable() {
    // Never prompts (cannot assert absence of UI here), but must be stable and side-effect free.
    let a = MonioConsent.check("screen.read")
    let b = MonioConsent.check("screen.read")
    XCTAssertEqual(a, b)
    XCTAssertEqual(a.evidence, .osQuery)
    if a.state != .granted { XCTAssertEqual(a.state, .unknown, "denied vs never-asked is not claimed") }
  }

  func testExplainGivesLocalizableKeys() {
    XCTAssertEqual(MonioConsent.explain("screen.read").key, "monio.consent.screen")
    XCTAssertEqual(MonioConsent.explain("ui.act").key, "monio.consent.accessibility")
  }
}
