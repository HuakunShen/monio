import Foundation
import XCTest

@testable import MonioScrollHelper

final class ScrollHelperTests: XCTestCase {
  private final class FakeScrollBackend: WindowScrollBackend {
    var perms: (screen: Bool, input: Bool) = (true, true)
    let width: Int
    let viewportHeight: Int
    let topChrome: Int
    let bottomChrome: Int
    let docHeight: Int
    let fullDoc: Data
    var offsetY: Int

    init(
      width: Int = 120,
      viewportHeight: Int = 140,
      docHeight: Int = 260,
      topChrome: Int = 0,
      bottomChrome: Int = 0,
      startOffset: Int = 0
    ) {
      self.width = width
      self.viewportHeight = viewportHeight
      self.docHeight = docHeight
      self.topChrome = topChrome
      self.bottomChrome = bottomChrome
      self.offsetY = startOffset
      var doc = Data(count: width * docHeight * 4)
      for y in 0..<docHeight {
        let band = UInt8(((y / 10) * 31) & 0xFF)
        for x in 0..<width {
          let p = (y * width + x) * 4
          doc[p] = band &+ UInt8(x & 0x1F)
          doc[p + 1] = UInt8(y & 0xFF)
          doc[p + 2] = UInt8(((y >> 8) * 67 + y * 5) & 0xFF)
          doc[p + 3] = 255
        }
      }
      self.fullDoc = doc
    }

    func canCaptureAndScroll() -> (screen: Bool, input: Bool) { perms }

    func captureWindow(windowId: UInt32) throws -> RGBAImage {
      var img = Data(count: width * viewportHeight * 4)
      let bodyH = viewportHeight - topChrome - bottomChrome
      let maxOffset = max(0, docHeight - bodyH)
      let clampedOffset = max(0, min(offsetY, maxOffset))

      for y in 0..<viewportHeight {
        for x in 0..<width {
          let p = (y * width + x) * 4
          if y < topChrome {
            img[p] = 230
            img[p + 1] = 230
            img[p + 2] = 235
            img[p + 3] = 255
          } else if y >= viewportHeight - bottomChrome {
            img[p] = 40
            img[p + 1] = 45
            img[p + 2] = 55
            img[p + 3] = 255
          } else {
            let docY = clampedOffset + (y - topChrome)
            let src = (docY * width + x) * 4
            // Simulate a thin moving overlay scrollbar on the far right margin.
            if x >= width - 3 {
              let thumbY = clampedOffset / 2 + (y - topChrome) / 4
              img[p] = UInt8((thumbY * 13) & 0xFF)
              img[p + 1] = 120
              img[p + 2] = 200
              img[p + 3] = 255
            } else {
              img[p] = fullDoc[src]
              img[p + 1] = fullDoc[src + 1]
              img[p + 2] = fullDoc[src + 2]
              img[p + 3] = 255
            }
          }
        }
      }
      return RGBAImage(width: width, height: viewportHeight, data: img)
    }

    func scrollWindow(windowId: UInt32, deltaY: Int) throws {
      let bodyH = viewportHeight - topChrome - bottomChrome
      let maxOffset = max(0, docHeight - bodyH)
      offsetY = max(0, min(maxOffset, offsetY + deltaY))
    }
  }

  private func call(_ router: ScrollRouter, _ obj: [String: Any]) throws -> [String: Any] {
    let data = try JSONSerialization.data(withJSONObject: obj)
    let out = router.route(line: data)
    return (try JSONSerialization.jsonObject(with: out)) as? [String: Any] ?? [:]
  }

  func testStitchesDocumentWithoutChromeAndStopsOnDuplicate() throws {
    let backend = FakeScrollBackend(width: 120, viewportHeight: 120, docHeight: 240, topChrome: 0, bottomChrome: 0)
    let router = ScrollRouter(backend: backend)
    let reply = try call(router, [
      "id": 1,
      "cmd": "capture",
      "window": "42",
      "direction": "down",
      "stepPx": 60,
      "maxSteps": 10,
      "maxBytes": 200_000,
      "stopOnDuplicate": 2,
    ])
    XCTAssertEqual(reply["height"] as? Int, 240, "\(reply)")
    XCTAssertEqual(reply["width"] as? Int, 120)
    XCTAssertEqual(reply["stopReason"] as? String, "duplicate")
    XCTAssertEqual(reply["overlapsPx"] as? [Int], [60, 60])
    let png = try XCTUnwrap(Data(base64Encoded: reply["dataB64"] as? String ?? ""))
    XCTAssertGreaterThan(png.count, 100)
  }

