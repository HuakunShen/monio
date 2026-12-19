import AVFoundation
import XCTest
@testable import MonioRecorder
import MonioEditorCore
import MonioEditorRender
import MonioRecordManifest

final class ExporterTests: XCTestCase {
  override class func tearDown() { Fixture.cleanup(); super.tearDown() }

  func proj(_ ops: [EditOp] = [], render: RenderSettings = RenderSettings()) -> EditProject {
    EditProject(recordingId: "src", recordingPath: "src.rec", ops: ops, render: render)
  }

  @discardableResult
  func run(_ ops: [EditOp] = [], render: RenderSettings = RenderSettings(), codec: ExportCodec = .h264, container: ExportContainer = .mp4,
           rec: URL = Fixture.rec) async throws -> URL {
    let out = Fixture.outURL(ext: container.rawValue)
    return try await Exporter.export(recFolder: rec, project: proj(ops, render: render), settings: ExportSettings(destination: out, container: container, codec: codec))
  }

  // MARK: time edits

  func testNoEditsKeepsDurationAndTracks() async throws {
    let i = try await inspect(try await run())
    XCTAssertEqual(i.duration, 6.0, accuracy: 0.15)
    XCTAssertEqual(i.video, 1); XCTAssertEqual(i.audio, 2, "system audio and mic stay separate tracks")
    XCTAssertEqual(i.size, CGSize(width: 320, height: 180))
    XCTAssertEqual(i.codec, "avc1")
  }

  func testCutShortensByItsLength() async throws {
    let i = try await inspect(try await run([.cut(start: 2, end: 3.5)]))
    XCTAssertEqual(i.duration, 4.5, accuracy: 0.1)
    for d in i.audioDurations { XCTAssertEqual(d, 4.5, accuracy: 0.15) }
  }

  func testTwoCutsAndTrim() async throws {
    let i = try await inspect(try await run([.trim(inSec: 0.5, outSec: 5.5), .cut(start: 1, end: 2), .cut(start: 3, end: 3.5)]))
    XCTAssertEqual(i.duration, 3.5, accuracy: 0.1)
  }

  func testSpeedTwoHalvesDuration() async throws {
    let i = try await inspect(try await run([.speed(start: 0, end: 6, factor: 2)]))
    XCTAssertEqual(i.duration, 3.0, accuracy: 0.1)
    for d in i.audioDurations { XCTAssertEqual(d, 3.0, accuracy: 0.15) }
  }

  func testDesignExampleTrimOneToFourAtTwoX() async throws {
    let i = try await inspect(try await run([.trim(inSec: 1, outSec: 4), .speed(start: 0, end: 6, factor: 2)]))
    XCTAssertEqual(i.duration, 1.5, accuracy: 0.05)
  }

  func testSlowDownDoubles() async throws {
    let i = try await inspect(try await run([.trim(inSec: 0, outSec: 2), .speed(start: 0, end: 2, factor: 0.5)]))
    XCTAssertEqual(i.duration, 4.0, accuracy: 0.1)
  }

  func testMixedSpeedRangesMatchTimeline() async throws {
    let ops: [EditOp] = [.speed(start: 1, end: 3, factor: 4), .speed(start: 4, end: 5, factor: 0.5), .cut(start: 5.5, end: 6)]
    let want = proj(ops).resolvedDuration(sourceDuration: 6)
    let i = try await inspect(try await run(ops))
    XCTAssertEqual(i.duration, want, accuracy: 0.12)
  }

  func testOutputIsPlayableAndHasNoTempLeftBehind() async throws {
    let out = try await run([.cut(start: 1, end: 2)])
    let a = AVURLAsset(url: out)
    let (playable, readable) = try await (a.load(.isPlayable), a.load(.isReadable))
    XCTAssertTrue(playable && readable)
    let leftovers = try FileManager.default.contentsOfDirectory(atPath: Fixture.root.path).filter { $0.hasSuffix(".partial") }
    XCTAssertEqual(leftovers, [])
  }

  func testMovContainerAndHevc() async throws {
    let mov = try await inspect(try await run(codec: .h264, container: .mov))
    XCTAssertEqual(mov.duration, 6.0, accuracy: 0.15)
    let hevc = try await inspect(try await run([.trim(inSec: 0, outSec: 2)], codec: .hevc))
    XCTAssertEqual(hevc.codec, "hvc1")
  }

  // MARK: image edits

