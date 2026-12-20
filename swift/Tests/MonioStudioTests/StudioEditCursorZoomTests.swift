import CoreGraphics
import MonioEditorCore
import MonioRecordManifest
import XCTest

@testable import MonioStudio

/// Pointer data from memory instead of `pointer.json`.
private struct FakePointerLoader: PointerLoading {
  let path: PointerPath?
  func load(recFolder: URL, manifest: RecordManifest) -> PointerPath? { path }
}

/// A frame whose width says which renderer made it and whose height says at what time (in thirtieths, plus one).
private func frame(renderer: Int, time: Double) -> CGImage {
  let context = CGContext(
    data: nil, width: renderer, height: Int((time * 30).rounded()) + 1, bitsPerComponent: 8, bytesPerRow: 0,
    space: CGColorSpaceCreateDeviceRGB(), bitmapInfo: CGImageAlphaInfo.premultipliedLast.rawValue)!
  return context.makeImage()!
}

private actor Gate {
  private var open: Bool
  private var waiters: [CheckedContinuation<Void, Never>] = []
  init(open: Bool) { self.open = open }
  func wait() async { if !open { await withCheckedContinuation { waiters.append($0) } } }
  func release() {
    open = true
    waiters.forEach { $0.resume() }
    waiters = []
  }
}

private final class FakeRenderer: PreviewFrameRendering, @unchecked Sendable {
  let number: Int
  let durationSec: Double
  let gate: Gate
  private let lock = NSLock()
  private var asked: [Double] = []
  private var onMain = false
  var times: [Double] { lock.withLock { asked } }
  var renderedOnMain: Bool { lock.withLock { onMain } }

  init(number: Int, durationSec: Double, gated: Bool) {
    self.number = number
    self.durationSec = durationSec
    gate = Gate(open: !gated)
  }

  func image(atOutputTime t: Double) async throws -> CGImage {
    let main = pthread_main_np() != 0
    lock.withLock {
      asked.append(t)
      onMain = onMain || main
    }
    await gate.wait()
    return frame(renderer: number, time: t)
  }
}

private final class FakeBuilder: PreviewBuilding, @unchecked Sendable {
  private let lock = NSLock()
  private var made: [FakeRenderer] = []
  private var builtProjects: [EditProject] = []
  var duration = 10.0
  var gated = false
  var renderers: [FakeRenderer] { lock.withLock { made } }
  var projects: [EditProject] { lock.withLock { builtProjects } }

  func build(recFolder: URL, project: EditProject) async throws -> any PreviewFrameRendering {
    lock.withLock {
      let renderer = FakeRenderer(number: made.count + 1, durationSec: duration, gated: gated)
      made.append(renderer)
      builtProjects.append(project)
      return renderer
    }
  }
}

@MainActor
private func waitUntil(_ what: String, _ condition: () -> Bool) async throws {
  for _ in 0..<600 {
    if condition() { return }
    try await Task.sleep(for: .milliseconds(5))
  }
  XCTFail("timed out waiting for \(what)")
}

private func sidecar(clicks: [(t: Double, x: Double, y: Double)], visible: Bool = true) -> PointerTrackSidecar {
  let samples = (0...100).map { i in
    PointerSample(tNs: String(i * 100_000_000), x: 0.25, y: 0.75, event: .move, visible: visible)
  }
  return PointerTrackSidecar(
    coordinateSpace: PointerTrackSidecar.normalizedSpace, includeClicks: true, samples: samples,
    clicks: clicks.map { PointerClick(tNs: String(Int64($0.t * 1e9)), x: $0.x, y: $0.y, button: "left") })
}

@MainActor
final class EditCursorZoomTests: XCTestCase {
  private var dir: URL!
  private var builder: FakeBuilder!

  override func setUp() async throws {
    dir = makeTempDir("j2-zoom")
    builder = FakeBuilder()
  }

  override func tearDown() async throws { try? FileManager.default.removeItem(at: dir) }

