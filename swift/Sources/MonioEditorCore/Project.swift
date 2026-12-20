// The edit project (`edit.json`, schema `monio.edit` v1): a decision list over ONE recording. It never contains media.
// Design reference: Xross XrossRecordCore/RenderSettings.swift (render-time-only edits); versioning and tolerant decode follow
// MonioRecordManifest.
import Foundation
import MonioRecordManifest

public enum EditProjectError: Error, Equatable {
  case notAnEditProject
  case unsupportedVersion(Int)
  case invalid([EditProblem])
}

public struct EditProject: Codable, Equatable, Sendable {
  public static let schemaName = "monio.edit"
  public static let currentVersion = 1

  public var schema: String
  public var version: Int
  public var recordingId: String
  /// Relative path of the `.rec` folder from the folder that holds `edit.json`. Never absolute, never `..`.
  public var recordingPath: String
  public var ops: [EditOp]
  public var render: RenderSettings

  public init(recordingId: String, recordingPath: String, ops: [EditOp] = [], render: RenderSettings = RenderSettings()) {
    schema = Self.schemaName; version = Self.currentVersion
    self.recordingId = recordingId; self.recordingPath = recordingPath; self.ops = ops; self.render = render
  }

  enum CodingKeys: String, CodingKey { case schema, version, recordingId, recordingPath, ops, render }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    schema = try c.decodeIfPresent(String.self, forKey: .schema) ?? ""
    version = try c.decodeIfPresent(Int.self, forKey: .version) ?? 0
    recordingId = try c.decodeIfPresent(String.self, forKey: .recordingId) ?? ""
    recordingPath = try c.decodeIfPresent(String.self, forKey: .recordingPath) ?? ""
    ops = try c.decodeIfPresent([EditOp].self, forKey: .ops) ?? []
    render = try c.decodeIfPresent(RenderSettings.self, forKey: .render) ?? RenderSettings()
  }

  // MARK: queries used by the renderer

  public var crop: NormRect? { ops.compactMap { if case .crop(let r) = $0 { return r } else { return nil } }.last }
  public var zoomKeyframes: [ZoomKeyframe] { ops.flatMap { if case .zoomPan(let k) = $0 { return k } else { return [] } } }
  /// The last cursor op wins (like crop).
  public var cursorLook: CursorLook? { ops.compactMap { if case .cursor(let l) = $0 { return l } else { return nil } }.last }
  /// All zoom regions, sorted by `start` (ties keep op order).
  public var zoomRegions: [ZoomRegion] {
    ops.enumerated().compactMap { (i, op) -> (Int, ZoomRegion)? in
      if case .zoomRegion(let r) = op { return (i, r) } else { return nil }
    }.sorted { $0.1.start != $1.1.start ? $0.1.start < $1.1.start : $0.0 < $1.0 }.map(\.1)
  }
  public var annotations: [Annotation] { ops.compactMap { if case .annotation(let a) = $0 { return a } else { return nil } } }
  /// Last audio op per track wins.
  public var audioSettings: [String: (gain: Double, muted: Bool)] {
    var out: [String: (gain: Double, muted: Bool)] = [:]
    for op in ops { if case .audio(let t, let g, let m) = op { out[t] = (g, m) } }
    return out
  }

  // MARK: time mapping (pure)

  public func resolve(sourceDuration: Double) -> ResolvedTimeline { ResolvedTimeline(ops: ops, sourceDuration: sourceDuration) }
  public func resolvedDuration(sourceDuration: Double) -> Double { resolve(sourceDuration: sourceDuration).duration }
  public func sourceTime(forOutputTime t: Double, sourceDuration: Double) -> Double { resolve(sourceDuration: sourceDuration).sourceTime(forOutputTime: t) }
  public func outputTime(forSourceTime s: Double, sourceDuration: Double) -> Double { resolve(sourceDuration: sourceDuration).outputTime(forSourceTime: s) }
}

public enum EditProjectCodec {
  public static func encode(_ p: EditProject) throws -> Data {
    let e = JSONEncoder()
    e.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try e.encode(p)
  }

  /// Tolerant: unknown keys are ignored, unknown op kinds are kept. Refuses other documents and a higher version.
  public static func decode(_ data: Data) throws -> EditProject {
    let p: EditProject
    do { p = try JSONDecoder().decode(EditProject.self, from: data) } catch { throw EditProjectError.notAnEditProject }
    guard p.schema == EditProject.schemaName else { throw EditProjectError.notAnEditProject }
    guard p.version <= EditProject.currentVersion else { throw EditProjectError.unsupportedVersion(p.version) }
    return p
  }

  public static func save(_ p: EditProject, to url: URL) throws {
    let data = try encode(p)
    try data.write(to: url, options: .atomic)
  }

  public static func load(from url: URL) throws -> EditProject { try decode(Data(contentsOf: url)) }
}
