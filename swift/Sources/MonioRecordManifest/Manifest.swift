// MonioRecordManifest: manifest.json schema v1 for a Monio recording (design 05, section 2.7).
// Pure Codable, Foundation only (no AVFoundation), so a Rust crate can share the same JSON fixtures.
// Rules: ns values are decimal strings; additive fields never bump `version`; decoders ignore unknown keys,
// default missing optional keys, and map unknown enum values to `.other`; a higher major is refused.
import Foundation

public enum ManifestError: Error, Equatable {
  case unsupportedManifestVersion(Int)
  case notAManifest
}

/// An enum that never fails to decode: an unknown raw value becomes `.other`.
public protocol TolerantEnum: RawRepresentable, Codable, Equatable, Sendable where RawValue == String {
  static var otherCase: Self { get }
}
extension TolerantEnum {
  public init(from decoder: Decoder) throws {
    let raw = try decoder.singleValueContainer().decode(String.self)
    self = Self(rawValue: raw) ?? Self.otherCase
  }
  public func encode(to encoder: Encoder) throws {
    var c = encoder.singleValueContainer()
    try c.encode(rawValue)
  }
}

public enum Completeness: String, TolerantEnum {
  case complete, recoveredPartial, other
  public static var otherCase: Completeness { .other }
}
public enum RecordState: String, TolerantEnum {
  case idle, starting, recording, paused, finalizing, done, failed, other
  public static var otherCase: RecordState { .other }
}
public enum TrackKind: String, TolerantEnum {
  case video, audio, other
  public static var otherCase: TrackKind { .other }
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

/// A span of media time that was recorded (segments are separated by pauses).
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

/// A pause, in media time (the point of the cut) and host time (how long it lasted on the wall clock).
public struct PauseInterval: Codable, Equatable, Sendable {
  public var atMediaSec: Double
  public var hostStartNs: String?
  public var hostEndNs: String?
  public init(atMediaSec: Double, hostStartNs: String? = nil, hostEndNs: String? = nil) {
    self.atMediaSec = atMediaSec; self.hostStartNs = hostStartNs; self.hostEndNs = hostEndNs
  }
  enum CodingKeys: String, CodingKey { case atMediaSec, hostStartNs, hostEndNs }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    atMediaSec = try c.decodeIfPresent(Double.self, forKey: .atMediaSec) ?? 0
    hostStartNs = try c.decodeIfPresent(String.self, forKey: .hostStartNs)
    hostEndNs = try c.decodeIfPresent(String.self, forKey: .hostEndNs)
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
  public var durationSec: Double?

  public init(id: String, kind: TrackKind, file: String, trackIndex: Int? = nil, codec: String? = nil, width: Int? = nil,
              height: Int? = nil, fpsNominal: Double? = nil, framesWritten: Int? = nil, framesDropped: Int? = nil,
              sampleRate: Int? = nil, channels: Int? = nil, chunksDropped: Int? = nil, firstHostNs: String? = nil,
              lastHostNs: String? = nil, lastHostFrame: Int64? = nil, driftPpm: Double? = nil, durationSec: Double? = nil) {
    self.id = id; self.kind = kind; self.file = file; self.trackIndex = trackIndex; self.codec = codec
    self.width = width; self.height = height; self.fpsNominal = fpsNominal; self.framesWritten = framesWritten
    self.framesDropped = framesDropped; self.sampleRate = sampleRate; self.channels = channels
    self.chunksDropped = chunksDropped; self.firstHostNs = firstHostNs; self.lastHostNs = lastHostNs
    self.lastHostFrame = lastHostFrame; self.driftPpm = driftPpm; self.durationSec = durationSec
  }
  enum CodingKeys: String, CodingKey {
    case id, kind, file, trackIndex, codec, width, height, fpsNominal, framesWritten, framesDropped
    case sampleRate, channels, chunksDropped, firstHostNs, lastHostNs, lastHostFrame, driftPpm, durationSec
  }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    id = try c.decodeIfPresent(String.self, forKey: .id) ?? ""
    kind = try c.decodeIfPresent(TrackKind.self, forKey: .kind) ?? .other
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
    durationSec = try c.decodeIfPresent(Double.self, forKey: .durationSec)
  }
}

public struct ManifestLimits: Codable, Equatable, Sendable {
  public var maxDurationSec: Double?
  public var maxBytes: Int64?
  public init(maxDurationSec: Double? = nil, maxBytes: Int64? = nil) { self.maxDurationSec = maxDurationSec; self.maxBytes = maxBytes }
  enum CodingKeys: String, CodingKey { case maxDurationSec, maxBytes }
  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    maxDurationSec = try c.decodeIfPresent(Double.self, forKey: .maxDurationSec)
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

public struct RecordManifest: Codable, Equatable, Sendable {
  public static let schemaName = "monio.recording"
  public static let currentVersion = 1

