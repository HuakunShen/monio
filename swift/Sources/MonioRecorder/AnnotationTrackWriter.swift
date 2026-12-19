// Opt-in screen annotation event sidecar (`annotations.jsonl`, A4).
// Records bounded vector annotation events (`upsert`, `remove`, `clear`) stamped with recording
// media nanoseconds (pause gaps excluded) alongside a compositing mode (`exclude`, `burn-in`, `sidecar`).
import Foundation
import MonioRecordManifest

public enum AnnotationCompositingMode: String, Codable, Equatable, Sendable {
  /// Exclude the overlay window from capture (`video.mp4` stays clean; annotations travel in sidecar `annotations.jsonl`).
  case exclude
  /// Annotations were already visible/composited in the captured stream; downstream exporters avoid double-rendering.
  case burnIn = "burn-in"
  /// Sidecar events recorded independently without manipulating OS window exclusion.
  case sidecar
}

public struct AnnotationTrackOptions: Sendable, Equatable {
  public var coordinateSpace: String
  public var compositingMode: AnnotationCompositingMode
  public var maxEvents: Int

  public init(
    coordinateSpace: String = "display",
    compositingMode: AnnotationCompositingMode = .exclude,
    maxEvents: Int = 50_000
  ) {
    self.coordinateSpace = coordinateSpace
    self.compositingMode = compositingMode
    self.maxEvents = max(0, maxEvents)
  }
}

public enum AnnotationTrackEventKind: String, Codable, Equatable, Sendable {
  case upsert, remove, clear
}

public struct AnnotationTrackEvent: Codable, Equatable, Sendable {
  public var mediaNs: UInt64
  public var event: AnnotationTrackEventKind
  public var sessionId: String
  public var layerId: String?
  public var annotationId: String?
  public var revision: UInt64?
  public var shape: String?
  public var geometry: JSONValue?
  public var style: JSONValue?
  public var ttlMs: UInt64?

  public init(
    mediaNs: UInt64,
    event: AnnotationTrackEventKind,
    sessionId: String,
    layerId: String? = nil,
    annotationId: String? = nil,
    revision: UInt64? = nil,
    shape: String? = nil,
    geometry: JSONValue? = nil,
    style: JSONValue? = nil,
    ttlMs: UInt64? = nil
  ) {
    self.mediaNs = mediaNs
    self.event = event
    self.sessionId = sessionId
    self.layerId = layerId
    self.annotationId = annotationId
    self.revision = revision
    self.shape = shape
    self.geometry = geometry
    self.style = style
    self.ttlMs = ttlMs
  }
}

public final class AnnotationTrackWriter: @unchecked Sendable {
  public let url: URL
  public let coordinateSpace: String
  public let compositingMode: AnnotationCompositingMode
  public let maxEvents: Int

  private let lock = NSLock()
  private var events: [AnnotationTrackEvent] = []
  private var lastMediaNs: UInt64?
  private var _droppedEvents = 0

  public init(
    url: URL,
    coordinateSpace: String = "display",
    compositingMode: AnnotationCompositingMode = .exclude,
    maxEvents: Int = 50_000
  ) {
    self.url = url
    self.coordinateSpace = coordinateSpace
    self.compositingMode = compositingMode
    self.maxEvents = max(0, maxEvents)
  }

  public convenience init(url: URL, options: AnnotationTrackOptions) {
    self.init(
      url: url,
      coordinateSpace: options.coordinateSpace,
      compositingMode: options.compositingMode,
      maxEvents: options.maxEvents
    )
  }

  public var eventCount: Int { lock.lock(); defer { lock.unlock() }; return events.count }
  public var droppedEvents: Int { lock.lock(); defer { lock.unlock() }; return _droppedEvents }

  @discardableResult
  public func appendSample(
    mediaNs: UInt64,
    event: AnnotationTrackEventKind,
    sessionId: String,
    layerId: String? = nil,
    annotationId: String? = nil,
    revision: UInt64? = nil,
    shape: String? = nil,
    geometry: JSONValue? = nil,
    style: JSONValue? = nil,
    ttlMs: UInt64? = nil
  ) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard events.count < maxEvents else {
      _droppedEvents += 1
      return false
    }
    let clamped = lastMediaNs.map { max($0, mediaNs) } ?? mediaNs
    lastMediaNs = clamped
    events.append(
      AnnotationTrackEvent(
        mediaNs: clamped,
        event: event,
        sessionId: sessionId,
        layerId: layerId,
        annotationId: annotationId,
        revision: revision,
        shape: shape,
        geometry: geometry,
        style: style,
        ttlMs: ttlMs
      )
    )
    return true
  }

  /// Writes `annotations.jsonl` (one JSON object per line) atomically. Empty tracks write an empty file.
  public func finish() -> URL? {
    lock.lock()
    let snapshot = events
    lock.unlock()

    let encoder = JSONEncoder()
    encoder.outputFormatting = [.sortedKeys]
    var lines = Data()
    for ev in snapshot {
      guard let encoded = try? encoder.encode(ev) else { continue }
      lines.append(encoded)
      lines.append(0x0A)
    }
    let tmp = url.deletingLastPathComponent().appendingPathComponent("annotations.jsonl.tmp")
    do {
      try lines.write(to: tmp, options: .atomic)
      let fm = FileManager.default
      try? fm.removeItem(at: url)
      try fm.moveItem(at: tmp, to: url)
      return url
    } catch {
      try? FileManager.default.removeItem(at: tmp)
      return nil
    }
  }
}

public enum AnnotationTrackReader {
  public static func read(from url: URL) throws -> [AnnotationTrackEvent] {
    let data = try Data(contentsOf: url)
    guard !data.isEmpty else { return [] }
    let decoder = JSONDecoder()
    var out: [AnnotationTrackEvent] = []
    for line in data.split(separator: 0x0A) where !line.isEmpty {
      out.append(try decoder.decode(AnnotationTrackEvent.self, from: Data(line)))
    }
    return out
  }
}
