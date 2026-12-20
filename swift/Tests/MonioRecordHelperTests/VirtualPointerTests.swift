import CoreGraphics
import Foundation
import MonioAgentCursor
import MonioRecorder
import MonioRecordManifest
import XCTest
@testable import MonioRecordHelper

// Virtual pointer (spec `pointer: "virtual"`, cursor `separate`): fake sources and probes only. The pointer probe
// counts its reads: a virtual recording must never read the real pointer.

private final class CountingPointerProbe: PointerProbe, @unchecked Sendable {
  let reads = CallCounter()
  func read() -> PointerReading? { reads.bump(); return PointerReading(x: 5, y: 5, leftDown: false, leftDownAgeSec: 0.01) }
}

final class VirtualPointerPlannerTests: XCTestCase {
  func testTravelIsEasedAndEndsExactly() {
    let path = VirtualPointerPlanner.travel(from: Pt(0, 0), to: Pt(400, 0), hz: 120)
    XCTAssertGreaterThan(path.count, 20)
    XCTAssertEqual(path.last?.1, Pt(400, 0), "the last sample is exactly the target")
    let pts = [Pt(0, 0)] + path.map(\.1)
    let steps = zip(pts, pts.dropFirst()).map { ($1 - $0).length }
    let peak = steps.max() ?? 0
    XCTAssertLessThan(steps.first ?? 0, peak / 4, "slow start")
    XCTAssertLessThan(steps.dropLast().last ?? 0, peak / 4, "slow arrival")
    XCTAssertTrue(zip(path, path.dropFirst()).allSatisfy { $0.0 < $1.0 }, "time increases")
    XCTAssertTrue(path.contains { abs($0.1.y) > 1 }, "an arc, not a straight line")
    XCTAssertTrue(VirtualPointerPlanner.travel(from: Pt(5, 5), to: Pt(5, 5), hz: 120).isEmpty)
  }

  func testClickDragScrollChoreographies() throws {
    let click = try VirtualPointerPlanner.plan(op: "click", from: Pt(0, 0), at: Pt(100, 50), to: nil, button: "right", count: 2, hz: 60)
    let tail = click.suffix(4)
    XCTAssertEqual(tail.map(\.event), [.down, .up, .down, .up])
    XCTAssertTrue(tail.allSatisfy { $0.x == 100 && $0.y == 50 && $0.button == "right" })
    XCTAssertEqual(click.filter(\.click).count, 2)
    XCTAssertTrue(click.dropLast(4).allSatisfy { $0.event == .move })
    XCTAssertTrue(zip(click, click.dropFirst()).allSatisfy { $0.offsetNs < $1.offsetNs })

    let drag = try VirtualPointerPlanner.plan(op: "drag", from: Pt(100, 50), at: Pt(100, 50), to: Pt(200, 80), button: "left", count: 1, hz: 60)
    XCTAssertEqual(drag.first?.event, .down, "already there: no travel")
    XCTAssertEqual(drag.last, VirtualStep(offsetNs: drag.last!.offsetNs, x: 200, y: 80, event: .up, button: "left"))
    XCTAssertGreaterThan(drag.filter { $0.event == .drag }.count, 10)

    let scroll = try VirtualPointerPlanner.plan(op: "scroll", from: Pt(0, 0), at: Pt(10, 10), to: nil, button: "left", count: 1, hz: 60)
    XCTAssertEqual(scroll.last?.event, .scroll)
    XCTAssertFalse(scroll.contains(where: \.click))
    XCTAssertThrowsError(try VirtualPointerPlanner.plan(op: "type", from: Pt(0, 0), at: Pt(1, 1), to: nil, button: "left", count: 1, hz: 60))
  }
}