  private let twoClicks: [(t: Double, x: Double, y: Double)] = [(2, 0.2, 0.3), (6, 0.8, 0.7)]

  private func model(
    clicks: [(t: Double, x: Double, y: Double)]? = nil, visible: Bool = true, cursorInVideo: Bool? = false
  ) throws -> EditModel {
    let pointer = sidecar(clicks: clicks ?? twoClicks, visible: visible)
    let model = EditModel(
      exporter: FakeExporter(), pointers: FakePointerLoader(path: try PointerPath(sidecar: pointer)),
      preview: EditPreviewModel(builder: builder, debounce: .milliseconds(5)))
    XCTAssertTrue(model.open(recFolder: writeRecording(in: dir, duration: 10, pointer: pointer, cursorInVideo: cursorInVideo)))
    return model
  }

  func testSetCursorAddsThenReplacesOneOp() throws {
    let model = try model()
    XCTAssertEqual(model.cursorLook, CursorLook())
    model.setCursor(CursorLook(style: "hand", scale: 2))
    model.setCursor(CursorLook(style: "dot", scale: 3))
    XCTAssertEqual(model.ops, [.cursor(CursorLook(style: "dot", scale: 3))])
    XCTAssertTrue(model.canExport)
  }

  func testSetCursorIsUndoable() throws {
    let model = try model()
    model.setCursor(CursorLook(style: "hand"))
    model.setCursor(CursorLook(style: "dot"))
    model.undo()
    XCTAssertEqual(model.cursorLook.style, "hand")
    model.undo()
    XCTAssertTrue(model.ops.isEmpty)
    model.redo()
    XCTAssertEqual(model.cursorLook.style, "hand")
  }

  func testGenerateAutoZoomIsOneUndoStep() throws {
    let model = try model()
    model.autoZoomScale = 2.5
    model.generateAutoZoom()
    XCTAssertEqual(model.zoomRegions.map(\.source), ["auto", "auto"])
    XCTAssertEqual(model.zoomRegions.map(\.scale), [2.5, 2.5])
    XCTAssertEqual(model.zoomNote, "")
    model.undo()
    XCTAssertTrue(model.zoomRegions.isEmpty)
    XCTAssertFalse(model.canUndo)
  }

  func testRegenerateKeepsManualRegions() throws {
    let model = try model()
    model.addZoomRegion(atSourceTime: 4)
    let manual = try XCTUnwrap(model.zoomRegions.first)
    model.generateAutoZoom()
    model.generateAutoZoom()
    // The manual region at 4 s covers one click group, so only the other one is generated, once.
    XCTAssertEqual(model.zoomRegions.map(\.source).sorted(), ["auto", "manual"])
    XCTAssertTrue(model.zoomRegions.contains(manual))
  }

  func testEditingARegionMarksItManual() throws {
    let model = try model()
    model.generateAutoZoom()
    var region = model.zoomRegions[0]
    model.updateZoomRegion(region)
    XCTAssertEqual(model.zoomRegions[0].source, "auto", "no change, no edit")
    region.end = 50
    model.updateZoomRegion(region)
    XCTAssertEqual(model.zoomRegions[0].source, "manual")
    XCTAssertEqual(model.zoomRegions[0].end, 10, "kept inside the recording")
    XCTAssertEqual(model.zoomRegions[1].source, "auto")
  }

  func testRemoveAutomaticZoomsLeavesManualOnes() throws {
    let model = try model()
    model.generateAutoZoom()
    model.addZoomRegion(atSourceTime: 4)
    model.removeZoomRegions(autoOnly: true)
    XCTAssertEqual(model.zoomRegions.map(\.source), ["manual"])
    model.removeZoomRegion(id: model.zoomRegions[0].id)
    XCTAssertTrue(model.zoomRegions.isEmpty)
    model.generateAutoZoom()
    model.removeZoomRegions(autoOnly: false)
    XCTAssertTrue(model.zoomRegions.isEmpty)
  }

