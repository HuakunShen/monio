// MonioRecordManifest: manifest.json schema v1 for a Monio recording (design 05, section 2.7).
// Pure Codable, Foundation only (no AVFoundation). Key names and validation codes match the Rust crate
// `monio-record-manifest`; both sides test against native/record-manifest/shared-fixtures/.
// Rules: ns values are decimal strings; additive fields never bump `version`; decoders ignore unknown keys,
// default missing optional keys, keep unknown enum strings verbatim (written back unchanged); a document whose
// schema is not `monio.recording` or whose major version is higher is refused.
import Foundation

public enum ManifestError: Error, Equatable {
  case unsupportedManifestVersion(Int)
  case notAManifest
}

/// Compatibility helper for callers that think in terms of one enum. The wire format is `complete` and
/// `recovered` (design 2.7); `RecordManifest.completeness` derives this value from them.
public enum Completeness: String, Equatable, Sendable {
  case complete, recoveredPartial, other
}

/// Recording lifecycle state. An unknown wire value is kept verbatim in `.other(raw)`.
public enum RecordState: Equatable, Sendable, Codable {
  case idle, starting, recording, paused, finalizing, done, failed
  case other(String)

  public init(rawValue: String) {
    switch rawValue {
    case "idle": self = .idle
    case "starting": self = .starting
    case "recording": self = .recording
    case "paused": self = .paused
    case "finalizing": self = .finalizing
    case "done": self = .done
    case "failed": self = .failed
    default: self = .other(rawValue)
    }
  }
  public var rawValue: String {
    switch self {
    case .idle: return "idle"
    case .starting: return "starting"
    case .recording: return "recording"
    case .paused: return "paused"
    case .finalizing: return "finalizing"
    case .done: return "done"
    case .failed: return "failed"
    case .other(let raw): return raw
    }
  }
  public init(from decoder: Decoder) throws {
    self.init(rawValue: try decoder.singleValueContainer().decode(String.self))
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    try c.encode(rawValue)
  }
}

/// Track kind. `video`, `audio`, `pointer`, or an unknown value kept verbatim in `.other(raw)`. A missing kind is `.other("")`.
public enum TrackKind: Equatable, Sendable, Codable {
  case video, audio, pointer, annotation
  case other(String)

  public init(rawValue: String) {
    switch rawValue {
    case "video": self = .video
    case "audio": self = .audio
    case "pointer": self = .pointer
    case "annotation": self = .annotation
    default: self = .other(rawValue)
    }
  }
  public var rawValue: String {
    switch self {
    case .video: return "video"
    case .audio: return "audio"
    case .pointer: return "pointer"
    case .annotation: return "annotation"
    case .other(let raw): return raw
    }
  }
  public init(from decoder: Decoder) throws {
    self.init(rawValue: try decoder.singleValueContainer().decode(String.self))
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    try c.encode(rawValue)
  }
}

/// Arbitrary JSON, used for `source` and `extensions` so nested values survive a round trip.
public enum JSONValue: Equatable, Sendable, Codable {
  case null
  case bool(Bool)
  case number(Double)
  case string(String)
  case array([JSONValue])
  case object([String: JSONValue])

  public init(from decoder: Decoder) throws {
    let c = try decoder.singleValueContainer()
    if c.decodeNil() { self = .null; return }
    if let b = try? c.decode(Bool.self) { self = .bool(b); return }
    if let n = try? c.decode(Double.self) { self = .number(n); return }
    if let s = try? c.decode(String.self) { self = .string(s); return }
    if let a = try? c.decode([JSONValue].self) { self = .array(a); return }
    if let o = try? c.decode([String: JSONValue].self) { self = .object(o); return }
    throw DecodingError.dataCorruptedError(in: c, debugDescription: "unsupported JSON value")
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    switch self {
    case .null: try c.encodeNil()
    case .bool(let b): try c.encode(b)
    case .number(let n): try c.encode(n)
    case .string(let s): try c.encode(s)
    case .array(let a): try c.encode(a)
    case .object(let o): try c.encode(o)
    }
  }
}

