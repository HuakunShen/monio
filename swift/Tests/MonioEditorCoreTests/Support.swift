import Foundation
import MonioEditorCore
import MonioRecordManifest

struct LCG {
  var s: UInt64
  mutating func next() -> Double { s = s &* 6364136223846793005 &+ 1442695040888963407; return Double((s >> 11) & 0xFFFFFFFF) / Double(0x100000000) }
  mutating func range(_ a: Double, _ b: Double) -> Double { a + (b - a) * next() }
}

func manifest(duration: Double = 10, id: String = "rec1", complete: Bool = true, tracks: [ManifestTrack]? = nil) -> RecordManifest {
  RecordManifest(recordingId: id, complete: complete, state: .done, durationSec: duration,
                 tracks: tracks ?? [ManifestTrack(id: "video", kind: .video, file: "video.mp4"),
                                    ManifestTrack(id: "system-audio", kind: .audio, file: "video.mp4", trackIndex: 1),
                                    ManifestTrack(id: "mic", kind: .audio, file: "mic.m4a")])
}

func project(_ ops: [EditOp] = []) -> EditProject { EditProject(recordingId: "rec1", recordingPath: "rec1.rec", ops: ops) }

/// The package's swift directory, from this file's compile-time path.
var swiftRoot: URL { URL(fileURLWithPath: #filePath).deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent() }

func fixture(_ name: String) throws -> Data {
  let url = Bundle.module.resourceURL!.appendingPathComponent("Fixtures/\(name)")
  return try Data(contentsOf: url)
}