  func testPreservesStickyChromeOnceDespiteRightEdgeScrollbar() throws {
    let backend = FakeScrollBackend(
      width: 160,
      viewportHeight: 160,
      docHeight: 220,
      topChrome: 32,
      bottomChrome: 16
    )
    let router = ScrollRouter(backend: backend)
    let reply = try call(router, [
      "id": 2,
      "cmd": "capture",
      "window": "99",
      "direction": "down",
      "stepPx": 60,
      "maxSteps": 10,
      "maxBytes": 300_000,
      "stopOnDuplicate": 1,
    ])
    // Final stitched height = topChrome(32) + docHeight(220) + bottomChrome(16) = 268.
    XCTAssertEqual(reply["height"] as? Int, 268, "\(reply)")
    XCTAssertEqual(reply["stopReason"] as? String, "duplicate")
  }

  func testUpwardScrollAndRefusals() throws {
    let backend = FakeScrollBackend(
      width: 120,
      viewportHeight: 120,
      docHeight: 240,
      topChrome: 0,
      bottomChrome: 0,
      startOffset: 120
    )
    let router = ScrollRouter(backend: backend)
    let up = try call(router, [
      "id": 3,
      "cmd": "capture",
      "window": "42",
      "direction": "up",
      "stepPx": 60,
      "maxSteps": 10,
      "maxBytes": 200_000,
      "stopOnDuplicate": 1,
    ])
    XCTAssertEqual(up["height"] as? Int, 240, "\(up)")

    // Tiny budget -> resourceLimit / maxBytesExceeded
    let tight = try call(router, [
      "id": 4,
      "cmd": "capture",
      "window": "42",
      "stepPx": 60,
      "maxSteps": 2,
      "maxBytes": 16,
    ])
    XCTAssertEqual(tight["error"] as? String, "resourceLimit")
    XCTAssertEqual(tight["reason"] as? String, "maxBytesExceeded")

    // Permission missing -> consentNeeded (never prompts)
    backend.perms = (false, true)
    let noScreen = try call(router, ["id": 5, "cmd": "capture", "window": "42"])
    XCTAssertEqual(noScreen["error"] as? String, "consentNeeded")
    XCTAssertEqual(noScreen["reason"] as? String, "screenRecordingNotGranted")

    backend.perms = (true, false)
    let noAx = try call(router, ["id": 6, "cmd": "capture", "window": "42"])
    XCTAssertEqual(noAx["error"] as? String, "consentNeeded")
    XCTAssertEqual(noAx["reason"] as? String, "accessibilityNotGranted")
  }

  func testStitchesRightPaneBesideStaticLeftSidebarWithMinorSidebarShimmer() throws {
    final class SplitSidebarBackend: WindowScrollBackend {
      let width = 240
      let viewportHeight = 160
      let docHeight = 280
      let sidebarWidth = 64
      let fullDoc: Data
      var offsetY = 0
      var captureCount = 0

      init() {
        var doc = Data(count: width * docHeight * 4)
        for y in 0..<docHeight {
          let band = UInt8(((y / 10) * 37) & 0xFF)
          for x in 0..<width {
            let p = (y * width + x) * 4
            doc[p] = band &+ UInt8(x & 0x1F)
            doc[p + 1] = UInt8((y * 3) & 0xFF)
            doc[p + 2] = UInt8(((x * 7) ^ y) & 0xFF)
            doc[p + 3] = 255
          }
        }
        self.fullDoc = doc
      }

      func canCaptureAndScroll() -> (screen: Bool, input: Bool) { (true, true) }

      func captureWindow(windowId: UInt32) throws -> RGBAImage {
        captureCount += 1
        var img = Data(count: width * viewportHeight * 4)
        let clampedOffset = max(0, min(offsetY, docHeight - viewportHeight))
        for y in 0..<viewportHeight {
          for x in 0..<width {
            let p = (y * width + x) * 4
            if x < sidebarWidth {
              // Static sidebar with a 6px pulsing status dot inside x=18..<24, y=130..<138.
              let inPulseDot = x >= 18 && x < 24 && y >= 130 && y < 138
              img[p] = inPulseDot ? UInt8((captureCount * 73) & 0xFF) : 34
              img[p + 1] = 38
              img[p + 2] = 48
              img[p + 3] = 255
            } else {
              let docY = clampedOffset + y
              let src = (docY * width + x) * 4
              img[p] = fullDoc[src]
              img[p + 1] = fullDoc[src + 1]
              img[p + 2] = fullDoc[src + 2]
              img[p + 3] = 255
            }
          }
        }
        return RGBAImage(width: width, height: viewportHeight, data: img)
      }

      func scrollWindow(windowId: UInt32, deltaY: Int) throws {
        offsetY = max(0, min(docHeight - viewportHeight, offsetY + deltaY))
      }
    }

    let backend = SplitSidebarBackend()
    let router = ScrollRouter(backend: backend)
    let reply = try call(router, [
      "id": 7,
      "cmd": "capture",
      "window": "77",
      "direction": "down",
      "stepPx": 60,
      "maxSteps": 10,
      "maxBytes": 400_000,
      "stopOnDuplicate": 1,
    ])
    XCTAssertEqual(reply["height"] as? Int, 280, "\(reply)")
    let overlaps = try XCTUnwrap(reply["overlapsPx"] as? [Int])
    XCTAssertEqual(overlaps.count, 2, "\(overlaps)")
    XCTAssertTrue(overlaps.allSatisfy { $0 > 0 }, "\(overlaps)")
    XCTAssertEqual(reply["stopReason"] as? String, "duplicate")
  }

