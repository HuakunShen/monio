// The operations behind both front ends (command line and MCP). Every path goes through `PathPolicy`; results are
// JSON objects. The recording is only ever read.
import CoreGraphics
import Foundation
import ImageIO
import MonioEditorCore
import MonioEditorRender
import MonioRecordManifest

public struct RenderService: Sendable {
  public let paths: PathPolicy
  public init(paths: PathPolicy) { self.paths = paths }

  static let maxDocumentBytes = 8 << 20
  static let maxPointerBytes = 256 << 20
  static let maxListedClicks = 2000
  static let maxOps = 10_000
  /// Mirrors the codes the exporter normalizes instead of refusing (`Exporter.nonBlocking` is internal).
  static let warningCodes: Set<String> = [
    "unknownOp", "overlappingCuts", "badPath", "unknownCursorStyle", "noPointerTrack", "cursorAlreadyInVideo",
    "zoomPanShadowed", "ignoredField",
  ]

  // MARK: - recording

  struct Recording {
    var folder: URL
    var manifest: RecordManifest
  }

  /// Opens a `.rec` folder and checks that every file it names is a plain file name that stays inside the root.
  func recording(_ path: String) throws -> Recording {
    let folder = try paths.resolve(path)
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: folder.path, isDirectory: &isDir) else {
      throw Failure(.notFound, "no recording at \(path)")
    }
    guard isDir.boolValue, folder.pathExtension.lowercased() == "rec" else {
      throw Failure(.notARecording, "a recording is a folder ending in .rec")
    }
    let manifestURL = try member(folder, "manifest.json")
    guard FileManager.default.fileExists(atPath: manifestURL.path) else { throw Failure(.notARecording, "no manifest.json") }
    let data = try read(manifestURL, limit: Self.maxDocumentBytes)
    let manifest: RecordManifest
    do { manifest = try ManifestCodec.decode(data) } catch { throw Failure(.notARecording, "manifest.json is not a monio recording manifest") }
    for t in manifest.tracks { _ = try member(folder, t.file) }
    return Recording(folder: folder, manifest: manifest)
  }

  /// A file of the recording: a plain name whose resolved target is still allowed.
  private func member(_ folder: URL, _ name: String) throws -> URL {
    guard !name.isEmpty, name != ".", name != "..", !name.contains("/"), !name.contains("\0") else {
      throw Failure(.notARecording, "the manifest names a file that is not a plain file name")
    }
    return try paths.resolve(folder.path + "/" + name)
  }

  private func read(_ url: URL, limit: Int) throws -> Data {
    let attrs: [FileAttributeKey: Any]
    do { attrs = try FileManager.default.attributesOfItem(atPath: url.path) } catch { throw Failure(.notFound, "no file \(url.lastPathComponent)") }
    guard attrs[.type] as? FileAttributeType == .typeRegular else { throw Failure(.wrongFileType, "\(url.lastPathComponent) is not a regular file") }
    guard (attrs[.size] as? Int ?? 0) <= limit else { throw Failure(.tooLarge, "\(url.lastPathComponent) is too large") }
    do { return try Data(contentsOf: url) } catch { throw Failure(.sourceUnreadable, "\(url.lastPathComponent) could not be read") }
  }

  private func pointerPath(_ rec: Recording) throws -> PointerPath? {
    guard let entry = rec.manifest.tracks.first(where: { $0.kind == .pointer }) else { return nil }
    let data = try read(try member(rec.folder, entry.file), limit: Self.maxPointerBytes)
    do { return try PointerPath(sidecar: try PointerTrackCodec.decode(data)) } catch { throw Failure(.sourceUnreadable, "\(entry.file) is not a usable pointer track") }
  }

  // MARK: - project

  /// `<folder of the recording>/<recording name>.edit.json`
  func defaultProjectPath(_ rec: Recording) -> String {
    rec.folder.deletingPathExtension().path + ".edit.json"
  }

  private func projectURL(_ rec: Recording, _ path: String?) throws -> URL {
    let url = try paths.resolve(path ?? defaultProjectPath(rec))
    guard url.pathExtension.lowercased() == "json" else { throw Failure(.wrongFileType, "an edit project is a .json file") }
    return url
  }

  /// The recording's path as the project stores it: relative, downward only.
  private func relativeRecordingPath(_ rec: Recording, from project: URL) throws -> String {
    let dir = project.deletingLastPathComponent().path
    let prefix = dir.hasSuffix("/") ? dir : dir + "/"
    guard rec.folder.path.hasPrefix(prefix) else {
      throw Failure(.badRecordingPath, "the project must be in the folder of the recording or in a folder above it")
    }
    return String(rec.folder.path.dropFirst(prefix.count))
  }

  private func freshProject(_ rec: Recording, at url: URL) throws -> EditProject {
    EditProject(recordingId: rec.manifest.recordingId, recordingPath: try relativeRecordingPath(rec, from: url))
  }

  private func checkRecordingPath(_ p: EditProject, _ rec: Recording, projectAt url: URL) throws {
    let rel = p.recordingPath
    guard !rel.isEmpty, !rel.hasPrefix("/"), !rel.split(separator: "/").contains("..") else {
      throw Failure(.badRecordingPath, "recordingPath must be a relative path without ..")
    }
    let target = try paths.resolve(url.deletingLastPathComponent().path + "/" + rel)
    guard target.path == rec.folder.path else {
      throw Failure(.badRecordingPath, "recordingPath does not point at this recording")
    }
  }

  /// The background image, after symlinks, must stay inside the root. A path that is wrong by its spelling is left to
  /// the validator, which reports it.
  private func checkBackgroundImage(_ p: EditProject, projectAt url: URL) throws {
    guard let image = p.render.backgroundImage, RenderSettings.isSafeImagePath(image) else { return }
    _ = try paths.resolve(url.deletingLastPathComponent().path + "/" + image)
  }

  private func decodeProject(_ data: Data) throws -> EditProject {
    do { return try EditProjectCodec.decode(data) } catch EditProjectError.unsupportedVersion(let v) {
      throw Failure(.unsupportedVersion, "edit project version \(v) is newer than this tool")
    } catch {
      throw Failure(.notAProject, "not a monio.edit project" + Self.decodingDetail(data))
    }
  }

  /// Names the field that would not decode, for the message only.
  private static func decodingDetail(_ data: Data) -> String {
    func name(_ path: [CodingKey]) -> String { path.map { $0.intValue.map { "[\($0)]" } ?? $0.stringValue }.joined(separator: ".") }
    do { _ = try JSONDecoder().decode(EditProject.self, from: data) } catch let e as DecodingError {
      switch e {
      case .keyNotFound(let key, let c): return ": missing field \(name(c.codingPath + [key]))"
      case .typeMismatch(_, let c), .valueNotFound(_, let c): return ": wrong type at \(name(c.codingPath))"
      case .dataCorrupted(let c): return ": bad value at \(name(c.codingPath))"
      @unknown default: return ""
      }
    } catch {}
    return ""
  }

  struct Loaded {
    var project: EditProject
    var url: URL
    var exists: Bool
    /// Keys of the file that this version does not read.
    var ignored: [String]
  }

  /// The stored project, or an empty one when there is no file and no explicit path was given.
  private func load(_ rec: Recording, _ path: String?) throws -> Loaded {
    let url = try projectURL(rec, path)
    guard FileManager.default.fileExists(atPath: url.path) else {
      if path != nil { throw Failure(.notFound, "no project at \(url.lastPathComponent)") }
      return Loaded(project: try freshProject(rec, at: url), url: url, exists: false, ignored: [])
    }
    let data = try read(url, limit: Self.maxDocumentBytes)
    let project = try decodeProject(data)
    try checkRecordingPath(project, rec, projectAt: url)
    try checkBackgroundImage(project, projectAt: url)
    return Loaded(project: project, url: url, exists: true, ignored: try ignoredKeys(data, project))
  }

  /// Keys present in `data` that do not survive a decode and re-encode, so they have no effect (typos, mostly).
  private func ignoredKeys(_ data: Data, _ project: EditProject) throws -> [String] {
    guard let a = try? JSONSerialization.jsonObject(with: data),
      let b = try? JSONSerialization.jsonObject(with: try EditProjectCodec.encode(project))
    else { return [] }
    var out: [String] = []
    func walk(_ input: Any, _ kept: Any, _ at: String) {
      if let i = input as? [String: Any], let k = kept as? [String: Any] {
        for (key, value) in i.sorted(by: { $0.key < $1.key }) where !(value is NSNull) {
          let name = at.isEmpty ? key : at + "." + key
          if let other = k[key] { walk(value, other, name) } else { out.append(name) }
        }
      } else if let i = input as? [Any], let k = kept as? [Any] {
        for (n, pair) in zip(i, k).enumerated() { walk(pair.0, pair.1, "\(at)[\(n)]") }
      }
    }
    walk(a, b, "")
    return out
  }

  private static let knownKinds: Set<String> = ["trim", "cut", "speed", "crop", "zoomPan", "cursor", "zoomRegion", "annotation", "audio"]

  /// The validator's findings plus what it does not cover: render settings, malformed ops and ignored fields.
  private func problems(_ p: EditProject, _ rec: Recording, ignored: [String]) -> [EditProblem] {
    var out = EditValidator.validate(p, manifest: rec.manifest)
    if p.ops.count > Self.maxOps { out.append(EditProblem(code: "tooManyOps", message: "more than \(Self.maxOps) ops")) }
    for (i, op) in p.ops.enumerated() {
      if case .unknown(let kind, _) = op, Self.knownKinds.contains(kind) {
        out.append(EditProblem(code: "malformedOp", message: "op \"\(kind)\" has a missing or wrongly typed field", opIndex: i))
      }
    }
    out += renderProblems(p.render)
    out += ignored.map { EditProblem(code: "ignoredField", message: "\"\($0)\" is not a field of this version and has no effect") }
    return out
  }

  private func renderProblems(_ r: RenderSettings) -> [EditProblem] {
    var out: [EditProblem] = []
    func check(_ ok: Bool, _ message: String) { if !ok { out.append(EditProblem(code: "badRender", message: message)) } }
    func unit(_ v: Double) -> Bool { v >= 0 && v <= 1 }
    check((r.width == nil) == (r.height == nil), "render.width and render.height go together")
    for side in [r.width, r.height].compactMap({ $0 }) { check((16...7680).contains(side), "render width and height must be 16...7680") }
    if let fps = r.fps { check((1...120).contains(fps), "render.fps must be 1...120") }
    check(unit(r.background.r) && unit(r.background.g) && unit(r.background.b) && unit(r.background.a), "render.background components must be 0...1")
    check(r.padding >= 0 && r.padding <= 2048, "render.padding must be 0...2048")
    check(r.cornerRadius >= 0 && r.cornerRadius <= 2048, "render.cornerRadius must be 0...2048")
    check(r.shadow.radius >= 0 && r.shadow.radius <= 500 && unit(r.shadow.opacity) && abs(r.shadow.offsetY) <= 1000,
          "render.shadow needs radius 0...500, opacity 0...1 and offsetY within 1000")
    return out
  }

  private func blocking(_ all: [EditProblem]) -> [EditProblem] { all.filter { !Self.warningCodes.contains($0.code) } }

  /// Loads a project that is safe to render.
  private func renderable(_ rec: Recording, _ path: String?) throws -> (Loaded, [EditProblem]) {
    let l = try load(rec, path)
    guard rec.manifest.isComplete else { throw Failure(.sourceIncomplete, "the recording is not complete") }
    let all = problems(l.project, rec, ignored: l.ignored)
    let bad = blocking(all)
    if !bad.isEmpty { throw Failure(.invalidProject, "the edit project is not valid", problems: bad) }
    return (l, all)
  }

  private func write(_ data: Data, to url: URL) throws {
    do { try data.write(to: url, options: .atomic) } catch { throw Failure(.writeFailed, "could not write \(url.lastPathComponent)") }
  }

  /// A project may be created, or replaced only when what is there is already an edit project.
  private func checkProjectDestination(_ url: URL) throws {
    if isInsideRecording(url) { throw Failure(.insideRecording, "nothing is written inside a .rec folder") }
    let parent = url.deletingLastPathComponent().path
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: parent, isDirectory: &isDir), isDir.boolValue else {
      throw Failure(.notFound, "the destination folder does not exist")
    }
    guard FileManager.default.fileExists(atPath: url.path) else { return }
    let data = try read(url, limit: Self.maxDocumentBytes)
    if (try? EditProjectCodec.decode(data)) == nil {
      throw Failure(.wrongFileType, "\(url.lastPathComponent) exists and is not an edit project")
    }
  }

  private func save(_ p: EditProject, to url: URL) throws {
    try checkProjectDestination(url)
    try write(try EditProjectCodec.encode(p), to: url)
  }

  private func object(_ p: EditProject) throws -> Any {
    try JSONSerialization.jsonObject(with: try EditProjectCodec.encode(p))
  }

  // MARK: - operations

  public func inspect(recording path: String) throws -> [String: Any] {
    let rec = try recording(path)
    let m = rec.manifest
    var out: [String: Any] = [
      "recording": rec.folder.path, "recordingId": m.recordingId, "complete": m.isComplete, "state": m.state.rawValue,
      "createdAt": m.createdAt, "durationSec": m.durationSec,
      "tracks": m.tracks.map { t -> [String: Any] in
        var o: [String: Any] = ["id": t.id, "kind": t.kind.rawValue, "file": t.file]
        if let v = t.width { o["width"] = v }
        if let v = t.height { o["height"] = v }
        if let v = t.fpsNominal { o["fpsNominal"] = v }
        if t.kind == .video { o["cursorInVideo"] = t.cursorInVideo ?? true }
        return o
      },
    ]
    do {
      if let path = try pointerPath(rec) {
        out["pointer"] = [
          "sampleCount": path.sampleCount, "visibleSampleCount": path.visibleSampleCount, "clickCount": path.clicks.count,
          "clicks": path.clicks.prefix(Self.maxListedClicks).map { ["t": $0.t, "x": $0.x, "y": $0.y] },
        ] as [String: Any]
      } else {
        out["pointer"] = NSNull()
      }
    } catch let f as Failure {
      out["pointer"] = NSNull()
      out["pointerError"] = f.code.rawValue
    }
    let project = defaultProjectPath(rec)
    out["defaultProject"] = project
    out["projectExists"] = FileManager.default.fileExists(atPath: project)
    return out
  }

  public func initProject(recording path: String, project: String? = nil, overwrite: Bool = false) throws -> [String: Any] {
    let rec = try recording(path)
    let url = try projectURL(rec, project)
    if !overwrite && FileManager.default.fileExists(atPath: url.path) {
      throw Failure(.destinationExists, "\(url.lastPathComponent) already exists")
    }
    let p = try freshProject(rec, at: url)
    try save(p, to: url)
    return ["project": url.path, "edit": try object(p)]
  }

  public func getProject(recording path: String, project: String? = nil) throws -> [String: Any] {
    let l = try load(try recording(path), project)
    return ["project": l.url.path, "exists": l.exists, "edit": try object(l.project)]
  }

  /// Validates `data` as the whole project of the recording and writes it only when nothing blocks.
  public func setProject(recording path: String, project: String? = nil, data: Data) throws -> [String: Any] {
    guard data.count <= Self.maxDocumentBytes else { throw Failure(.tooLarge, "the project is too large") }
    let rec = try recording(path)
    let url = try projectURL(rec, project)
    let p = try decodeProject(data)
    try checkRecordingPath(p, rec, projectAt: url)
    try checkBackgroundImage(p, projectAt: url)
    let all = problems(p, rec, ignored: try ignoredKeys(data, p))
    let bad = blocking(all)
    if !bad.isEmpty { throw Failure(.invalidProject, "nothing was written", problems: bad) }
    try save(p, to: url)
    return ["project": url.path, "warnings": all.map(problemJSON)]
  }

  public func validate(recording path: String, project: String? = nil) throws -> [String: Any] {
    let rec = try recording(path)
    let l = try load(rec, project)
    let all = problems(l.project, rec, ignored: l.ignored)
    let bad = blocking(all)
    if !bad.isEmpty { throw Failure(.invalidProject, "the edit project is not valid", problems: all) }
    return [
      "project": l.url.path, "exists": l.exists, "valid": true, "warnings": all.map(problemJSON),
      "outputDurationSec": l.project.resolvedDuration(sourceDuration: rec.manifest.durationSec),
    ]
  }

  /// Replaces the automatic zoom regions with new ones from the clicks. Manual regions stay. With no usable click the
  /// project is left as it is.
  public func autozoom(recording path: String, project: String? = nil, scale: Double? = nil) throws -> [String: Any] {
    let rec = try recording(path)
    var options = AutoZoomOptions()
    if let scale {
      guard scale.isFinite, scale >= 1, scale <= 16 else { throw Failure(.badArgument, "scale must be 1...16") }
      options.scale = scale
    }
    let l = try load(rec, project)
    let pointer = try pointerPath(rec)
    let regions = AutoZoom.regions(clicks: pointer?.clicks ?? [], duration: rec.manifest.durationSec, options: options)
    guard !regions.isEmpty else {
      return ["project": l.url.path, "written": false, "added": 0, "reason": pointer == nil ? "noPointerTrack" : "noUsableClicks"]
    }
    var session = EditSession(project: l.project)
    let drawsCursor = rec.manifest.tracks.first { $0.kind == .video }?.cursorInVideo == false
    do { try session.apply(AutoZoom.replaceAutoCommands(in: l.project, with: regions, polishCursor: drawsCursor)) } catch {
      throw Failure(.invalidProject, "the zoom regions could not be applied")
    }
    try save(session.project, to: l.url)
    let zooms = session.project.zoomRegions
    return [
      "project": l.url.path, "written": true, "added": zooms.filter { $0.source == "auto" }.count,
      "zoomRegions": zooms.map { ["id": $0.id, "start": $0.start, "end": $0.end, "scale": $0.scale, "cx": $0.cx, "cy": $0.cy, "source": $0.source, "follow": $0.follow] as [String: Any] },
    ]
  }

  /// PNG of the frame the export would write at output time `at`, scaled to fit `maxDimension` (nil: canvas size).
  public func framePNG(recording path: String, project: String? = nil, at: Double, maxDimension: Int? = nil) async throws
    -> (png: Data, info: [String: Any])
  {
    guard at.isFinite, at >= 0 else { throw Failure(.badArgument, "at must be a time in seconds, 0 or more") }
    if let d = maxDimension, !(16...7680).contains(d) { throw Failure(.badArgument, "maxDimension must be 16...7680") }
    let rec = try recording(path)
    let (l, _) = try renderable(rec, project)
    let plan = try await RenderPlan.build(recFolder: rec.folder, project: l.project,
                                          projectFolder: l.url.deletingLastPathComponent())
    let renderer = PreviewRenderer(plan: plan, maxDimension: maxDimension ?? Int(max(plan.canvas.width, plan.canvas.height)))
    let image: CGImage
    do { image = try await renderer.image(atOutputTime: at) } catch { throw Failure(.sourceUnreadable, "no frame could be rendered") }
    let data = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil) else { throw Failure(.internalError, "no PNG encoder") }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { throw Failure(.internalError, "PNG encoding failed") }
    let t = min(at, renderer.durationSec)
    return (data as Data, ["at": t, "durationSec": renderer.durationSec, "width": image.width, "height": image.height])
  }

  public func frame(recording path: String, project: String? = nil, at: Double, out: String, maxDimension: Int? = nil)
    async throws -> [String: Any]
  {
    let url = try outputURL(out, extensions: ["png"])
    if FileManager.default.fileExists(atPath: url.path) { try checkExisting(url, magic: [0x89, 0x50, 0x4E, 0x47], at: 0) }
    var (png, info) = try await framePNG(recording: path, project: project, at: at, maxDimension: maxDimension)
    try write(png, to: url)
    info["out"] = url.path
    return info
  }

  public func export(recording path: String, project: String? = nil, out: String, overwrite: Bool = false)
    async throws -> [String: Any]
  {
    let url = try outputURL(out, extensions: ["mp4", "mov"])
    let exists = FileManager.default.fileExists(atPath: url.path)
    if exists {
      guard overwrite else { throw Failure(.destinationExists, "\(url.lastPathComponent) already exists") }
      try checkExisting(url, magic: Array("ftyp".utf8), at: 4)
    }
    let rec = try recording(path)
    let (l, warnings) = try renderable(rec, project)
    let container: ExportContainer = url.pathExtension.lowercased() == "mov" ? .mov : .mp4
    // Replacing goes through a sibling file, so a failed export keeps the old one.
    let target = exists
      ? url.deletingLastPathComponent().appendingPathComponent(".new-\(UUID().uuidString.prefix(8)).\(url.pathExtension)")
      : url
    try await Exporter.export(recFolder: rec.folder, project: l.project, settings: ExportSettings(destination: target, container: container),
                              projectFolder: l.url.deletingLastPathComponent())
    if target != url, rename(target.path, url.path) != 0 {
      try? FileManager.default.removeItem(at: target)
      throw Failure(.writeFailed, "could not replace \(url.lastPathComponent)")
    }
    let bytes = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? Int) ?? 0
    return [
      "out": url.path, "bytes": bytes, "durationSec": l.project.resolvedDuration(sourceDuration: rec.manifest.durationSec),
      "warnings": warnings.map(problemJSON),
    ]
  }

  private func outputURL(_ path: String, extensions: Set<String>) throws -> URL {
    let url = try paths.resolve(path)
    guard extensions.contains(url.pathExtension.lowercased()) else {
      throw Failure(.wrongFileType, "the output must end in .\(extensions.sorted().joined(separator: " or ."))")
    }
    if isInsideRecording(url) { throw Failure(.insideRecording, "nothing is written inside a .rec folder") }
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: url.deletingLastPathComponent().path, isDirectory: &isDir), isDir.boolValue else {
      throw Failure(.notFound, "the destination folder does not exist")
    }
    return url
  }

  /// An existing destination is replaced only when its content is of the expected type.
  private func checkExisting(_ url: URL, magic: [UInt8], at offset: Int) throws {
    let attrs = try? FileManager.default.attributesOfItem(atPath: url.path)
    var head: [UInt8] = []
    if attrs?[.type] as? FileAttributeType == .typeRegular, let h = try? FileHandle(forReadingFrom: url) {
      head = [UInt8]((try? h.read(upToCount: offset + magic.count)) ?? Data())
      try? h.close()
    }
    guard head.count == offset + magic.count, Array(head[offset...]) == magic else {
      throw Failure(.wrongFileType, "\(url.lastPathComponent) exists and is not a file of this type")
    }
  }
}