public struct ManifestClock: Codable, Equatable, Sendable {
  public var base: String
  public var hostEpoch: String?
  public var t0HostNs: String?
  public var helperOffsetNs: String?
  public init(base: String = "hostMonotonicNs", hostEpoch: String? = nil, t0HostNs: String? = nil, helperOffsetNs: String? = nil) {
    self.base = base; self.hostEpoch = hostEpoch; self.t0HostNs = t0HostNs; self.helperOffsetNs = helperOffsetNs
  }
  enum CodingKeys: String, CodingKey { case base, hostEpoch, t0HostNs, helperOffsetNs }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    base = try c.decodeIfPresent(String.self, forKey: .base) ?? "hostMonotonicNs"
    hostEpoch = try c.decodeIfPresent(String.self, forKey: .hostEpoch)
    t0HostNs = try c.decodeIfPresent(String.self, forKey: .t0HostNs)
    helperOffsetNs = try c.decodeIfPresent(String.self, forKey: .helperOffsetNs)
  }
}

/// A span of media time that was recorded (segments are separated by pauses; the cut is the segment boundary).
public struct ManifestSegment: Codable, Equatable, Sendable {
  public var mediaStartSec: Double
  public var mediaEndSec: Double
  public var hostStartNs: String?
  public var hostEndNs: String?
  public init(mediaStartSec: Double, mediaEndSec: Double, hostStartNs: String? = nil, hostEndNs: String? = nil) {
    self.mediaStartSec = mediaStartSec; self.mediaEndSec = mediaEndSec; self.hostStartNs = hostStartNs; self.hostEndNs = hostEndNs
  }
  enum CodingKeys: String, CodingKey { case mediaStartSec, mediaEndSec, hostStartNs, hostEndNs }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    mediaStartSec = try c.decodeIfPresent(Double.self, forKey: .mediaStartSec) ?? 0
    mediaEndSec = try c.decodeIfPresent(Double.self, forKey: .mediaEndSec) ?? 0
    hostStartNs = try c.decodeIfPresent(String.self, forKey: .hostStartNs)
    hostEndNs = try c.decodeIfPresent(String.self, forKey: .hostEndNs)
  }
}

/// A pause, as the recording clock saw it. Not part of the v1 wire format (design 2.7 carries the cut in
/// `segments`); kept only so existing recorder code compiles. `RecordManifest` does not store or write it.
public struct PauseInterval: Equatable, Sendable {
  public var atMediaSec: Double
  public var hostStartNs: String?
  public var hostEndNs: String?
  public init(atMediaSec: Double, hostStartNs: String? = nil, hostEndNs: String? = nil) {
    self.atMediaSec = atMediaSec; self.hostStartNs = hostStartNs; self.hostEndNs = hostEndNs
  }
}

public struct ManifestTrack: Codable, Equatable, Sendable {
  public var id: String
  public var kind: TrackKind
  public var file: String
  public var trackIndex: Int?
  public var codec: String?
  public var width: Int?
  public var height: Int?
  public var fpsNominal: Double?
  public var framesWritten: Int?
  public var framesDropped: Int?
  public var sampleRate: Int?
  public var channels: Int?
  public var chunksDropped: Int?
  public var firstHostNs: String?
  public var lastHostNs: String?
  public var lastHostFrame: Int64?
  public var driftPpm: Double?
  public var driftCorrectedFrames: Int?
  public var driftCorrectionApplied: Bool?
  public var sampleCount: Int?
  public var coordinateSpace: String?
  public var includeClicks: Bool?
  public var includeKeys: Bool?
  public var annotationCompositing: String?
  /// Free-form source description (`{"type":"window","app":"Safari"}`); never a window title.
  public var source: JSONValue?
  /// Whether the cursor is burned into the video pixels. Missing means treated as `true`.
  public var cursorInVideo: Bool?