  func testCropGivesRequestedSize() async throws {
    let i = try await inspect(try await run([.crop(NormRect(x: 0.25, y: 0.25, w: 0.5, h: 0.5))]))
    XCTAssertEqual(i.size, CGSize(width: 160, height: 90))
    XCTAssertEqual(i.duration, 6.0, accuracy: 0.15)
  }

  func testCropShowsTheRightRegion() async throws {
    // the gradient's blue grows with x: the right half of the source is bluer than the left half at the same time
    let left = try await frame(try await run([.crop(NormRect(x: 0, y: 0, w: 0.25, h: 1))]), at: 0.1)
    let right = try await frame(try await run([.crop(NormRect(x: 0.75, y: 0, w: 0.25, h: 1))]), at: 0.1)
    XCTAssertGreaterThan(meanColor(right, x: 0, y: 0, w: 1, h: 1).b, meanColor(left, x: 0, y: 0, w: 1, h: 1).b + 80)
  }

  func testCropOrientationTopVersusBottom() async throws {
    // green grows with y (top-left origin): the bottom strip is greener than the top strip
    let top = try await frame(try await run([.crop(NormRect(x: 0, y: 0, w: 1, h: 0.25))]), at: 0.1)
    let bottom = try await frame(try await run([.crop(NormRect(x: 0, y: 0.75, w: 1, h: 0.25))]), at: 0.1)
    XCTAssertGreaterThan(meanColor(bottom, x: 0, y: 0, w: 1, h: 1).g, meanColor(top, x: 0, y: 0, w: 1, h: 1).g + 80)
  }

  func testZoomChangesFrames() async throws {
    let base = try await frame(try await run(), at: 0.1)
    let zoomed = try await frame(try await run([.zoomPan([ZoomKeyframe(time: 0, scale: 3, cx: 0.1, cy: 0.1)])]), at: 0.1)
    let a = meanColor(base, x: 0, y: 0, w: 1, h: 1), b = meanColor(zoomed, x: 0, y: 0, w: 1, h: 1)
    XCTAssertGreaterThan(colorDistance(a, b), 60, "zoomed frame must differ clearly from the plain frame: \(a) vs \(b)")
  }

  func testScaleOneZoomIsNeutral() async throws {
    let base = try await frame(try await run(), at: 0.1)
    let same = try await frame(try await run([.zoomPan([ZoomKeyframe(time: 0, scale: 1)])]), at: 0.1)
    XCTAssertLessThan(colorDistance(meanColor(base, x: 0, y: 0, w: 1, h: 1), meanColor(same, x: 0, y: 0, w: 1, h: 1)), 12)
  }

  func testAnimatedZoomStartsNeutralAndEndsZoomed() async throws {
    let ops: [EditOp] = [.zoomPan([ZoomKeyframe(time: 0, scale: 1), ZoomKeyframe(time: 1, scale: 4, cx: 0.1, cy: 0.1, easing: .easeInOut)])]
    let zoomed = try await run(ops), base = try await run()
    let early = colorDistance(meanColor(try await frame(zoomed, at: 0.03), x: 0, y: 0, w: 1, h: 1), meanColor(try await frame(base, at: 0.03), x: 0, y: 0, w: 1, h: 1))
    let late = colorDistance(meanColor(try await frame(zoomed, at: 0.2 + 0.8), x: 0, y: 0, w: 1, h: 1), meanColor(try await frame(base, at: 1.0), x: 0, y: 0, w: 1, h: 1))
    XCTAssertLessThan(early, 15)
    XCTAssertGreaterThan(late, 40)
  }

  func testAnnotationRectAppearsAtExpectedPosition() async throws {
    let rect = Annotation(shape: .rect, start: 0.5, end: 1.5, x: 0.05, y: 0.05, w: 0.3, h: 0.3, color: RGBA(r: 1, g: 0, b: 1), filled: true)
    let marked = try await run([.annotation(rect)]), base = try await run()
    let during = try await frame(marked, at: 1.0), plain = try await frame(base, at: 1.0)
    let inside = meanColor(during, x: 0.15, y: 0.15, w: 0.1, h: 0.1)
    XCTAssertEqual(inside.r, 255, accuracy: 45); XCTAssertEqual(inside.g, 0, accuracy: 45); XCTAssertEqual(inside.b, 255, accuracy: 45)
    // elsewhere the frame is untouched (top-left origin: bottom-right and bottom-left stay as in the plain export)
    XCTAssertLessThan(colorDistance(meanColor(during, x: 0.7, y: 0.7, w: 0.1, h: 0.1), meanColor(plain, x: 0.7, y: 0.7, w: 0.1, h: 0.1)), 40)
    XCTAssertLessThan(colorDistance(meanColor(during, x: 0.15, y: 0.75, w: 0.1, h: 0.1), meanColor(plain, x: 0.15, y: 0.75, w: 0.1, h: 0.1)), 40)
    // and outside its time range it is gone (source time 2.5 s)
    let after = try await frame(marked, at: 2.5), afterPlain = try await frame(base, at: 2.5)
    XCTAssertLessThan(colorDistance(meanColor(after, x: 0.15, y: 0.15, w: 0.1, h: 0.1), meanColor(afterPlain, x: 0.15, y: 0.15, w: 0.1, h: 0.1)), 40)
  }