final class VirtualPointerRecordingTests: XCTestCase {
  private func makeCore(pointer: CountingPointerProbe, rect: CGRect = CGRect(x: 100, y: 50, width: 400, height: 200))
    throws -> (core: RecordHelperCore, lines: Lines, dir: URL, box: FactoryBox) {
    let dir = try makeRecDir("vp")
    let ls = Lines()
    let box = FactoryBox()
    box.source.script = { sink in
      paced(count: 90, intervalNs: 33_000_000, stop: { box.source.isStopped }) { i, due in
        sink.video(makeVideoFrame(i, pts: due, width: 160, height: 90))
      }
    }
    let factory: PointerProbeFactory = { _, _ in
      PointerProbes(pointer: pointer, geometry: FakeGeometryProbe(rect), kind: FakeKindProbe(nil))
    }
    let core = RecordHelperCore(source: .screen, launchDir: dir.path, probe: FakeProbe(screen: true, mic: .authorized),
                                factory: box.factory, pointerFactory: factory, send: { ls.add($0) })
    return (core, ls, dir, box)
  }

  @discardableResult
  private func call(_ h: (core: RecordHelperCore, lines: Lines, dir: URL, box: FactoryBox), id: Int, _ cmd: String,
                    _ extra: [String: Any] = [:]) -> [String: Any] {
    var o: [String: Any] = ["id": id, "cmd": cmd]
    for (k, v) in extra { o[k] = v }
    h.core.handle(line: try! JSONSerialization.data(withJSONObject: o))
    return h.lines.reply(id) ?? ["error": "noReply"]
  }

  private func spec(_ dir: URL, _ extra: [String: Any]) -> [String: Any] {
    var s: [String: Any] = ["recordingId": "vp000001", "dir": dir.path, "video": true, "target": ["kind": "display", "id": 1]]
    for (k, v) in extra { s[k] = v }
    return s
  }

  func testPointerVirtualNeedsSeparateCursor() throws {
    for extra in [["pointer": "virtual"], ["pointer": "virtual", "cursor": "both"], ["pointer": "virtual", "cursor": "embedded"],
                  ["pointer": "mouse", "cursor": "separate"]] as [[String: Any]] {
      var spec: [String: Any] = ["target": ["kind": "display", "id": 9]]
      for (k, v) in extra { spec[k] = v }
      XCTAssertThrowsError(try RecordHelperCore.parsePlan(spec, source: .screen, video: true, system: false, mic: false), "\(extra)") { e in
        XCTAssertEqual((e as? HelperError)?.code, "badRequest")
      }
    }
    let ok = try RecordHelperCore.parsePlan(["target": ["kind": "display", "id": 9], "cursor": "separate", "pointer": "virtual"],
                                            source: .screen, video: true, system: false, mic: false)
    XCTAssertEqual(ok.pointerSource, .virtual)
    XCTAssertEqual(try RecordHelperCore.parsePlan(["target": ["kind": "display", "id": 9], "cursor": "separate"],
                                                  source: .screen, video: true, system: false, mic: false).pointerSource, .sampled)
  }