  public init(id: String, kind: TrackKind, file: String, trackIndex: Int? = nil, codec: String? = nil, width: Int? = nil,
              height: Int? = nil, fpsNominal: Double? = nil, framesWritten: Int? = nil, framesDropped: Int? = nil,
              sampleRate: Int? = nil, channels: Int? = nil, chunksDropped: Int? = nil, firstHostNs: String? = nil,
              lastHostNs: String? = nil, lastHostFrame: Int64? = nil, driftPpm: Double? = nil, source: JSONValue? = nil,
              driftCorrectedFrames: Int? = nil, driftCorrectionApplied: Bool? = nil, sampleCount: Int? = nil,
              coordinateSpace: String? = nil, includeClicks: Bool? = nil, includeKeys: Bool? = nil,
              annotationCompositing: String? = nil, cursorInVideo: Bool? = nil) {
    self.id = id; self.kind = kind; self.file = file; self.trackIndex = trackIndex; self.codec = codec
    self.width = width; self.height = height; self.fpsNominal = fpsNominal; self.framesWritten = framesWritten
    self.framesDropped = framesDropped; self.sampleRate = sampleRate; self.channels = channels
    self.chunksDropped = chunksDropped; self.firstHostNs = firstHostNs; self.lastHostNs = lastHostNs
    self.lastHostFrame = lastHostFrame; self.driftPpm = driftPpm; self.source = source
    self.driftCorrectedFrames = driftCorrectedFrames; self.driftCorrectionApplied = driftCorrectionApplied
    self.sampleCount = sampleCount; self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks; self.includeKeys = includeKeys
    self.annotationCompositing = annotationCompositing; self.cursorInVideo = cursorInVideo
  }
  enum CodingKeys: String, CodingKey {
    case id, kind, file, trackIndex, codec, width, height, fpsNominal, framesWritten, framesDropped
    case sampleRate, channels, chunksDropped, firstHostNs, lastHostNs, lastHostFrame, driftPpm, source
    case driftCorrectedFrames, driftCorrectionApplied, sampleCount, coordinateSpace, includeClicks, includeKeys
    case annotationCompositing, cursorInVideo
  }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
    kind = try c.decodeIfPresent(TrackKind.self, forKey: .kind) ?? .other("")
    file = try c.decodeIfPresent(String.self, forKey: .file) ?? ""
    trackIndex = try c.decodeIfPresent(Int.self, forKey: .trackIndex)
    codec = try c.decodeIfPresent(String.self, forKey: .codec)
    width = try c.decodeIfPresent(Int.self, forKey: .width)
    height = try c.decodeIfPresent(Int.self, forKey: .height)
    fpsNominal = try c.decodeIfPresent(Double.self, forKey: .fpsNominal)
    framesWritten = try c.decodeIfPresent(Int.self, forKey: .framesWritten)
    framesDropped = try c.decodeIfPresent(Int.self, forKey: .framesDropped)
    sampleRate = try c.decodeIfPresent(Int.self, forKey: .sampleRate)
    channels = try c.decodeIfPresent(Int.self, forKey: .channels)
    chunksDropped = try c.decodeIfPresent(Int.self, forKey: .chunksDropped)
    firstHostNs = try c.decodeIfPresent(String.self, forKey: .firstHostNs)
    lastHostNs = try c.decodeIfPresent(String.self, forKey: .lastHostNs)
    lastHostFrame = try c.decodeIfPresent(Int64.self, forKey: .lastHostFrame)
    driftPpm = try c.decodeIfPresent(Double.self, forKey: .driftPpm)
    driftCorrectedFrames = try c.decodeIfPresent(Int.self, forKey: .driftCorrectedFrames)
    driftCorrectionApplied = try c.decodeIfPresent(Bool.self, forKey: .driftCorrectionApplied)
    sampleCount = try c.decodeIfPresent(Int.self, forKey: .sampleCount)
    coordinateSpace = try c.decodeIfPresent(String.self, forKey: .coordinateSpace)
    includeClicks = try c.decodeIfPresent(Bool.self, forKey: .includeClicks)
    includeKeys = try c.decodeIfPresent(Bool.self, forKey: .includeKeys)
    annotationCompositing = try c.decodeIfPresent(String.self, forKey: .annotationCompositing)
    cursorInVideo = try c.decodeIfPresent(Bool.self, forKey: .cursorInVideo)
    source = try? c.decodeIfPresent(JSONValue.self, forKey: .source)
  }
}