  func testAnnotationFollowsSourceTimeThroughCuts() async throws {
    // annotation at source 3...4; cut 1...2 shifts it to output 2...3
    let rect = Annotation(shape: .rect, start: 3, end: 4, x: 0.05, y: 0.05, w: 0.3, h: 0.3, color: RGBA(r: 1, g: 0, b: 1), filled: true)
    let out = try await run([.cut(start: 1, end: 2), .annotation(rect)])
    let on = meanColor(try await frame(out, at: 2.5), x: 0.15, y: 0.15, w: 0.1, h: 0.1)
    let off = meanColor(try await frame(out, at: 3.6), x: 0.15, y: 0.15, w: 0.1, h: 0.1)
    XCTAssertGreaterThan(on.r, 200); XCTAssertLessThan(on.g, 60)
    XCTAssertFalse(off.r > 200 && off.g < 60 && off.b > 200)
  }

  func testTextAndArrowDrawSomething() async throws {
    let base = try await frame(try await run(), at: 1.0)
    let ops: [EditOp] = [.annotation(Annotation(shape: .text, start: 0, end: 3, x: 0.1, y: 0.4, h: 0.25, text: "MONIO", color: .white)),
                         .annotation(Annotation(shape: .arrow, start: 0, end: 3, x: 0.1, y: 0.9, x2: 0.9, y2: 0.1, color: .red, lineWidth: 0.03))]
    let marked = try await frame(try await run(ops), at: 1.0)
    XCTAssertGreaterThan(colorDistance(meanColor(base, x: 0.1, y: 0.4, w: 0.5, h: 0.3), meanColor(marked, x: 0.1, y: 0.4, w: 0.5, h: 0.3)), 8)
  }

  func testPaddingBackgroundAndSize() async throws {
    let r = RenderSettings(background: RGBA(r: 0, g: 1, b: 0), padding: 20)
    let out = try await run([.crop(NormRect(x: 0, y: 0, w: 0.5, h: 0.5))], render: r)
    let sz = try await inspect(out).size
    XCTAssertEqual(sz, CGSize(width: 160 + 40, height: 90 + 40))
    let f = try await frame(out, at: 0.1)
    let corner = meanColor(f, x: 0, y: 0, w: 0.04, h: 0.04)
    XCTAssertGreaterThan(corner.g, 200); XCTAssertLessThan(corner.r, 60)
  }

  func testRoundedCornersShowBackground() async throws {
    let r = RenderSettings(background: RGBA(r: 0, g: 0, b: 1), padding: 0, cornerRadius: 60)
    let f = try await frame(try await run(render: r), at: 0.1)
    let corner = meanColor(f, x: 0, y: 0, w: 0.02, h: 0.03)
    XCTAssertGreaterThan(corner.b, 200); XCTAssertLessThan(corner.r, 60, "the clipped corner shows the background")
  }

  func testExplicitRenderSize() async throws {
    // fps is advisory (the export session keeps the source rate), so only the size is asserted
    let i = try await inspect(try await run(render: RenderSettings(width: 400, height: 300, fps: 15)))
    XCTAssertEqual(i.size, CGSize(width: 400, height: 300))
    XCTAssertEqual(i.duration, 6.0, accuracy: 0.15)
  }

  // MARK: audio

