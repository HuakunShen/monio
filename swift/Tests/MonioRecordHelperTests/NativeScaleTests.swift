import XCTest
@testable import MonioRecordHelper

final class NativeScaleTests: XCTestCase {
  func testSeparateCursorDefaultsToNativePixelsUnlessAScaleIsGiven() throws {
    func scale(_ spec: [String: Any]) throws -> Double {
      try RecordHelperCore.parsePlan(spec, source: .synthetic, video: true, system: false, mic: false).pixelScale
    }
    XCTAssertEqual(try scale(["cursor": "separate"]), 0)
    XCTAssertEqual(try scale(["cursor": "separate", "pixelScale": 1]), 1)
    XCTAssertEqual(try scale([:]), 1)
  }

  func testNativeScaleStaysWithinTheEncoderLimit() {
    XCTAssertEqual(SCKFrameSource.nativeScale(2, width: 1512, height: 982), 2)
    XCTAssertEqual(SCKFrameSource.nativeScale(2, width: 2560, height: 1440), 1.6)
    XCTAssertEqual(SCKFrameSource.nativeScale(1, width: 5120, height: 2880), 1)
  }
}
