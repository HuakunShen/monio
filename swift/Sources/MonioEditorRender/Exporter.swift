// Export of a `.rec` folder through an edit project. AVMutableComposition does the time work (trim/cut/speed as inserted
// ranges plus scaleTimeRange); an AVVideoComposition with a CoreImage handler does crop, zoom, annotations, cursor and
// the canvas. The output is written to a temporary file beside the destination and renamed on success, so a cancelled or
// failed export leaves nothing at the destination, and an existing destination is never overwritten.
// Design reference: Xross XrossRecordCore/DemoRenderer.swift (composition then export); written fresh.
import AVFoundation
import CoreImage
import Foundation
import MonioEditorCore
import MonioRecordManifest

public enum ExportError: Error, Equatable {
  case sourceMissing(String)
  case sourceUnreadable(String)
  case sourceIncomplete
  case invalidProject([EditProblem])
  case destinationExists(URL)
  case emptyOutput
  case cancelled
  case exportFailed(String)
  /// The background image is missing, not a regular file, or not a readable image. The value is the project's path.
  case backgroundImageUnreadable(String)
  /// The background image is over `BackdropImage.maxFileBytes` or `BackdropImage.maxSide`.
  case backgroundImageTooLarge(String)
}

public enum Exporter {
  /// Problem codes that do not block an export (reported by `validate`, handled by normalization).
  static let nonBlocking: Set<String> = ["unknownOp", "overlappingCuts", "badPath",
                                         "unknownCursorStyle", "noPointerTrack", "cursorAlreadyInVideo", "zoomPanShadowed"]

  /// Prevents double-burning annotations when the source manifest already burned annotations into video.mp4.
  public static func effectiveProjectForRender(_ project: EditProject, manifest: RecordManifest) -> EditProject {
    let alreadyBurnedIn = manifest.tracks.contains { $0.kind == .annotation && $0.annotationCompositing == "burn-in" }
    guard alreadyBurnedIn else { return project }
    var copy = project
    copy.ops = project.ops.filter {
      if case .annotation = $0 { return false }
      return true
    }
    return copy
  }

  /// Exports `recFolder` + `project` to `settings.destination`. `progress` receives 0...1 (approximately every 0.1 s).
  /// `projectFolder` is the folder of `edit.json` (see `RenderPlan.build`).
  /// Cancelling the calling Task cancels the export and removes any partial file.
  @discardableResult
  public static func export(recFolder: URL, project: EditProject, settings: ExportSettings, projectFolder: URL? = nil,
                            progress: (@Sendable (Double) -> Void)? = nil) async throws -> URL {
    let fm = FileManager.default
    let dest = settings.destination
    if fm.fileExists(atPath: dest.path) { throw ExportError.destinationExists(dest) }
    guard fm.fileExists(atPath: recFolder.appendingPathComponent("manifest.json").path) else { throw ExportError.sourceMissing("manifest.json") }
    let manifest: RecordManifest
    do { manifest = try ManifestCodec.decode(Data(contentsOf: recFolder.appendingPathComponent("manifest.json"))) }
    catch { throw ExportError.sourceUnreadable("manifest.json") }
    guard manifest.isComplete else { throw ExportError.sourceIncomplete }
    let blocking = EditValidator.validate(project, manifest: manifest).filter { !nonBlocking.contains($0.code) }
    if !blocking.isEmpty { throw ExportError.invalidProject(blocking) }

    let plan = try await RenderPlan.build(recFolder: recFolder, project: project, projectFolder: projectFolder)
    let comp = plan.composition

    // export through a temp file beside the destination
    let preset = settings.codec == .hevc ? AVAssetExportPresetHEVCHighestQuality : AVAssetExportPresetHighestQuality
    guard let session = AVAssetExportSession(asset: comp, presetName: preset) else { throw ExportError.exportFailed("no export session for preset") }
    let temp = dest.deletingLastPathComponent().appendingPathComponent(".\(dest.lastPathComponent).\(UUID().uuidString.prefix(8)).partial")
    defer { try? fm.removeItem(at: temp) }
    session.outputURL = temp
    session.outputFileType = settings.container == .mov ? .mov : .mp4
    session.shouldOptimizeForNetworkUse = settings.container == .mp4
    session.audioTimePitchAlgorithm = .spectral
    // time-stretched audio can run ~0.1 s past the picture; the picture decides the length
    session.timeRange = CMTimeRange(start: .zero, duration: plan.duration)
    if let vcomp = plan.videoComposition { session.videoComposition = vcomp }
    if let mix = plan.audioMix { session.audioMix = mix }
    if Task.isCancelled { throw ExportError.cancelled }

    let gate = ExportGate(session)
    let poller = Task {
      while !Task.isCancelled { progress?(Double(gate.session.progress)); try? await Task.sleep(nanoseconds: 100_000_000) }
    }
    defer { poller.cancel() }
    await withTaskCancellationHandler {
      await withCheckedContinuation { (k: CheckedContinuation<Void, Never>) in
        if !gate.start({ k.resume() }) { k.resume() }
      }
    } onCancel: { gate.cancel() }

    withExtendedLifetime(plan) {}
    switch session.status {
    case .completed:
      progress?(1)
      do { try fm.moveItem(at: temp, to: dest) }
      catch { throw fm.fileExists(atPath: dest.path) ? ExportError.destinationExists(dest) : ExportError.exportFailed("move: \(error.localizedDescription)") }
      return dest
    case .cancelled: throw ExportError.cancelled
    case .unknown, .waiting where Task.isCancelled: throw ExportError.cancelled
    default: throw ExportError.exportFailed(session.error?.localizedDescription ?? "export failed")
    }
  }
}

/// Orders start and cancel: a cancel that arrives before the export started prevents the start (cancelling an unstarted
/// AVAssetExportSession can leave its completion handler uncalled); a cancel after the start cancels the session.
private final class ExportGate: @unchecked Sendable {
  let session: AVAssetExportSession
  private let lock = NSLock()
  private var started = false, cancelled = false
  init(_ s: AVAssetExportSession) { session = s }
  func start(_ completion: @escaping @Sendable () -> Void) -> Bool {
    lock.lock(); defer { lock.unlock() }
    if cancelled { return false }
    started = true
    session.exportAsynchronously(completionHandler: completion)
    return true
  }
  func cancel() {
    lock.lock(); defer { lock.unlock() }
    cancelled = true
    if started { session.cancelExport() }
  }
}
