// Export of a `.rec` folder through an edit project. AVMutableComposition does the time work (trim/cut/speed as inserted
// ranges plus scaleTimeRange); an AVVideoComposition with a CoreImage handler does crop, zoom, annotations and the
// canvas. The output is written to a temporary file beside the destination and renamed on success, so a cancelled or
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
}

public enum Exporter {
  /// Problem codes that do not block an export (reported by `validate`, handled by normalization).
  static let nonBlocking: Set<String> = ["unknownOp", "overlappingCuts", "badPath"]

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
  /// Cancelling the calling Task cancels the export and removes any partial file.
  @discardableResult
  public static func export(recFolder: URL, project: EditProject, settings: ExportSettings,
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

    guard let videoEntry = manifest.tracks.first(where: { $0.kind == .video }) else { throw ExportError.sourceMissing("video track") }
    let videoURL = recFolder.appendingPathComponent(videoEntry.file)
    guard fm.fileExists(atPath: videoURL.path) else { throw ExportError.sourceMissing(videoEntry.file) }
    let videoAsset = AVURLAsset(url: videoURL)
    let srcVideo: AVAssetTrack, videoDuration: CMTime
    do {
      guard try await videoAsset.load(.isReadable), let v = try await videoAsset.loadTracks(withMediaType: .video).first else { throw ExportError.sourceUnreadable(videoEntry.file) }
      srcVideo = v; videoDuration = try await videoAsset.load(.duration)
    } catch let e as ExportError { throw e } catch { throw ExportError.sourceUnreadable(videoEntry.file) }
    let natural = try await srcVideo.load(.naturalSize)
    let nominalFps = (try? await srcVideo.load(.nominalFrameRate)).map { $0 > 0 ? Double($0) : 30 } ?? 30
    let sourceDuration = min(videoDuration.seconds, max(manifest.durationSec, 0) + 0.5)

    let timeline = project.resolve(sourceDuration: sourceDuration)
    if timeline.pieces.isEmpty { throw ExportError.emptyOutput }

    // audio sources named by the manifest (system audio muxed in video.mp4, mic.m4a, ...)
    var keepAlive: [AVURLAsset] = [videoAsset]  // an AVAssetTrack does not retain its asset: inserting from a released asset fails (-12780)
    var audioSources: [(id: String, track: AVAssetTrack, start: Double, duration: Double)] = []
    for t in manifest.tracks where t.kind == .audio {
      let url = recFolder.appendingPathComponent(t.file)
      guard fm.fileExists(atPath: url.path) else { throw ExportError.sourceMissing(t.file) }
      let a = t.file == videoEntry.file ? videoAsset : AVURLAsset(url: url)
      guard let tr = try? await a.loadTracks(withMediaType: .audio).first, let tr2 = try? await tr.load(.timeRange) else { throw ExportError.sourceUnreadable(t.file) }
      if let ua = a as? AVURLAsset { keepAlive.append(ua) }
      audioSources.append((t.id, tr, tr2.start.seconds, tr2.end.seconds))
    }

    defer { withExtendedLifetime(keepAlive) {} }
    // composition
    let comp = AVMutableComposition()
    guard let cv = comp.addMutableTrack(withMediaType: .video, preferredTrackID: kCMPersistentTrackID_Invalid) else { throw ExportError.exportFailed("cannot add video track") }
    var ca: [(id: String, track: AVMutableCompositionTrack)] = []
    for s in audioSources {
      if let t = comp.addMutableTrack(withMediaType: .audio, preferredTrackID: kCMPersistentTrackID_Invalid) { ca.append((s.id, t)) }
    }
    let ts: CMTimeScale = 60000
    func cm(_ s: Double) -> CMTime { CMTime(seconds: s, preferredTimescale: ts) }
    do {
      for p in timeline.pieces {
        let at: CMTime = cv.segments.isEmpty ? .zero : cv.timeRange.end  // an empty track's end is invalid, which makes scaleTimeRange a silent no-op
        let range = CMTimeRange(start: cm(p.srcStart), end: cm(min(p.srcEnd, sourceDuration)))
        do { try cv.insertTimeRange(range, of: srcVideo, at: at) } catch { throw ExportError.exportFailed("video insert \(range.start.seconds)-\(range.end.seconds) at \(at.seconds): \(error)") }
        for (i, s) in audioSources.enumerated() where p.srcStart < s.duration {
          let r = CMTimeRange(start: cm(max(p.srcStart, s.start)), end: cm(min(p.srcEnd, s.duration)))
          if r.duration.seconds > 0 { do { try ca[i].track.insertTimeRange(r, of: s.track, at: at) } catch { throw ExportError.exportFailed("audio \(s.id) [start \(s.start) end \(s.duration)] insert \(r.start.seconds)-\(r.end.seconds) of \(s.duration): \(error)") } }
        }
        if abs(p.speed - 1) > 1e-9 {
          comp.scaleTimeRange(CMTimeRange(start: at, duration: range.duration), toDuration: CMTime(seconds: range.duration.seconds / p.speed, preferredTimescale: ts))
        }
      }
    } catch let e as ExportError { throw e } catch { throw ExportError.exportFailed("composition: \(error)") }

    // audio mix (gain / mute per manifest track id)
    let mixSettings = project.audioSettings
    var mix: AVMutableAudioMix?
    if !mixSettings.isEmpty {
      let m = AVMutableAudioMix()
      m.inputParameters = ca.compactMap { c in
        guard let s = mixSettings[c.id] else { return nil }
        let prm = AVMutableAudioMixInputParameters(track: c.track)
        prm.setVolume(s.muted ? 0 : Float(s.gain), at: .zero)
        return prm
      }
      mix = m
    }

    // video composition only when the frames change
    let effectiveProject = Self.effectiveProjectForRender(project, manifest: manifest)
    let r = effectiveProject.render
    let visual = effectiveProject.crop != nil || !effectiveProject.zoomKeyframes.isEmpty || !effectiveProject.annotations.isEmpty || r.hasDecoration || r.width != nil
    var vcomp: AVMutableVideoComposition?
    if visual {
      let renderer = FrameRenderer(source: natural, project: effectiveProject)
      let vc = AVMutableVideoComposition(asset: comp, applyingCIFiltersWithHandler: { req in
        let src = timeline.sourceTime(forOutputTime: req.compositionTime.seconds)
        req.finish(with: renderer.render(source: req.sourceImage, sourceTime: src), context: nil)
      })
      vc.renderSize = renderer.canvas
      vc.frameDuration = CMTime(value: 1, timescale: CMTimeScale(max(1, nominalFps.rounded())))  // RenderSettings.fps is advisory: AVAssetExportSession keeps the source rate
      vcomp = vc
    }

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
    session.timeRange = CMTimeRange(start: .zero, duration: cv.timeRange.duration)
    if let vcomp { session.videoComposition = vcomp }
    if let mix { session.audioMix = mix }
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