  public var schema: String
  public var version: Int
  public var recordingId: String
  public var completeness: Completeness
  public var state: RecordState
  public var reason: String?
  public var createdAt: String?
  public var clock: ManifestClock
  public var durationSec: Double
  public var pausedSec: Double
  public var segments: [ManifestSegment]
  public var pauses: [PauseInterval]
  public var tracks: [ManifestTrack]
  /// Total video frames dropped (backpressure); per-track counts are in `tracks`.
  public var droppedFrames: Int
  public var nonMonotonic: Int
  public var driftWarning: Bool
  public var limits: ManifestLimits
  public var producer: ManifestProducer
  public var releasedAt: String?
  public var extensions: [String: String]

  public init(recordingId: String, completeness: Completeness = .complete, state: RecordState = .done, reason: String? = nil,
              createdAt: String? = nil, clock: ManifestClock = ManifestClock(), durationSec: Double = 0, pausedSec: Double = 0,
              segments: [ManifestSegment] = [], pauses: [PauseInterval] = [], tracks: [ManifestTrack] = [],
              droppedFrames: Int = 0, nonMonotonic: Int = 0, driftWarning: Bool = false, limits: ManifestLimits = ManifestLimits(),
              producer: ManifestProducer = ManifestProducer(), releasedAt: String? = nil, extensions: [String: String] = [:]) {
    self.schema = Self.schemaName; self.version = Self.currentVersion
    self.recordingId = recordingId; self.completeness = completeness; self.state = state; self.reason = reason
    self.createdAt = createdAt; self.clock = clock; self.durationSec = durationSec; self.pausedSec = pausedSec
    self.segments = segments; self.pauses = pauses; self.tracks = tracks; self.droppedFrames = droppedFrames
    self.nonMonotonic = nonMonotonic; self.driftWarning = driftWarning; self.limits = limits; self.producer = producer
    self.releasedAt = releasedAt; self.extensions = extensions
  }

  enum CodingKeys: String, CodingKey {
    case schema, version, recordingId, completeness, state, reason, createdAt, clock, durationSec, pausedSec
    case segments, pauses, tracks, droppedFrames, nonMonotonic, driftWarning, limits, producer, releasedAt, extensions
  }

  public init(from decoder: Decoder) throws {
    let c = try decoder.container(keyedBy: CodingKeys.self)
    schema = try c.decodeIfPresent(String.self, forKey: .schema) ?? Self.schemaName
    version = try c.decodeIfPresent(Int.self, forKey: .version) ?? Self.currentVersion
    recordingId = try c.decodeIfPresent(String.self, forKey: .recordingId) ?? ""
    completeness = try c.decodeIfPresent(Completeness.self, forKey: .completeness) ?? .recoveredPartial
    state = try c.decodeIfPresent(RecordState.self, forKey: .state) ?? .other
    reason = try c.decodeIfPresent(String.self, forKey: .reason)
    createdAt = try c.decodeIfPresent(String.self, forKey: .createdAt)
    clock = try c.decodeIfPresent(ManifestClock.self, forKey: .clock) ?? ManifestClock()
    durationSec = try c.decodeIfPresent(Double.self, forKey: .durationSec) ?? 0
    pausedSec = try c.decodeIfPresent(Double.self, forKey: .pausedSec) ?? 0
    segments = try c.decodeIfPresent([ManifestSegment].self, forKey: .segments) ?? []
    pauses = try c.decodeIfPresent([PauseInterval].self, forKey: .pauses) ?? []
    tracks = try c.decodeIfPresent([ManifestTrack].self, forKey: .tracks) ?? []
    droppedFrames = try c.decodeIfPresent(Int.self, forKey: .droppedFrames) ?? 0
    nonMonotonic = try c.decodeIfPresent(Int.self, forKey: .nonMonotonic) ?? 0
    driftWarning = try c.decodeIfPresent(Bool.self, forKey: .driftWarning) ?? false
    limits = try c.decodeIfPresent(ManifestLimits.self, forKey: .limits) ?? ManifestLimits()
    producer = try c.decodeIfPresent(ManifestProducer.self, forKey: .producer) ?? ManifestProducer()
    releasedAt = try c.decodeIfPresent(String.self, forKey: .releasedAt)
    extensions = (try? c.decodeIfPresent([String: String].self, forKey: .extensions)) ?? [:]
  }

  /// A missing manifest `completeness` decodes as `recoveredPartial`: never trust an unmarked folder as complete.
  public var isComplete: Bool { completeness == .complete }
}

public enum ManifestCodec {
  public static func encode(_ manifest: RecordManifest) throws -> Data {
    let e = JSONEncoder()
    e.outputFormatting = [.prettyPrinted, .sortedKeys]
    return try e.encode(manifest)
  }

  /// Tolerant decode. Refuses a higher major version and anything that is not a `monio.recording` document.
  public static func decode(_ data: Data) throws -> RecordManifest {
    let m: RecordManifest
    do { m = try JSONDecoder().decode(RecordManifest.self, from: data) } catch { throw ManifestError.notAManifest }
    guard m.schema == RecordManifest.schemaName else { throw ManifestError.notAManifest }
    guard m.version <= RecordManifest.currentVersion else { throw ManifestError.unsupportedManifestVersion(m.version) }
    return m
  }
}
