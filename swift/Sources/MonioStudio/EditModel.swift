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

/// Reading the pointer track, behind a protocol so tests can inject a path.
protocol PointerLoading {
  /// nil when the recording has no pointer track or it cannot be read.
  func load(recFolder: URL, manifest: RecordManifest) -> PointerPath?
}

struct RealPointerLoader: PointerLoading {
  func load(recFolder: URL, manifest: RecordManifest) -> PointerPath? {
    guard let entry = manifest.tracks.first(where: { $0.kind == .pointer }),
      let data = try? Data(contentsOf: recFolder.appendingPathComponent(entry.file)),
      let sidecar = try? PointerTrackCodec.decode(data)
    else { return nil }
    return try? PointerPath(sidecar: sidecar)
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
    case .backgroundImageUnreadable(let path): return "The background picture \(path) is missing or not a readable image."
    case .backgroundImageTooLarge(let path):
      return "The background picture \(path) is too large (32 MB and 8192 pixels a side at most)."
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

  /// The zoom level of the next generate, of "Add at playhead" and of "set all".
  @Published var autoZoomScale = 1.9
  /// Why the last zoom action did nothing.
  @Published private(set) var zoomNote = ""
  /// Why the last backdrop picture was not used.
  @Published private(set) var backdropNote = ""

  let preview: EditPreviewModel
  private var manifest: RecordManifest?
  private var pointerPath: PointerPath?
  private let exporter: RecordingExporting
  private let pointers: PointerLoading

  init(
    exporter: RecordingExporting = RealRecordingExporter(), pointers: PointerLoading = RealPointerLoader(),
    preview: EditPreviewModel? = nil
  ) {
    self.exporter = exporter
    self.pointers = pointers
    self.preview = preview ?? EditPreviewModel()
  }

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
      pointerPath = pointers.load(recFolder: url, manifest: decoded)
      zoomNote = ""
      backdropNote = ""
      preview.reset()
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
      pointerPath = nil
      zoomNote = ""
      preview.reset()
      recFolder = nil
      summary = nil
      session = nil
      problems = []
      status = "That folder is not a Monio recording: \(error)"
      return false
    }
  }

  /// After every change of the project: validate it and rebuild the preview.
  private func revalidate() {
    guard let session, let manifest else { problems = []; return }
    problems = EditValidator.validate(session.project, manifest: manifest)
    if let recFolder { preview.projectChanged(recFolder: recFolder, project: session.project) }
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

  // MARK: cursor

  var hasPointerTrack: Bool { manifest?.tracks.contains { $0.kind == .pointer } ?? false }
  /// A missing flag means the cursor is in the pixels.
  var videoHasCursor: Bool { manifest?.tracks.first { $0.kind == .video }?.cursorInVideo ?? true }
  var pointerSummary: (samples: Int, visible: Int, clicks: Int)? {
    pointerPath.map { ($0.sampleCount, $0.visibleSampleCount, $0.clicks.count) }
  }
  var cursorLook: CursorLook { session?.project.cursorLook ?? CursorLook() }

  /// Why the whole Cursor card is disabled, or nil.
  var cursorDisabledReason: String? {
    videoHasCursor ? "This recording has the cursor in the video itself, so its shape and size cannot be changed." : nil
  }

  /// What is wrong with the pointer data of a recording whose cursor is not in the video, or nil.
  var pointerNote: String? {
    guard session != nil, !videoHasCursor else { return nil }
    if !hasPointerTrack { return "This recording has no pointer track. Turn Show cursor off to export it." }
    guard let summary = pointerSummary else { return "The pointer track could not be read. Turn Show cursor off to export." }
    if summary.visible == 0 {
      return "The pointer never entered the recorded area (for example it stayed on another display), so there is no cursor to draw."
    }
    return nil
  }

  /// Replaces the last cursor op, or adds one.
  func setCursor(_ look: CursorLook) {
    guard look != cursorLook else { return }
    let last = ops.lastIndex { if case .cursor = $0 { return true } else { return false } }
    if let last { apply(.replace(index: last, .cursor(look))) } else { apply(.add(.cursor(look))) }
  }

  // MARK: backdrop

  var render: RenderSettings { session?.project.render ?? RenderSettings() }
  /// Where `render.backgroundImage` is relative to: the folder that holds the recording (and its `edit.json`).
  var projectFolder: URL? { recFolder?.deletingLastPathComponent() }

  private func changeRender(_ change: (inout RenderSettings) -> Void) {
    guard session != nil else { return }
    var next = render
    change(&next)
    backdropNote = ""
    if next != render { apply(.setRender(next)) }
  }

  func setPadding(_ value: Double) { changeRender { $0.padding = max(0, value.rounded()) } }
  func setCornerRadius(_ value: Double) { changeRender { $0.cornerRadius = max(0, value.rounded()) } }

  /// The slider sets the blur; a shadow that had no strength or drop yet gets a soft one.
  func setShadowRadius(_ value: Double) {
    changeRender {
      let radius = max(0, value.rounded())
      if radius > 0, $0.shadow.opacity == 0 {
        $0.shadow = ShadowSettings(radius: radius, offsetY: (radius * 0.45).rounded(), opacity: 0.45)
      } else {
        $0.shadow.radius = radius
      }
    }
  }

  func setBackgroundColor(_ color: RGBA) {
    changeRender { $0.background = color; $0.gradient = nil; $0.backgroundImage = nil }
  }

  func setGradient(_ gradient: BackdropGradient) {
    changeRender { $0.gradient = gradient; $0.backgroundImage = nil }
  }

  /// Padding, corners and shadow in proportion to the source and a gradient; with a pointer track also the click effect,
  /// cursor smoothing and following zooms. One undo step.
  func applyDemoLook() {
    guard let project = session?.project else { return }
    let video = manifest?.tracks.first { $0.kind == .video }
    let side = Double(min(video?.width ?? 1920, video?.height ?? 1080))
    var next = project.render
    next.padding = (side * 0.08).rounded()
    next.cornerRadius = (side * 0.018).rounded()
    next.shadow = ShadowSettings(radius: (side * 0.045).rounded(), offsetY: (side * 0.018).rounded(), opacity: 0.45)
    next.gradient = BackdropPreset.all[0].gradient
    next.backgroundImage = nil
    var commands: [EditCommand] = [.setRender(next)]
    if hasPointerTrack {
      commands += ops.enumerated().compactMap { index, op in
        guard case .zoomRegion(var region) = op, !region.follow else { return nil }
        region.follow = true
        return .replace(index: index, .zoomRegion(region))
      }
      // Last, because it may add an op.
      if !videoHasCursor { commands.append(AutoZoom.cursorPolishCommand(in: project)) }
    }
    backdropNote = ""
    apply(.batch(commands))
  }

  /// Copies a downscaled JPEG of a desktop picture next to the recording and uses it.
  func setWallpaper(from source: URL) {
    guard session != nil, projectFolder != nil else { return }
    let temp = FileManager.default.temporaryDirectory.appendingPathComponent("monio-wallpaper-\(UUID().uuidString)")
    defer { try? FileManager.default.removeItem(at: temp) }
    do {
      try FileManager.default.createDirectory(at: temp, withIntermediateDirectories: true)
      let jpeg = temp.appendingPathComponent("wallpaper.jpg")
      try WallpaperLibrary.writeJPEG(of: source, to: jpeg)
      setBackgroundImage(from: jpeg)
    } catch {
      backdropNote = "\(source.lastPathComponent) could not be read as a picture."
    }
  }

  /// Copies the picture next to the recording and uses the copy. Nothing there is ever overwritten, so undo keeps
  /// pointing at the picture it had.
  func setBackgroundImage(from source: URL) {
    guard session != nil, let folder = projectFolder, let recFolder else { return }
    do {
      // Refuse what the export would refuse, before anything is copied.
      _ = try BackdropImage.load(source, name: source.lastPathComponent, covering: CGSize(width: 16, height: 16))
      let name = try Self.copy(
        source.resolvingSymlinksInPath(), into: folder, stem: recFolder.deletingPathExtension().lastPathComponent + "-backdrop",
        ext: source.pathExtension.lowercased())
      changeRender { $0.backgroundImage = name }
    } catch let error as ExportError {
      backdropNote = ExportMessage.text(error)
    } catch {
      backdropNote = "The picture could not be copied next to the recording: \(error.localizedDescription)"
    }
  }

  private static func copy(_ source: URL, into folder: URL, stem: String, ext: String) throws -> String {
    let fm = FileManager.default
    var number = 1
    while true {
      let name = stem + (number == 1 ? "" : "-\(number)") + (ext.isEmpty ? "" : ".\(ext)")
      let target = folder.appendingPathComponent(name)
      // attributesOfItem does not follow links, so a dangling one also counts as taken.
      guard let type = (try? fm.attributesOfItem(atPath: target.path))?[.type] as? FileAttributeType else {
        try fm.copyItem(at: source, to: target)
        return name
      }
      if type == .typeRegular, fm.contentsEqual(atPath: source.path, andPath: target.path) { return name }
      number += 1
    }
  }

  // MARK: zoom

  var zoomRegions: [ZoomRegion] { session?.project.zoomRegions ?? [] }

  /// Replaces the automatic regions with new ones from the recorded clicks, as one undo step.
  func generateAutoZoom() {
    guard let session else { return }
    var options = AutoZoomOptions()
    options.scale = autoZoomScale
    let regions = AutoZoom.regions(clicks: pointerPath?.clicks ?? [], duration: sourceDuration, options: options)
    guard !regions.isEmpty else {
      zoomNote = whyNoZooms()
      return
    }
    zoomNote = ""
    apply(AutoZoom.replaceAutoCommands(in: session.project, with: regions, polishCursor: !videoHasCursor))
  }

  private func whyNoZooms() -> String {
    if !hasPointerTrack { return "No zooms: this recording has no pointer track." }
    guard let summary = pointerSummary else { return "No zooms: the pointer track could not be read." }
    if summary.visible == 0 { return "No zooms: the pointer never entered the recorded area." }
    if summary.clicks == 0 { return "No zooms: no clicks were recorded inside the recorded area." }
    return "No zooms: every click is too close to the end of the recording."
  }

  private func regionIndex(id: String) -> Int? {
    ops.firstIndex { if case .zoomRegion(let r) = $0 { return r.id == id } else { return false } }
  }

  /// Replaces the region with the same id and marks it manual. Times are kept inside the recording.
  func updateZoomRegion(_ region: ZoomRegion) {
    guard let index = regionIndex(id: region.id), case .zoomRegion(let old) = ops[index] else { return }
    var next = region
    next.end = min(next.end, sourceDuration)
    next.start = max(0, next.start)
    next.source = old.source
    guard next != old else { return }
    next.source = "manual"
    apply(.replace(index: index, .zoomRegion(next)))
  }

  func removeZoomRegion(id: String) {
    if let index = regionIndex(id: id) { apply(.remove(index: index)) }
  }

  func removeZoomRegions(autoOnly: Bool) {
    // Highest index first, so each removal leaves the earlier indices valid.
    let commands: [EditCommand] = ops.enumerated().reversed().compactMap { index, op in
      guard case .zoomRegion(let r) = op, !autoOnly || r.source == "auto" else { return nil }
      return .remove(index: index)
    }
    if !commands.isEmpty { apply(.batch(commands)) }
  }

  /// Gives every region the chosen zoom level. Sources stay, so a later generate still replaces the automatic ones.
  func setAllZoomScales() {
    let commands: [EditCommand] = ops.enumerated().compactMap { index, op in
      guard case .zoomRegion(var r) = op, r.scale != autoZoomScale else { return nil }
      r.scale = autoZoomScale
      return .replace(index: index, .zoomRegion(r))
    }
    if !commands.isEmpty { apply(.batch(commands)) }
  }

  /// A 2 s manual region from `t` (source seconds), aimed at the pointer at that time or at the centre.
  func addZoomRegion(atSourceTime t: Double) {
    guard session != nil, sourceDuration > 0 else { return }
    let start = min(max(0, t), max(0, sourceDuration - 2))
    let pointer = pointerPath?.state(at: t)
    zoomNote = ""
    apply(.add(.zoomRegion(ZoomRegion(
      start: start, end: min(sourceDuration, start + 2), scale: autoZoomScale,
      cx: min(max(pointer?.x ?? 0.5, 0), 1), cy: min(max(pointer?.y ?? 0.5, 0), 1), source: "manual"))))
  }

  // MARK: preview time

  /// "Add at playhead": the preview runs in output time, regions in source time.
  func addZoomRegionAtPlayhead() {
    guard let session else { return }
    addZoomRegion(atSourceTime: session.project.sourceTime(forOutputTime: preview.time, sourceDuration: sourceDuration))
  }

  /// "Jump to": shows a moment just after the camera has moved in.
  func jump(to region: ZoomRegion) {
    guard let session else { return }
    preview.seek(session.project.outputTime(forSourceTime: region.start + 0.7, sourceDuration: sourceDuration))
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
  static let nonBlockingCodes: Set<String> = [
    "unknownOp", "overlappingCuts", "badPath",
    "unknownCursorStyle", "noPointerTrack", "cursorAlreadyInVideo", "zoomPanShadowed",
  ]
}
