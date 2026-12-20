// The Edit page's model: open a `.rec`, edit it as a decision list (MonioEditorCore) and export (MonioEditorRender).
// The recording is never modified; export writes a new file the user chose. Nothing runs without a click.

import Foundation
import MonioEditorCore
import MonioEditorRender
import MonioRecordManifest

/// The export step, behind a protocol so tests do not need AVFoundation media.
protocol RecordingExporting {
  func export(
    recFolder: URL, project: EditProject, destination: URL, progress: @escaping @Sendable (Double) -> Void
  ) async throws -> URL
}

struct RealRecordingExporter: RecordingExporting {
  func export(
    recFolder: URL, project: EditProject, destination: URL, progress: @escaping @Sendable (Double) -> Void
  ) async throws -> URL {
    try await Exporter.export(
      recFolder: recFolder, project: project, settings: ExportSettings(destination: destination), progress: progress)
  }
}

enum ExportPhase: Equatable {
  case idle
  case exporting(Double)
  case done(String)
  case failed(String)
}

enum ExportMessage {
  static func text(_ error: Error) -> String {
    guard let e = error as? ExportError else { return "\(error)" }
    switch e {
    case .sourceMissing(let what): return "The recording is missing \(what)."
    case .sourceUnreadable(let what): return "\(what) could not be read."
    case .sourceIncomplete: return "The recording is not complete, so it cannot be exported."
    case .invalidProject(let problems): return "The edits are not valid: " + problems.map(\.message).joined(separator: "; ")
    case .destinationExists(let url): return "\(url.lastPathComponent) already exists. Choose a new name; nothing is overwritten."
    case .emptyOutput: return "The edits leave nothing to export."
    case .cancelled: return "Export cancelled. No file was written."
    case .exportFailed(let why): return "Export failed: \(why)"
    }
  }
}

@MainActor
final class EditModel: ObservableObject {
  @Published private(set) var recFolder: URL?
  @Published private(set) var summary: RecordedSummary?
  @Published private(set) var session: EditSession?
  @Published private(set) var problems: [EditProblem] = []
  @Published private(set) var exportPhase: ExportPhase = .idle
  @Published var status = ""
  // Form fields for the next operation (source seconds).
  @Published var trimIn = 0.0
  @Published var trimOut = 1.0
  @Published var cutStart = 0.0
  @Published var cutEnd = 1.0
  @Published var speedStart = 0.0
  @Published var speedEnd = 1.0
  @Published var speedFactor = 2.0

  private var manifest: RecordManifest?
  private let exporter: RecordingExporting

  init(exporter: RecordingExporting = RealRecordingExporter()) { self.exporter = exporter }

  var sourceDuration: Double { manifest?.durationSec ?? 0 }
  var ops: [EditOp] { session?.project.ops ?? [] }
  var outputDuration: Double { session?.project.resolvedDuration(sourceDuration: sourceDuration) ?? 0 }
  var canUndo: Bool { session?.canUndo ?? false }
  var canRedo: Bool { session?.canRedo ?? false }
  var canExport: Bool {
    guard session != nil, manifest?.isComplete == true, problems.allSatisfy({ Exporter.nonBlockingCodes.contains($0.code) }) else { return false }
    if case .exporting = exportPhase { return false }
    return true
  }

  /// Opens a `.rec` folder: reads its manifest and starts an empty edit project over it.
  @discardableResult
  func open(recFolder url: URL) -> Bool {
    let manifestURL = url.appendingPathComponent("manifest.json")
    do {
      let decoded = try ManifestCodec.decode(Data(contentsOf: manifestURL))
      manifest = decoded
      recFolder = url
      summary = RecordedSummary.load(recFolder: url)
      session = EditSession(project: EditProject(recordingId: decoded.recordingId, recordingPath: url.lastPathComponent))
      let end = max(decoded.durationSec, 0.1)
      trimIn = 0
      trimOut = end
      cutStart = 0
      cutEnd = min(1, end)
      speedStart = 0
      speedEnd = end
      status = decoded.isComplete ? "" : "This recording is not complete: it can be inspected but not exported."
      exportPhase = .idle
      revalidate()
      return true
    } catch {
      manifest = nil
      recFolder = nil
      summary = nil
      session = nil
      problems = []
      status = "That folder is not a Monio recording: \(error)"
      return false
    }
  }

  private func revalidate() {
    guard let session, let manifest else { problems = []; return }
    problems = EditValidator.validate(session.project, manifest: manifest)
  }

  private func apply(_ command: EditCommand) {
    guard var session else { return }
    do {
      try session.apply(command)
      self.session = session
      status = ""
    } catch EditSessionError.invalidOp(let found) {
      status = found.map(\.message).joined(separator: "; ")
    } catch {
      status = "\(error)"
    }
    revalidate()
  }

  func addTrim() { apply(.add(.trim(inSec: trimIn, outSec: trimOut))) }
  func addCut() { apply(.add(.cut(start: cutStart, end: cutEnd))) }
  func addSpeed() { apply(.add(.speed(start: speedStart, end: speedEnd, factor: speedFactor))) }
  func remove(at index: Int) { apply(.remove(index: index)) }

  func undo() {
    guard var session, session.undo() else { return }
    self.session = session
    revalidate()
  }

  func redo() {
    guard var session, session.redo() else { return }
    self.session = session
    revalidate()
  }

  /// One-line text for an operation in the list.
  static func describe(_ op: EditOp) -> String {
    func t(_ x: Double) -> String { String(format: "%.2f s", x) }
    switch op {
    case .trim(let i, let o): return "Trim to \(t(i)) to \(t(o))"
    case .cut(let s, let e): return "Cut \(t(s)) to \(t(e))"
    case .speed(let s, let e, let f): return "Speed \(String(format: "%g", f))x from \(t(s)) to \(t(e))"
    case .crop: return "Crop"
    case .zoomPan: return "Zoom and pan"
    case .cursor: return "Cursor"
    case .zoomRegion: return "Zoom"
    case .annotation: return "Annotation"
    case .audio(let track, let gain, let muted): return "Audio \(track): " + (muted ? "muted" : "gain \(String(format: "%g", gain))")
    case .unknown(let kind, _): return "Unknown operation \(kind) (kept, not applied)"
    }
  }

  /// Writes a new file at `destination` (chosen by the user). The source recording is read only.
  func export(to destination: URL) async {
    guard let recFolder, let project = session?.project, canExport else { return }
    exportPhase = .exporting(0)
    do {
      let out = try await exporter.export(recFolder: recFolder, project: project, destination: destination) { [weak self] value in
        Task { @MainActor in
          if case .exporting = self?.exportPhase { self?.exportPhase = .exporting(value) }
        }
      }
      exportPhase = .done(out.path)
    } catch {
      exportPhase = .failed(ExportMessage.text(error))
    }
  }
}

extension Exporter {
  /// Problem codes the exporter normalizes instead of refusing (mirrors `Exporter.nonBlocking`, which is internal).
  static let nonBlockingCodes: Set<String> = ["unknownOp", "overlappingCuts", "badPath"]
}