  func testVirtualTrackWritesEasedPathExactClicksAndNeverReadsTheRealPointer() throws {
    let pointer = CountingPointerProbe()
    let h = try makeCore(pointer: pointer); defer { try? FileManager.default.removeItem(at: h.dir) }
    let r = call(h, id: 1, "start", ["spec": spec(h.dir, ["cursor": "separate", "pointer": "virtual", "pointerHz": 60])])
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    XCTAssertEqual(r["pointer"] as? String, "virtual")
    XCTAssertEqual(h.box.plans.first?.showsCursor, false, "clean video")
    Thread.sleep(forTimeInterval: 0.3)
    // Global points inside the 400x200 rect at (100, 50).
    let c1 = call(h, id: 2, "pointer", ["op": "click", "x": 400, "y": 150, "button": "left", "count": 1])
    XCTAssertEqual(c1["ok"] as? Bool, true, "\(c1)")
    XCTAssertGreaterThan(c1["written"] as? Int ?? 0, 10)
    Thread.sleep(forTimeInterval: 0.05)
    let d = call(h, id: 3, "pointer", ["op": "drag", "x": 200, "y": 100, "toX": 300, "toY": 200])
    XCTAssertEqual(d["ok"] as? Bool, true, "\(d)")
    // Outside the target: refused whole, nothing written (the drag end would be outside).
    let out = call(h, id: 4, "pointer", ["op": "drag", "x": 200, "y": 100, "toX": 900, "toY": 100])
    XCTAssertEqual(out["error"] as? String, "outsideTarget")
    let out2 = call(h, id: 5, "pointer", ["op": "click", "x": 50, "y": 60])
    XCTAssertEqual(out2["error"] as? String, "outsideTarget")
    Thread.sleep(forTimeInterval: 0.05)
    call(h, id: 6, "pointer", ["op": "scroll", "x": 120, "y": 60])
    XCTAssertEqual(call(h, id: 7, "stop")["state"] as? String, "done")

    XCTAssertEqual(pointer.reads.count, 0, "the real pointer is never read in virtual mode")
    let rec = h.dir.appendingPathComponent("vp000001.rec")
    let m = try readManifest(rec)
    XCTAssertEqual(try XCTUnwrap(m.tracks.first(where: { $0.kind == .video })).cursorInVideo, false)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: rec.appendingPathComponent("pointer.json")))
    XCTAssertEqual(sidecar.space, PointerSpace(kind: "display", widthPt: 400, heightPt: 200))
    XCTAssertEqual(sidecar.problemCodes, [])
    let s = sidecar.samples
    // Click: exact normalized location ((400-100)/400, (150-50)/200) = (0.75, 0.5).
    let clicks = try XCTUnwrap(sidecar.clicks)
    XCTAssertEqual(clicks.count, 1, "the drag is not a click")
    XCTAssertEqual(clicks[0].x, 0.75); XCTAssertEqual(clicks[0].y, 0.5); XCTAssertEqual(clicks[0].button, "left")
    let down = try XCTUnwrap(s.firstIndex { $0.event == .down })
    XCTAssertEqual(s[down].x, 0.75); XCTAssertEqual(s[down].y, 0.5)
    XCTAssertEqual(s[down + 1].event, .up)
    XCTAssertEqual(clicks[0].tNs, s[down].tNs, "click time is the down sample's time")
    // Travel before it: from the centre (0.5, 0.5), eased, ending exactly on the click point.
    let travel = Array(s[..<down])
    XCTAssertTrue(travel.allSatisfy { $0.event == .move })
    XCTAssertEqual(travel.last?.x, 0.75)
    XCTAssertLessThan(abs((travel.first?.x ?? 0) - 0.5), 0.02, "starts near the centre")
    let xs = [0.5] + travel.map(\.x)
    let steps = zip(xs, xs.dropFirst()).map { abs($1 - $0) }
    XCTAssertLessThan(steps.first ?? 1, (steps.max() ?? 0) / 3)
    // Drag: down at (0.25, 0.25), drag samples, up exactly at (0.5, 0.75).
    let downs = s.filter { $0.event == .down }
    XCTAssertEqual(downs.count, 2)
    XCTAssertEqual(downs[1].x, 0.25); XCTAssertEqual(downs[1].y, 0.25)
    XCTAssertGreaterThan(s.filter { $0.event == .drag }.count, 5)
    let ups = s.filter { $0.event == .up }
    XCTAssertEqual(ups.last?.x, 0.5); XCTAssertEqual(ups.last?.y, 0.75)
    XCTAssertEqual(s.last?.event, .scroll)
    XCTAssertEqual(s.last?.x ?? -1, 0.05, accuracy: 1e-9)
    // Monotonic times, nothing outside the unit square, no key events.
    let times = s.compactMap { UInt64($0.tNs) }
    XCTAssertEqual(times, times.sorted())
    XCTAssertTrue(s.allSatisfy { (0...1).contains($0.x) && (0...1).contains($0.y) })
    XCTAssertFalse(s.contains { $0.event.rawValue.lowercased().hasPrefix("key") })
  }

  func testPointerCommandOnASampledRecordingIsRefused() throws {
    let pointer = CountingPointerProbe()
    let h = try makeCore(pointer: pointer); defer { try? FileManager.default.removeItem(at: h.dir) }
    XCTAssertEqual(call(h, id: 1, "start", ["spec": spec(h.dir, ["cursor": "separate"])])["state"] as? String, "recording")
    let r = call(h, id: 2, "pointer", ["op": "click", "x": 400, "y": 150])
    XCTAssertEqual(r["error"] as? String, "noVirtualPointer")
    XCTAssertEqual(call(h, id: 3, "stop")["state"] as? String, "done")
    XCTAssertGreaterThan(pointer.reads.count, 0, "a sampled recording does read the pointer (control)")
  }

  func testVirtualWithoutTargetRectIsRefusedNotEmbedded() throws {
    let dir = try makeRecDir("vp2"); defer { try? FileManager.default.removeItem(at: dir) }
    let ls = Lines()
    let box = FactoryBox()
    let pointer = CountingPointerProbe()
    let core = RecordHelperCore(source: .screen, launchDir: dir.path, probe: FakeProbe(screen: true, mic: .authorized), factory: box.factory,
                                pointerFactory: { _, _ in PointerProbes(pointer: pointer, geometry: FakeGeometryProbe(nil), kind: FakeKindProbe(nil)) },
                                send: { ls.add($0) })
    core.handle(line: try JSONSerialization.data(withJSONObject: ["id": 1, "cmd": "start", "spec": spec(dir, ["cursor": "separate", "pointer": "virtual"])]))
    XCTAssertEqual(ls.reply(1)?["error"] as? String, "pointerUnavailable")
    XCTAssertEqual(box.made, 0, "no stream was configured")
    XCTAssertEqual(pointer.reads.count, 0)
  }

  func testWorkerJobTakesPointerCommandsByRecordingId() throws {
    let tmp = try makeRecDir("vpw"); defer { try? FileManager.default.removeItem(at: tmp) }
    let ls = Lines()
    let pointer = CountingPointerProbe()
    let worker = RecordWorkerCore(defaultSource: .synthetic, launchDir: tmp.path, maxConcurrent: 2,
                                  pointerFactory: { _, _ in PointerProbes(pointer: pointer, geometry: FakeGeometryProbe(CGRect(x: 0, y: 0, width: 320, height: 180)), kind: FakeKindProbe(nil)) },
                                  send: { ls.add($0) })
    func rpc(_ o: [String: Any]) -> [String: Any] {
      worker.handle(line: try! JSONSerialization.data(withJSONObject: o))
      let end = Date().addingTimeInterval(5)
      while Date() < end { if let r = ls.reply(o["id"] as! Int) { return r }; usleep(10_000) }
      return ["error": "noReply"]
    }
    let r = rpc(["id": 1, "cmd": "start", "recordingId": "vjob", "spec": ["recordingId": "vjob", "dir": tmp.path, "video": true,
                                                                          "cursor": "separate", "pointer": "virtual"]])
    XCTAssertEqual(r["state"] as? String, "recording", "\(r)")
    Thread.sleep(forTimeInterval: 0.2)
    let p = rpc(["id": 2, "cmd": "pointer", "recordingId": "vjob", "op": "click", "x": 160, "y": 90])
    XCTAssertEqual(p["recordingId"] as? String, "vjob", "\(p)")
    XCTAssertGreaterThan(p["written"] as? Int ?? 0, 0)
    XCTAssertEqual(rpc(["id": 3, "cmd": "pointer", "recordingId": "nope", "op": "click", "x": 1, "y": 1])["error"] as? String, "wrongState")
    XCTAssertEqual(rpc(["id": 4, "cmd": "stop", "recordingId": "vjob"])["state"] as? String, "done")
    worker.shutdown(reason: "requested")
    XCTAssertEqual(pointer.reads.count, 0)
    let sidecar = try PointerTrackCodec.decode(Data(contentsOf: tmp.appendingPathComponent("vjob.rec/pointer.json")))
    XCTAssertEqual(sidecar.clicks?.first?.x, 0.5)
    XCTAssertEqual(sidecar.clicks?.first?.y, 0.5)
  }
}