public struct ManifestLimits: Codable, Equatable, Sendable {
  public var maxDurationSec: Int64?
  public var maxBytes: Int64?
  public init(maxDurationSec: Int64? = nil, maxBytes: Int64? = nil) { self.maxDurationSec = maxDurationSec; self.maxBytes = maxBytes }
  enum CodingKeys: String, CodingKey { case maxDurationSec, maxBytes }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    maxDurationSec = try c.decodeIfPresent(Int64.self, forKey: .maxDurationSec)
    maxBytes = try c.decodeIfPresent(Int64.self, forKey: .maxBytes)
  }
}

public struct ManifestProducer: Codable, Equatable, Sendable {
  public var monio: String?
  public var helper: String?
  public var os: String?
  public init(monio: String? = nil, helper: String? = nil, os: String? = nil) { self.monio = monio; self.helper = helper; self.os = os }
  enum CodingKeys: String, CodingKey { case monio, helper, os }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    monio = try c.decodeIfPresent(String.self, forKey: .monio)
    helper = try c.decodeIfPresent(String.self, forKey: .helper)
    os = try c.decodeIfPresent(String.self, forKey: .os)
  }
}

/// One validation finding: a stable `code` (shared with the Rust crate) and a human message.
public struct ManifestProblem: Equatable, Sendable {
  public let code: String
  public let message: String
}

public struct RecordManifest: Codable, Equatable, Sendable {
  public static let schemaName = "monio.recording"
  public static let currentVersion = 1

  public var schema: String
  public var version: Int
  public var recordingId: String
  /// True only for a finalized `.rec`.
  public var complete: Bool
  /// True only for an adopted `.partial`. Both false is a manifest still being written; never read as complete.
  public var recovered: Bool
  public var state: RecordState
  public var reason: String?
  public var createdAt: String
  public var clock: ManifestClock?
  public var durationSec: Double
  public var pausedSec: Double
  public var segments: [ManifestSegment]
  public var tracks: [ManifestTrack]
  public var limits: ManifestLimits?
  public var producer: ManifestProducer?
  public var driftWarning: Bool
  public var nonMonotonic: Int
  public var releasedAt: String?
  public var extensions: [String: JSONValue]

  public init(recordingId: String, complete: Bool = false, recovered: Bool = false, state: RecordState = .idle,
              reason: String? = nil, createdAt: String = "", clock: ManifestClock? = nil, durationSec: Double = 0,
              pausedSec: Double = 0, segments: [ManifestSegment] = [], tracks: [ManifestTrack] = [],
              nonMonotonic: Int = 0, driftWarning: Bool = false, limits: ManifestLimits? = nil,
              producer: ManifestProducer? = nil, releasedAt: String? = nil, extensions: [String: JSONValue] = [:]) {
    self.schema = Self.schemaName; self.version = Self.currentVersion
    self.recordingId = recordingId; self.complete = complete; self.recovered = recovered; self.state = state
    self.reason = reason; self.createdAt = createdAt; self.clock = clock; self.durationSec = durationSec
    self.pausedSec = pausedSec; self.segments = segments; self.tracks = tracks; self.nonMonotonic = nonMonotonic
    self.driftWarning = driftWarning; self.limits = limits; self.producer = producer
    self.releasedAt = releasedAt; self.extensions = extensions
  }

  /// Compatibility initializer for the recorder (`completeness` maps to `complete` / `recovered`).
  /// `pauses` and `droppedFrames` are accepted and not written: segments carry the cuts and per-track
  /// `framesDropped` / `chunksDropped` carry the drop counts (design 2.4, 2.7).
  public init(recordingId: String, completeness: Completeness, state: RecordState = .idle, reason: String? = nil,
              createdAt: String? = nil, clock: ManifestClock? = nil, durationSec: Double = 0, pausedSec: Double = 0,
              segments: [ManifestSegment] = [], pauses: [PauseInterval] = [], tracks: [ManifestTrack] = [],
              droppedFrames: Int = 0, nonMonotonic: Int = 0, driftWarning: Bool = false, limits: ManifestLimits? = nil,
              producer: ManifestProducer? = nil, releasedAt: String? = nil, extensions: [String: JSONValue] = [:]) {
    self.init(recordingId: recordingId, complete: completeness == .complete,
              recovered: completeness == .recoveredPartial, state: state, reason: reason, createdAt: createdAt ?? "",
              clock: clock, durationSec: durationSec, pausedSec: pausedSec, segments: segments, tracks: tracks,
              nonMonotonic: nonMonotonic, driftWarning: driftWarning, limits: limits, producer: producer,
              releasedAt: releasedAt, extensions: extensions)
    _ = (pauses, droppedFrames)
  }

