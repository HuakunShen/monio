// One builder for everything an export or a preview needs: the AVMutableComposition (trim/cut/speed/tail hold),
// the AVVideoComposition (per-frame CoreImage pass), the audio mix, and the output duration. Written fresh.
import AVFoundation
import CoreGraphics
import Foundation
import MonioEditorCore
import MonioRecordManifest

/// Tail hold arithmetic for a timeline piece that reaches past the last decoded video frame.
/// `insertStart...insertEnd` is the source range available to insert, `holdOut` the output duration of the
/// stretchable last-frame hold after speed, `extraOut` the output time added to it for the missing tail.
struct HoldPlan: Equatable {
  var insertStart: Double
  var insertEnd: Double
  var holdOut: Double
  var extraOut: Double
}

public struct RenderPlan: @unchecked Sendable {
  public let composition: AVMutableComposition
  public let videoComposition: AVMutableVideoComposition?
  public let audioMix: AVMutableAudioMix?
  /// The video track's duration in the composition.
  public let duration: CMTime
  public let canvas: CGSize
  public let frameRate: Double
  let keepAlive: [AVURLAsset]

  /// nil = the piece is fully inside the recorded video.
  static func holdPlan(piece p: TimelinePiece, videoEnd: Double, hold: Double = 1.0 / 30) -> HoldPlan? {
    guard videoEnd.isFinite, videoEnd > 0, hold.isFinite, hold > 0, p.speed.isFinite, p.speed > 0 else { return nil }
    guard p.srcEnd > videoEnd + 1e-6 else { return nil }
    let vEnd = max(0, videoEnd)
    let insertStart: Double
    if p.srcStart >= vEnd - 1e-9 {
      // The piece starts in the tail: hold the last `hold` seconds of available video.
      insertStart = max(0, vEnd - hold)
    } else {
      insertStart = max(0, p.srcStart)
    }
    let insertEnd = vEnd
    let insertedSrc = insertEnd - insertStart
    guard insertedSrc > 1e-9 else { return nil }
    let desiredOut = max(0, p.srcEnd - p.srcStart) / p.speed
    let insertedOut = insertedSrc / p.speed
    let holdOut = min(hold, insertedSrc) / p.speed
    let extraOut = max(0, desiredOut - insertedOut)
    return HoldPlan(insertStart: insertStart, insertEnd: insertEnd, holdOut: holdOut, extraOut: extraOut)
  }

  /// The folder `edit.json` lives in when the caller does not say: `recordingPath` steps above the recording.
  public static func projectFolder(recFolder: URL, project: EditProject) -> URL {
    let steps = RenderSettings.isSafeImagePath(project.recordingPath)
      ? project.recordingPath.split(separator: "/").filter { $0 != "." }.count : 1
    var url = recFolder
    for _ in 0..<max(1, steps) { url.deleteLastPathComponent() }
    return url
  }