  func testSetAllKeepsSources() throws {
    let model = try model()
    model.generateAutoZoom()
    model.autoZoomScale = 3
    model.setAllZoomScales()
    XCTAssertEqual(model.zoomRegions.map(\.scale), [3, 3])
    XCTAssertEqual(model.zoomRegions.map(\.source), ["auto", "auto"])
  }

  func testAddZoomAtPlayheadUsesThePointerPosition() async throws {
    let model = try model()
    try await waitUntil("the preview") { model.preview.duration > 0 }
    model.preview.seek(4)
    model.addZoomRegionAtPlayhead()
    let region = try XCTUnwrap(model.zoomRegions.first)
    XCTAssertEqual(region.start, 4)
    XCTAssertEqual(region.end, 6)
    XCTAssertEqual(region.cx, 0.25)
    XCTAssertEqual(region.cy, 0.75)
    XCTAssertEqual(region.source, "manual")
    model.addZoomRegion(atSourceTime: 9.9)
    XCTAssertEqual(model.zoomRegions.last?.start, 8, "stays 2 s long at the end")
    model.jump(to: region)
    XCTAssertEqual(model.preview.time, 4.7, accuracy: 0.001)
  }

  func testCursorCardDisabledForEmbeddedCursorRecording() throws {
    let embedded = try model(cursorInVideo: nil)
    XCTAssertTrue(embedded.videoHasCursor)
    XCTAssertNotNil(embedded.cursorDisabledReason)
    let separate = try model()
    XCTAssertFalse(separate.videoHasCursor)
    XCTAssertTrue(separate.hasPointerTrack)
    XCTAssertNil(separate.cursorDisabledReason)
    XCTAssertNil(separate.pointerNote)
    XCTAssertEqual(separate.pointerSummary?.samples, 101)
    XCTAssertEqual(separate.pointerSummary?.clicks, 2)
  }

  func testNoClicksExplainsWhyNothingWasGenerated() throws {
    let model = try model(clicks: [])
    model.generateAutoZoom()
    XCTAssertTrue(model.ops.isEmpty)
    XCTAssertTrue(model.zoomNote.contains("no clicks"))
    let outside = try self.model(clicks: [], visible: false)
    outside.generateAutoZoom()
    XCTAssertTrue(outside.zoomNote.contains("never entered"))
    XCTAssertNotNil(outside.pointerNote)
  }

  func testPreviewRebuildsAfterAnEditAndDropsStaleFrames() async throws {
    builder.gated = true
    let model = try model()
    let preview = model.preview
    try await waitUntil("the first render") { self.builder.renderers.first?.times.isEmpty == false }
    let old = builder.renderers[0]
    builder.gated = false
    model.setCursor(CursorLook(style: "hand"))
    try await waitUntil("the rebuild") { self.builder.renderers.count == 2 }
    XCTAssertEqual(builder.projects[1].cursorLook?.style, "hand")
    XCTAssertNil(preview.image)
    preview.seek(1)
    preview.seek(2)
    preview.seek(3)
    await old.gate.release()
    try await waitUntil("a frame") { preview.image != nil }
    XCTAssertEqual(preview.image?.width, 2, "the frame of the old project was dropped")
    XCTAssertEqual(preview.image?.height, 91)
    XCTAssertEqual(builder.renderers[1].times, [3], "requests made while a frame rendered collapse into the newest")
    XCTAssertFalse(builder.renderers.contains { $0.renderedOnMain })
  }

  func testPlayStopsAtTheEnd() async throws {
    builder.duration = 0.2
    let model = try model()
    let preview = model.preview
    try await waitUntil("the preview") { preview.image != nil }
    preview.togglePlay()
    XCTAssertTrue(preview.isPlaying)
    try await waitUntil("the end") { !preview.isPlaying }
    XCTAssertEqual(preview.time, 0.2, accuracy: 0.001)
    preview.togglePlay()
    XCTAssertEqual(preview.time, 0, "playing again starts over")
    preview.togglePlay()
    XCTAssertFalse(preview.isPlaying)
  }
}