  enum CodingKeys: String, CodingKey {
    case schema, version, recordingId, complete, recovered, state, reason, createdAt, clock, durationSec, pausedSec
    case segments, tracks, limits, producer, driftWarning, nonMonotonic, releasedAt, extensions
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    schema = try c.decodeIfPresent(String.self, forKey: .schema) ?? ""
    version = try c.decodeIfPresent(Int.self, forKey: .version) ?? Self.currentVersion
    recordingId = try c.decodeIfPresent(String.self, forKey: .recordingId) ?? ""
    complete = try c.decodeIfPresent(Bool.self, forKey: .complete) ?? false
    recovered = try c.decodeIfPresent(Bool.self, forKey: .recovered) ?? false
    state = try c.decodeIfPresent(RecordState.self, forKey: .state) ?? .idle
    reason = try c.decodeIfPresent(String.self, forKey: .reason)
    createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt) ?? ""
    clock = try c.decodeIfPresent(ManifestClock.self, forKey: .clock)
    durationSec = try c.decodeIfPresent(Double.self, forKey: .durationSec) ?? 0
    pausedSec = try c.decodeIfPresent(Double.self, forKey: .pausedSec) ?? 0
    segments = try c.decodeIfPresent([ManifestSegment].self, forKey: .segments) ?? []
    tracks = try c.decodeIfPresent([ManifestTrack].self, forKey: .tracks) ?? []
    limits = try c.decodeIfPresent(ManifestLimits.self, forKey: .limits)
    producer = try c.decodeIfPresent(ManifestProducer.self, forKey: .producer)
    driftWarning = try c.decodeIfPresent(Bool.self, forKey: .driftWarning) ?? false
    nonMonotonic = try c.decodeIfPresent(Int.self, forKey: .nonMonotonic) ?? 0
    releasedAt = try c.decodeIfPresent(String.self, forKey: .releasedAt)
    extensions = (try? c.decodeIfPresent([String: JSONValue].self, forKey: .extensions)) ?? [:]
  }

  /// Derived from `complete` / `recovered`. A manifest that is neither reads as `.recoveredPartial`: never complete.
  public var completeness: Completeness {
    if complete { return .complete }
    return .recoveredPartial
  }
  public var isComplete: Bool { complete }

  /// Derived view for recorder code, not stored: each gap between consecutive segments is one pause
  /// (the cut sits at the end of the earlier segment). Host times of the gap edges are approximate.
  public var pauses: [PauseInterval] {
    guard segments.count > 1 else { return [] }
    return (0..<(segments.count - 1)).map { i in
      PauseInterval(atMediaSec: segments[i].mediaEndSec, hostStartNs: segments[i].hostEndNs,
                    hostEndNs: segments[i + 1].hostStartNs)
    }
  }

  /// Derived view, not stored: the video track's dropped-frame counter (design 2.4, per-track `framesDropped`).
  public var droppedFrames: Int {
    tracks.filter { $0.kind == .video }.reduce(0) { $0 + ($1.framesDropped ?? 0) }
  }

  /// Validation findings with stable codes (same codes and rules as the Rust crate's `Manifest::problems`).
  public func problems() -> [ManifestProblem] {
    var p: [ManifestProblem] = []
    func add(_ code: String, _ message: String) { p.append(ManifestProblem(code: code, message: message)) }
    if schema != Self.schemaName { add("schema_mismatch", "schema must be \(Self.schemaName), got \(schema)") }
    if version == 0 || version > Self.currentVersion { add("version_unsupported", "version \(version) unsupported") }
    if recordingId.isEmpty {
      add("recording_id_empty", "recordingId is empty")
    } else if !recordingId.allSatisfy({ ($0.isASCII && ($0.isLetter || $0.isNumber)) || $0 == "-" || $0 == "_" }) {
      add("recording_id_invalid", "recordingId has characters outside [A-Za-z0-9_-]")
    }
    if createdAt.isEmpty { add("created_at_empty", "createdAt is empty") }
    if !durationSec.isFinite || durationSec < 0 { add("duration_invalid", "durationSec must be finite and >= 0") }
    if !pausedSec.isFinite || pausedSec < 0 { add("paused_invalid", "pausedSec must be finite and >= 0") }
    if case .other(let raw) = state { add("state_unknown", "unknown state \"\(raw)\"") }
    if complete && recovered { add("complete_and_recovered", "complete and recovered cannot both be true") }
    if complete && state != .done { add("complete_state_not_done", "complete is true but state is not done") }
    for (i, s) in segments.enumerated() {
      if !(s.mediaStartSec.isFinite && s.mediaEndSec.isFinite) || s.mediaEndSec < s.mediaStartSec {
        add("segment_range", "segments[\(i)] has end before start")
      }
      for (k, v) in [("hostStartNs", s.hostStartNs), ("hostEndNs", s.hostEndNs)] {
        if let v, !v.isEmpty, !Self.isNs(v) { add("segment_ns_invalid", "segments[\(i)].\(k) is not a decimal string") }
      }
    }
    var seen = Set<String>()
    for (i, t) in tracks.enumerated() {
      if t.id.isEmpty {
        add("track_id_empty", "tracks[\(i)].id is empty")
      } else if !seen.insert(t.id).inserted {
        add("track_id_duplicate", "tracks[\(i)].id \"\(t.id)\" is duplicated")
      }
      if case .other(let raw) = t.kind { add("track_kind_unknown", "tracks[\(i)].kind \"\(raw)\" unknown") }
      if t.file.isEmpty || t.file.contains("/") || t.file.contains("\\") || t.file.contains("..") {
        add("track_file_invalid", "tracks[\(i)].file must be a plain file name")
      }
      for (k, v) in [("firstHostNs", t.firstHostNs), ("lastHostNs", t.lastHostNs)] {
        if let v, !Self.isNs(v) { add("track_ns_invalid", "tracks[\(i)].\(k) is not a decimal string") }
      }
    }
    if let c = clock {
      for (k, v) in [("t0HostNs", c.t0HostNs), ("helperOffsetNs", c.helperOffsetNs)] {
        if let v, !v.isEmpty, !Self.isNs(v) { add("clock_ns_invalid", "clock.\(k) is not a decimal string") }
      }
    }
    return p
  }

  /// Sorted problem codes (what the shared `.expect.json` files list).
  public var problemCodes: [String] { problems().map(\.code).sorted() }

  /// Decimal integer string, optional leading '-'.
  static func isNs(_ s: String) -> Bool {
    let d = s.hasPrefix("-") ? String(s.dropFirst()) : s
    return !d.isEmpty && d.allSatisfy { ("0"..."9").contains($0) }
  }
}