  func testStitchesTranslucentWindowOverAmbientVerticalGradient() throws {
    final class GlassGradientBackend: WindowScrollBackend {
      let width = 220
      let viewportHeight = 160
      let docHeight = 280
      let fullDoc: Data
      var offsetY = 0

      init() {
        var doc = Data(count: width * docHeight * 4)
        for y in 0..<docHeight {
          for x in 0..<width {
            let p = (y * width + x) * 4
            let stripe = ((y / 7) % 3) * 40 + ((x / 9) % 4) * 30
            doc[p] = UInt8((40 + stripe + ((y * 13) % 70)) & 0xFF)
            doc[p + 1] = UInt8((60 + ((x * 5 + y * 11) % 120)) & 0xFF)
            doc[p + 2] = UInt8((80 + ((y * 17) % 100)) & 0xFF)
            doc[p + 3] = 255
          }
        }
        self.fullDoc = doc
      }

      func canCaptureAndScroll() -> (screen: Bool, input: Bool) { (true, true) }

      func captureWindow(windowId: UInt32) throws -> RGBAImage {
        var img = Data(count: width * viewportHeight * 4)
        let clampedOffset = max(0, min(offsetY, docHeight - viewportHeight))
        for y in 0..<viewportHeight {
          // Fixed viewport ambient vertical gradient (+24 at top down to 0 at bottom),
          // shifting scrolled pixels by ~9 RGB units per 60px scroll step.
          let tint = Int((Double(viewportHeight - y) / Double(viewportHeight)) * 24.0)
          for x in 0..<width {
            let docY = clampedOffset + y
            let src = (docY * width + x) * 4
            let dst = (y * width + x) * 4
            img[dst] = UInt8(min(255, Int(fullDoc[src]) + tint))
            img[dst + 1] = UInt8(min(255, Int(fullDoc[src + 1]) + tint))
            img[dst + 2] = UInt8(min(255, Int(fullDoc[src + 2]) + tint))
            img[dst + 3] = 255
          }
        }
        return RGBAImage(width: width, height: viewportHeight, data: img)
      }

      func scrollWindow(windowId: UInt32, deltaY: Int) throws {
        offsetY = max(0, min(docHeight - viewportHeight, offsetY + deltaY))
      }
    }

    let backend = GlassGradientBackend()
    let router = ScrollRouter(backend: backend)
    let reply = try call(router, [
      "id": 8,
      "cmd": "capture",
      "window": "88",
      "direction": "down",
      "stepPx": 60,
      "maxSteps": 10,
      "maxBytes": 400_000,
      "stopOnDuplicate": 1,
    ])
    XCTAssertEqual(reply["height"] as? Int, 280, "\(reply)")
    let overlaps = try XCTUnwrap(reply["overlapsPx"] as? [Int])
    XCTAssertEqual(overlaps, [100, 100], "\(overlaps)")
    XCTAssertEqual(reply["stopReason"] as? String, "duplicate")
  }
}