  func testAudioMuteAndGain() async throws {
    let loud = try await audioPeak(try await run())
    XCTAssertGreaterThan(loud, 0.02)
    let muted = try await audioPeak(try await run([.audio(track: "mic", gain: 1, muted: true), .audio(track: "system-audio", gain: 1, muted: true)]))
    XCTAssertEqual(muted, 0, accuracy: 0.002)
    let micOnlyMuted = try await audioPeak(try await run([.audio(track: "mic", gain: 1, muted: true)]))
    XCTAssertGreaterThan(micOnlyMuted, 0.02, "system audio still plays")
    let quiet = try await audioPeak(try await run([.audio(track: "mic", gain: 0.1, muted: false), .audio(track: "system-audio", gain: 0.1, muted: false)]))
    XCTAssertLessThan(quiet, loud * 0.35)
  }

  // MARK: progress, cancellation, refusals

  func testProgressIsMonotonicAndFinishes() async throws {
    final class Box: @unchecked Sendable { let l = NSLock(); var v: [Double] = []; func add(_ x: Double) { l.lock(); v.append(x); l.unlock() } }
    let box = Box()
    _ = try await Exporter.export(recFolder: Fixture.rec, project: proj([.zoomPan([ZoomKeyframe(time: 0, scale: 2)])]),
                                  settings: ExportSettings(destination: Fixture.outURL()), progress: { box.add($0) })
    XCTAssertEqual(box.v.last ?? 0, 1, accuracy: 1e-9)
    XCTAssertEqual(box.v, box.v.sorted())
    XCTAssertTrue(box.v.allSatisfy { $0 >= 0 && $0 <= 1 })
  }

  func testCancelMidExportLeavesNoFile() async throws {
    let dir = Fixture.root.appendingPathComponent("cancel-\(UUID().uuidString.prefix(6))")
    try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
    let dest = dir.appendingPathComponent("out.mp4")
    final class TaskBox: @unchecked Sendable { var task: Task<URL, Error>?; var cancelledAt: Double? }
    let box = TaskBox()
    let settings = ExportSettings(destination: dest)
    let project = EditProject(recordingId: "long", recordingPath: "long.rec", ops: [.zoomPan([ZoomKeyframe(time: 0, scale: 1.5)]), .annotation(Annotation(shape: .rect, start: 0, end: 30, x: 0.1, y: 0.1, w: 0.2, h: 0.2))])
    let t = Task { try await Exporter.export(recFolder: Fixture.long, project: project, settings: settings, progress: { p in if p > 0 && box.cancelledAt == nil { box.cancelledAt = p; box.task?.cancel() } }) }
    box.task = t
    do { _ = try await t.value; XCTFail("export finished before the cancel took effect") }
    catch { XCTAssertEqual(error as? ExportError, .cancelled) }
    XCTAssertNotNil(box.cancelledAt, "cancelled while the export was really running")
    XCTAssertFalse(FileManager.default.fileExists(atPath: dest.path))
    XCTAssertEqual(try FileManager.default.contentsOfDirectory(atPath: dir.path), [], "no partial file either")
  }

  func testCancelBeforeStartLeavesNoFile() async throws {
    let dest = Fixture.outURL()
    let t = Task { () -> URL in
      try await Task.sleep(nanoseconds: 1_000_000_000_000)
      return try await Exporter.export(recFolder: Fixture.rec, project: proj(), settings: ExportSettings(destination: dest))
    }
    t.cancel()
    do { _ = try await t.value; XCTFail() } catch {}
    XCTAssertFalse(FileManager.default.fileExists(atPath: dest.path))
  }

  func testExistingDestinationRefusedAndUntouched() async throws {
    let dest = Fixture.outURL()
    try Data("keep me".utf8).write(to: dest)
    do { _ = try await Exporter.export(recFolder: Fixture.rec, project: proj(), settings: ExportSettings(destination: dest)); XCTFail() }
    catch { XCTAssertEqual(error as? ExportError, .destinationExists(dest)) }
    XCTAssertEqual(try Data(contentsOf: dest), Data("keep me".utf8))
  }

  func testMissingManifestIsTyped() async throws {
    let rec = try Fixture.copy()
    try FileManager.default.removeItem(at: rec.appendingPathComponent("manifest.json"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceMissing("manifest.json")) }
  }

  func testMissingVideoIsTyped() async throws {
    let rec = try Fixture.copy()
    try FileManager.default.removeItem(at: rec.appendingPathComponent("video.mp4"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceMissing("video.mp4")) }
  }

  func testMissingMicFileIsTyped() async throws {
    let rec = try Fixture.copy()
    try FileManager.default.removeItem(at: rec.appendingPathComponent("mic.m4a"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceMissing("mic.m4a")) }
  }