public enum ManifestCodec {
  public static func encode(_ manifest: RecordManifest) throws -> Data {
    let e = JSONEncoder()
    e.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try e.encode(manifest)
  }

  /// Tolerant decode. Refuses anything that is not a `monio.recording` document, and a higher major version.
  /// Order matches the Rust decoder: shape, then schema, then version.
  public static func decode(_ data: Data) throws -> RecordManifest {
    let m: RecordManifest
    do { m = try JSONDecoder().decode(RecordManifest.self, from: data) } catch { throw ManifestError.notAManifest }
    guard m.schema == RecordManifest.schemaName else { throw ManifestError.notAManifest }
    guard m.version <= RecordManifest.currentVersion else { throw ManifestError.unsupportedManifestVersion(m.version) }
    return m
  }
}

/// Pointer sample event kind. Unknown values round-trip verbatim in `.other(raw)`.
public enum PointerEventKind: Equatable, Sendable, Codable {
  case move, down, up, drag, scroll
  case other(String)

  public init(rawValue: String) {
    switch rawValue {
    case "move": self = .move
    case "down": self = .down
    case "up": self = .up
    case "drag": self = .drag
    case "scroll": self = .scroll
    default: self = .other(rawValue)
    }
  }
  public var rawValue: String {
    switch self {
    case .move: return "move"
    case .down: return "down"
    case .up: return "up"
    case .drag: return "drag"
    case .scroll: return "scroll"
    case .other(let raw): return raw
    }
  }
  public init(from decoder: Decoder) throws {
    self.init(rawValue: try decoder.singleValueContainer().decode(String.self))
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    try c.encode(rawValue)
  }
}

