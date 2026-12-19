import AppKit
import MonioDesignKit
import MonioPicker
import SwiftUI
import XCTest

@testable import MonioStudio

/// Offscreen renders (`--render-png` path): no window is shown, nothing is captured from the screen, no permission is asked.
@MainActor
final class RenderNewPagesTests: XCTestCase {
  private var out: URL!
  private var rig: HostRig!

  override func setUp() async throws {
    out = makeTempDir("j2-render")
    rig = HostRig(synthetic: true, helper: true)
    rig.model.grants.set("screen.record", on: true)
    await rig.model.start()
  }

  override func tearDown() async throws {
    rig.cleanup()
    if ProcessInfo.processInfo.environment["MONIO_KEEP_RENDERS"] == nil { try? FileManager.default.removeItem(at: out) }
  }

  /// True when the PNG has several distinct colours (a blank or one-colour image fails).
  private func nonblank(_ path: String) throws -> Bool {
    let data = try Data(contentsOf: URL(fileURLWithPath: path))
    XCTAssertEqual(Array(data.prefix(4)), [0x89, 0x50, 0x4E, 0x47], "PNG signature")
    let rep = try XCTUnwrap(NSBitmapImageRep(data: data))
    var colours = Set<UInt32>()
    let step = max(1, min(rep.pixelsWide, rep.pixelsHigh) / 40)
    for x in stride(from: 0, to: rep.pixelsWide, by: step) {
      for y in stride(from: 0, to: rep.pixelsHigh, by: step) {
        guard let c = rep.colorAt(x: x, y: y)?.usingColorSpace(.deviceRGB) else { continue }
        colours.insert(UInt32(c.redComponent * 31) << 10 | UInt32(c.greenComponent * 31) << 5 | UInt32(c.blueComponent * 31))
      }
    }
    return colours.count >= 6
  }

  private func shot() -> Shot {
    let w = 64, h = 48
    var bytes = Data(count: w * h * 4)
    for y in 0..<h { for x in 0..<w {
      let i = (y * w + x) * 4
      bytes[i] = UInt8(x * 4 % 256); bytes[i + 1] = UInt8(y * 5 % 256); bytes[i + 2] = 180; bytes[i + 3] = 255
    } }
    let rect = CGRect(x: 0, y: 0, width: w, height: h)
    let selection = Selection(displayID: 1, rectInPoints: rect, rectInPixels: rect, kind: .region, frameID: "f")
    return Shot(id: "r1", selection: selection, pixelWidth: w, pixelHeight: h, bytes: bytes, ownership: .consumer)
  }

  private func renderBoth(_ state: StudioState, _ name: String) throws {
    for dark in [false, true] {
      let path = out.appendingPathComponent("\(name)-\(dark ? "dark" : "light").png").path
      XCTAssertTrue(StudioRender.renderPNG(state: state, dark: dark, to: path), "\(name) \(dark ? "dark" : "light")")
      XCTAssertTrue(try nonblank(path), "\(name) \(dark ? "dark" : "light") is blank")
    }
  }

  func testRecordPageLightAndDarkWithALiveRecording() async throws {
    let state = StudioState(page: .record, recordLaunch: false, host: rig.model)
    await state.record.start()
    XCTAssertEqual(state.record.phase, .recording)
    XCTAssertEqual(rig.client.count("record.start"), 1, "this render started a recording because the test clicked Start")
    try renderBoth(state, "record-live")
  }

  func testRecordPageIdleAndRefusal() async throws {
    let state = StudioState(page: .record, recordLaunch: false, host: rig.model)
    rig.client.deniedReasons = ["screen.record": "indicatorMissing"]
    await state.record.start()
    XCTAssertNotNil(state.record.refusal)
    try renderBoth(state, "record-refused")
  }

  func testEditPageWithAnOpenRecording() throws {
    let state = StudioState(page: .edit, recordLaunch: false, host: rig.model)
    XCTAssertTrue(state.edit.open(recFolder: writeRecording(in: out, duration: 12)))
    state.edit.cutStart = 2
    state.edit.cutEnd = 4
    state.edit.addCut()
    try renderBoth(state, "edit-open")
  }

  func testEditPageEmpty() throws {
    try renderBoth(StudioState(page: .edit, recordLaunch: false, host: rig.model), "edit-empty")
  }

  func testCapturePageWithAShotAndAnnotateView() throws {
    let state = StudioState(page: .capture, recordLaunch: false, host: rig.model)
    XCTAssertTrue(state.capture.ingest(shot: shot(), synthetic: true))
    try renderBoth(state, "capture-shot")
  }

  func testOverviewHostCardWithGrantsAndABanner() async throws {
    let state = StudioState(page: .overview, recordLaunch: false, host: rig.model)
    await rig.model.restartHost()
    XCTAssertNotNil(rig.model.banner)
    try renderBoth(state, "overview-running")
  }

  func testOverviewWithoutAHostBinary() async throws {
    let none = HostRig(withBinary: false)
    defer { none.cleanup() }
    await none.model.start()
    try renderBoth(StudioState(page: .overview, recordLaunch: false, host: none.model), "overview-nohost")
  }

  func testMCPPage() throws {
    try renderBoth(StudioState(page: .mcp, recordLaunch: false, host: rig.model), "mcp")
  }

  func testAnnotationPlaygroundLightAndDark() throws {
    let model = AnnotationPlaygroundModel()
    model.ttlSeconds = 8
    let app = NSApplication.shared
    let previousAppearance = app.appearance
    defer { app.appearance = previousAppearance }
    let size = NSSize(width: 780, height: 640)
    for dark in [false, true] {
      let path = out.appendingPathComponent("annotation-playground-\(dark ? "dark" : "light").png").path
      let window = NSWindow(
        contentRect: NSRect(origin: .zero, size: size),
        styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
      let appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
      window.appearance = appearance
      app.appearance = appearance
      let hosting = NSHostingView(
        rootView: AnnotationPlaygroundPage(model: model)
          .background(Color(nsColor: .windowBackgroundColor))
          .preferredColorScheme(dark ? .dark : .light))
      hosting.frame = NSRect(origin: .zero, size: size)
      window.contentView = hosting
      hosting.layoutSubtreeIfNeeded()
      RunLoop.current.run(until: Date().addingTimeInterval(0.2))
      hosting.layoutSubtreeIfNeeded()
      let rep = try XCTUnwrap(hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds))
      hosting.cacheDisplay(in: hosting.bounds, to: rep)
      let data = try XCTUnwrap(rep.representation(using: .png, properties: [:]))
      try data.write(to: URL(fileURLWithPath: path))
      XCTAssertTrue(try nonblank(path), "annotation playground \(dark ? "dark" : "light") is blank")
      if let exportDir = ProcessInfo.processInfo.environment["MONIO_PLAYGROUND_EXPORT_DIR"] {
        try FileManager.default.createDirectory(atPath: exportDir, withIntermediateDirectories: true)
        let exportPath = URL(fileURLWithPath: exportDir)
          .appendingPathComponent("11-annotation-playground-\(dark ? "dark" : "light").png").path
        try data.write(to: URL(fileURLWithPath: exportPath))
      }
    }
  }
}