  func testUnreadableVideoIsTyped() async throws {
    let rec = try Fixture.copy()
    try Data("this is not an mp4".utf8).write(to: rec.appendingPathComponent("video.mp4"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceUnreadable("video.mp4")) }
  }

  func testUnreadableManifestIsTyped() async throws {
    let rec = try Fixture.copy()
    try Data("{nope".utf8).write(to: rec.appendingPathComponent("manifest.json"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceUnreadable("manifest.json")) }
  }

  func testIncompleteRecordingRefused() async throws {
    let rec = try Fixture.copy()
    var m = try ManifestCodec.decode(Data(contentsOf: rec.appendingPathComponent("manifest.json")))
    m.complete = false
    try ManifestCodec.encode(m).write(to: rec.appendingPathComponent("manifest.json"))
    do { _ = try await run(rec: rec); XCTFail() } catch { XCTAssertEqual(error as? ExportError, .sourceIncomplete) }
  }

  func testInvalidProjectRefusedBeforeAnyWork() async throws {
    let dest = Fixture.outURL()
    do { _ = try await Exporter.export(recFolder: Fixture.rec, project: proj([.speed(start: 0, end: 1, factor: 20)]), settings: ExportSettings(destination: dest)); XCTFail() }
    catch { guard case ExportError.invalidProject(let ps) = error else { return XCTFail("\(error)") }; XCTAssertEqual(ps.first?.code, "speedOutOfRange") }
    XCTAssertFalse(FileManager.default.fileExists(atPath: dest.path))
    var wrong = proj(); wrong.recordingId = "other"
    do { _ = try await Exporter.export(recFolder: Fixture.rec, project: wrong, settings: ExportSettings(destination: dest)); XCTFail() }
    catch { guard case ExportError.invalidProject(let ps) = error else { return XCTFail("\(error)") }; XCTAssertEqual(ps.first?.code, "recordingMismatch") }
  }

  func testEverythingCutIsEmptyOutput() async throws {
    do { _ = try await run([.cut(start: 0, end: 6)]); XCTFail() }
    catch { guard case ExportError.invalidProject(let ps) = error else { return XCTFail("\(error)") }; XCTAssertTrue(ps.contains { $0.code == "emptyOutput" }) }
  }

  func testUnknownOpsDoNotBlockExport() async throws {
    let i = try await inspect(try await run([.unknown(kind: "wipe", raw: .object(["kind": .string("wipe")])), .cut(start: 0, end: 1)]))
    XCTAssertEqual(i.duration, 5.0, accuracy: 0.1)
  }

  func testRenderTargetDoesNotLeakIntoOtherTargets() throws {
    // the exporter is the only module with media imports in the editor; core stays pure (checked in MonioEditorCoreTests)
    let src = try String(contentsOf: URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
      .appendingPathComponent("Sources/MonioEditorRender/Exporter.swift"), encoding: .utf8)
    XCTAssertFalse(src.contains("import MonioRecorder"), "the renderer must not depend on the recorder")
  }

  func testBurnInCompositingSkipsDuplicateAnnotationRenderAndExcludeKeepsOnce() {
    let ann = Annotation(shape: .rect, start: 0.2, end: 1.5, x: 0.1, y: 0.1, w: 0.3, h: 0.2, color: .red)
    let p = proj([.annotation(ann)])

    let burnedManifest = RecordManifest(
      recordingId: "r1", completeness: .complete, state: .done, createdAt: "2026-12-19T00:00:00Z", durationSec: 2,
      tracks: [ManifestTrack(id: "annotations", kind: .annotation, file: "annotations.jsonl", annotationCompositing: "burn-in")]
    )
    let afterBurnIn = Exporter.effectiveProjectForRender(p, manifest: burnedManifest)
    XCTAssertEqual(afterBurnIn.annotations.count, 0, "already burned-in annotations must not render a second time")

    let excludeManifest = RecordManifest(
      recordingId: "r1", completeness: .complete, state: .done, createdAt: "2026-12-19T00:00:00Z", durationSec: 2,
      tracks: [ManifestTrack(id: "annotations", kind: .annotation, file: "annotations.jsonl", annotationCompositing: "exclude")]
    )
    let afterExclude = Exporter.effectiveProjectForRender(p, manifest: excludeManifest)
    XCTAssertEqual(afterExclude.annotations.count, 1, "clean excluded video keeps sidecar annotation ops to render once")
  }
}