/// Capture target geometry at the start of a pointer track. `kind` is closed in practice
/// (`display`, `window`, `synthetic`) but kept verbatim.
public struct PointerSpace: Codable, Equatable, Sendable {
  public var kind: String
  public var widthPt: Double
  public var heightPt: Double

  public init(kind: String, widthPt: Double, heightPt: Double) {
    self.kind = kind; self.widthPt = widthPt; self.heightPt = heightPt
  }
  enum CodingKeys: String, CodingKey { case kind, widthPt, heightPt }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    kind = try c.decodeIfPresent(String.self, forKey: .kind) ?? ""
    widthPt = try c.decodeIfPresent(Double.self, forKey: .widthPt) ?? 0
    heightPt = try c.decodeIfPresent(Double.self, forKey: .heightPt) ?? 0
  }
}

/// A real click time and position inside the capture target.
public struct PointerClick: Codable, Equatable, Sendable {
  public var tNs: String
  public var x: Double
  public var y: Double
  public var button: String?

  public init(tNs: String, x: Double, y: Double, button: String? = nil) {
    self.tNs = tNs; self.x = x; self.y = y; self.button = button
  }
  enum CodingKeys: String, CodingKey { case tNs, x, y, button }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    tNs = try c.decodeIfPresent(String.self, forKey: .tNs) ?? ""
    x = try c.decodeIfPresent(Double.self, forKey: .x) ?? 0
    y = try c.decodeIfPresent(Double.self, forKey: .y) ?? 0
    button = try c.decodeIfPresent(String.self, forKey: .button)
  }
}

public struct PointerSample: Codable, Equatable, Sendable {
  /// Cursor kind vocabulary recorded at capture time; `nil` (arrow or unknown) is omitted on the wire.
  public static let cursorKinds: Set<String> = ["arrow", "iBeam", "hand", "resizeHorizontal", "resizeVertical", "other"]

  public var tNs: String
  public var x: Double
  public var y: Double
  public var event: PointerEventKind
  public var button: String?
  public var displayId: String?
  public var visible: Bool?
  public var kind: String?

  public init(tNs: String, x: Double, y: Double, event: PointerEventKind, button: String? = nil, displayId: String? = nil,
              visible: Bool? = nil, kind: String? = nil) {
    self.tNs = tNs; self.x = x; self.y = y; self.event = event; self.button = button; self.displayId = displayId
    self.visible = visible; self.kind = kind
  }
  enum CodingKeys: String, CodingKey { case tNs, x, y, event, button, displayId, visible, kind }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    tNs = try c.decodeIfPresent(String.self, forKey: .tNs) ?? ""
    x = try c.decodeIfPresent(Double.self, forKey: .x) ?? 0
    y = try c.decodeIfPresent(Double.self, forKey: .y) ?? 0
    event = try c.decodeIfPresent(PointerEventKind.self, forKey: .event) ?? .other("")
    button = try c.decodeIfPresent(String.self, forKey: .button)
    displayId = try c.decodeIfPresent(String.self, forKey: .displayId)
    visible = try c.decodeIfPresent(Bool.self, forKey: .visible)
    kind = try c.decodeIfPresent(String.self, forKey: .kind)
  }
}

public struct PointerTrackSidecar: Codable, Equatable, Sendable {
  public static let schemaName = "monio.pointer"
  public static let currentVersion = 1
  /// Normalized coordinates (0...1, origin top-left) of the captured target.
  public static let normalizedSpace = "captureNormalized"