  /// `projectFolder` is where `render.backgroundImage` is relative to; nil derives it from `recordingPath`.
  public static func build(recFolder: URL, project: EditProject, projectFolder: URL? = nil) async throws -> RenderPlan {
    let fm = FileManager.default
    guard fm.fileExists(atPath: recFolder.appendingPathComponent("manifest.json").path) else { throw ExportError.sourceMissing("manifest.json") }
    let manifest: RecordManifest
    do { manifest = try ManifestCodec.decode(Data(contentsOf: recFolder.appendingPathComponent("manifest.json"))) }
    catch { throw ExportError.sourceUnreadable("manifest.json") }
    guard manifest.isComplete else { throw ExportError.sourceIncomplete }
    let blocking = EditValidator.validate(project, manifest: manifest).filter { !Exporter.nonBlocking.contains($0.code) }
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
    let videoEnd = videoDuration.seconds

    // Cursor track: needed only when the cursor is not already in the video pixels and the look shows it.
    let videoHasCursor = videoEntry.cursorInVideo ?? true
    let look = project.cursorLook ?? CursorLook()
    let pointerEntry = manifest.tracks.first { $0.kind == .pointer }
    var pointerPath: PointerPath?
    let drawsCursor = !videoHasCursor && look.visible
    // The click effect and a following zoom use the track too, but do without it when the take has none.
    let wantsPointer = (!videoHasCursor && look.clickEffect) || project.zoomRegions.contains(where: \.follow)
    if drawsCursor && pointerEntry == nil { throw ExportError.sourceMissing("pointer track") }
    if drawsCursor || wantsPointer, let pe = pointerEntry {
      let url = recFolder.appendingPathComponent(pe.file)
      do {
        let data = try Data(contentsOf: url)
        let sidecar = try PointerTrackCodec.decode(data)
        pointerPath = try PointerPath(sidecar: sidecar)
      } catch { throw ExportError.sourceUnreadable(pe.file) }
    }
    let cursorActive = pointerPath != nil
    let zoomActive = !project.zoomRegions.isEmpty
    // A clean take (cursor not in the pixels) has frames only where the screen changed, so it needs fixed output timing
    // and the held tail even when the cursor is hidden.
    let fixedTiming = !videoHasCursor || cursorActive || zoomActive

    let sourceDuration: Double
    if fixedTiming && (pointerEntry != nil || !videoHasCursor) {
      sourceDuration = max(manifest.durationSec, 0)
    } else {
      sourceDuration = min(videoEnd, max(manifest.durationSec, 0) + 0.5)
    }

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
      keepAlive.append(a)
      audioSources.append((t.id, tr, tr2.start.seconds, tr2.end.seconds))
    }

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
        let hold = fixedTiming ? Self.holdPlan(piece: p, videoEnd: videoEnd) : nil
        let insertStart = hold?.insertStart ?? p.srcStart
        let insertEnd = hold?.insertEnd ?? min(p.srcEnd, sourceDuration)
        let range = CMTimeRange(start: cm(insertStart), end: cm(insertEnd))
        guard range.duration.seconds > 0 else { continue }
        do { try cv.insertTimeRange(range, of: srcVideo, at: at) } catch { throw ExportError.exportFailed("video insert \(range.start.seconds)-\(range.end.seconds) at \(at.seconds): \(error)") }
        for (i, s) in audioSources.enumerated() where p.srcStart < s.duration {
          let r = CMTimeRange(start: cm(max(p.srcStart, s.start)), end: cm(min(p.srcEnd, s.duration)))
          if r.duration.seconds > 0 { do { try ca[i].track.insertTimeRange(r, of: s.track, at: at) } catch { throw ExportError.exportFailed("audio \(s.id) [start \(s.start) end \(s.duration)] insert \(r.start.seconds)-\(r.end.seconds) of \(s.duration): \(error)") } }
        }
        if abs(p.speed - 1) > 1e-9 {
          comp.scaleTimeRange(CMTimeRange(start: at, duration: range.duration), toDuration: CMTime(seconds: range.duration.seconds / p.speed, preferredTimescale: ts))
        }
        if let hold {
          let insertedOut = range.duration.seconds / p.speed
          let end = CMTimeAdd(at, cm(insertedOut))
          let holdDuration = cm(hold.holdOut)
          let tailStart = CMTimeSubtract(end, holdDuration)
          let stretched = CMTimeAdd(holdDuration, cm(hold.extraOut))
          cv.scaleTimeRange(CMTimeRange(start: tailStart, duration: holdDuration), toDuration: stretched)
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
    let effectiveProject = Exporter.effectiveProjectForRender(project, manifest: manifest)
    let r = effectiveProject.render
    let visual = effectiveProject.crop != nil || !effectiveProject.zoomKeyframes.isEmpty || !effectiveProject.annotations.isEmpty
      || r.hasDecoration || r.width != nil || fixedTiming
    let canvas = FrameRenderer.canvasSize(source: natural, project: effectiveProject)
    // Loaded even when the backdrop turns out to be hidden, so a bad image never passes silently.
    var backdropImage: CGImage?
    if let path = r.backgroundImage {
      let folder = projectFolder ?? Self.projectFolder(recFolder: recFolder, project: project)
      backdropImage = try BackdropImage.load(folder.appendingPathComponent(path), name: path, covering: canvas)
    }
    let frameRate: Double
    var vcomp: AVMutableVideoComposition?
    if visual {
      let renderer = FrameRenderer(source: natural, project: effectiveProject, pointer: pointerPath, cursor: look,
                                   backdropImage: backdropImage, drawsPointer: !videoHasCursor, timeline: timeline)
      let vc = AVMutableVideoComposition(asset: comp, applyingCIFiltersWithHandler: { req in
        let src = timeline.sourceTime(forOutputTime: req.compositionTime.seconds)
        req.finish(with: renderer.render(source: req.sourceImage, sourceTime: src), context: nil)
      })
      vc.renderSize = renderer.canvas
      if fixedTiming {
        let fps = min(120, max(1, r.fps ?? Int((videoEntry.fpsNominal ?? 30).rounded())))
        frameRate = Double(fps)
        vc.sourceTrackIDForFrameTiming = kCMPersistentTrackID_Invalid
        // Tag the frames explicitly: untagged small outputs are otherwise encoded and decoded with different colour
        // matrices, and the exported file no longer matches the preview.
        vc.colorPrimaries = AVVideoColorPrimaries_ITU_R_709_2
        vc.colorTransferFunction = AVVideoTransferFunction_ITU_R_709_2
        vc.colorYCbCrMatrix = AVVideoYCbCrMatrix_ITU_R_709_2
        vc.frameDuration = CMTime(value: 1, timescale: CMTimeScale(fps))
      } else {
        frameRate = nominalFps
        vc.frameDuration = CMTime(value: 1, timescale: CMTimeScale(max(1, nominalFps.rounded())))  // RenderSettings.fps is advisory: AVAssetExportSession keeps the source rate
      }
      vcomp = vc
    } else {
      frameRate = nominalFps
    }

    return RenderPlan(composition: comp, videoComposition: vcomp, audioMix: mix, duration: cv.timeRange.duration,
                      canvas: canvas, frameRate: frameRate, keepAlive: keepAlive)
  }
}