  public var schema: String
  public var version: Int
  public var coordinateSpace: String
  public var includeClicks: Bool
  public var includeKeys: Bool
  public var samples: [PointerSample]
  public var space: PointerSpace?
  public var sampleHz: Double?
  public var clicks: [PointerClick]?

  public init(coordinateSpace: String = "", includeClicks: Bool = false, includeKeys: Bool = false, samples: [PointerSample] = [],
              space: PointerSpace? = nil, sampleHz: Double? = nil, clicks: [PointerClick]? = nil) {
    self.schema = Self.schemaName
    self.version = Self.currentVersion
    self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks
    self.includeKeys = includeKeys
    self.samples = samples
    self.space = space
    self.sampleHz = sampleHz
    self.clicks = clicks
  }

  enum CodingKeys: String, CodingKey {
    case schema, version, coordinateSpace, includeClicks, includeKeys, samples, space, sampleHz, clicks
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    schema = try c.decodeIfPresent(String.self, forKey: .schema) ?? ""
    version = try c.decodeIfPresent(Int.self, forKey: .version) ?? Self.currentVersion
    coordinateSpace = try c.decodeIfPresent(String.self, forKey: .coordinateSpace) ?? ""
    includeClicks = try c.decodeIfPresent(Bool.self, forKey: .includeClicks) ?? false
    includeKeys = try c.decodeIfPresent(Bool.self, forKey: .includeKeys) ?? false
    samples = try c.decodeIfPresent([PointerSample].self, forKey: .samples) ?? []
    space = try c.decodeIfPresent(PointerSpace.self, forKey: .space)
    sampleHz = try c.decodeIfPresent(Double.self, forKey: .sampleHz)
    clicks = try c.decodeIfPresent([PointerClick].self, forKey: .clicks)
  }

  public func problems() -> [ManifestProblem] {
    var p: [ManifestProblem] = []
    func add(_ code: String, _ message: String) { p.append(ManifestProblem(code: code, message: message)) }
    if schema != Self.schemaName { add("schema_mismatch", "schema must be \(Self.schemaName), got \(schema)") }
    if version == 0 || version > Self.currentVersion { add("version_unsupported", "version \(version) unsupported") }
    if coordinateSpace.isEmpty { add("coordinate_space_empty", "coordinateSpace is empty") }
    if let space, !(space.widthPt.isFinite && space.widthPt > 0 && space.heightPt.isFinite && space.heightPt > 0) {
      add("space_invalid", "space must have finite positive widthPt and heightPt")
    }
    for (i, s) in samples.enumerated() {
      if !RecordManifest.isNs(s.tNs) { add("sample_ns_invalid", "samples[\(i)].tNs is not a decimal string") }
      if !s.x.isFinite || !s.y.isFinite { add("sample_coord_invalid", "samples[\(i)] has non-finite coordinates") }
      if case .other(let raw) = s.event { add("sample_event_unknown", "samples[\(i)].event \"\(raw)\" unknown") }
    }
    for (i, c) in (clicks ?? []).enumerated() {
      if !RecordManifest.isNs(c.tNs) { add("click_ns_invalid", "clicks[\(i)].tNs is not a decimal string") }
      if !c.x.isFinite || !c.y.isFinite { add("click_coord_invalid", "clicks[\(i)] has non-finite coordinates") }
    }
    return p
  }

  public var problemCodes: [String] { problems().map(\.code).sorted() }
}

public enum PointerTrackCodec {
  public static func encode(_ sidecar: PointerTrackSidecar) throws -> Data {
    let e = JSONEncoder()
    e.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try e.encode(sidecar)
  }

  public static func decode(_ data: Data) throws -> PointerTrackSidecar {
    let s: PointerTrackSidecar
    do { s = try JSONDecoder().decode(PointerTrackSidecar.self, from: data) } catch { throw ManifestError.notAManifest }
    guard s.schema == PointerTrackSidecar.schemaName else { throw ManifestError.notAManifest }
    guard s.version <= PointerTrackSidecar.currentVersion else { throw ManifestError.unsupportedManifestVersion(s.version) }
    return s
  }
}
