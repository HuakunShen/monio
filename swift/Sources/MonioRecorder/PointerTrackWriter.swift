// Opt-in pointer track sidecar writer (`pointer.json`), R12 / design 05 D5.
// Never opens capture or input-monitoring APIs: callers push pointer events stamped against
// recording elapsed / monotonic host nanoseconds. Enforces pause gaps and bounded sample count.
import Foundation
import MonioRecordManifest

public struct PointerTrackOptions: Sendable, Equatable {
  public var coordinateSpace: String
  public var includeClicks: Bool
  /// Keyboard capture is opt-in only and defaults to `false` (design 05 D5).
  public var includeKeys: Bool
  public var maxSamples: Int
  /// Capture target geometry at the start of the track (`space`); `nil` omits the key.
  public var space: PointerSpace?
  /// Nominal sampling rate (`sampleHz`); `nil` omits the key.
  public var sampleHz: Double?

  public init(
    coordinateSpace: String = "display",
    includeClicks: Bool = true,
    includeKeys: Bool = false,
    maxSamples: Int = 250_000,
    space: PointerSpace? = nil,
    sampleHz: Double? = nil
  ) {
    self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks
    self.includeKeys = includeKeys
    self.maxSamples = max(0, maxSamples)
    self.space = space
    self.sampleHz = sampleHz
  }
}

public final class PointerTrackWriter: @unchecked Sendable {
  /// Clicks are a separate list from the samples; the cap bounds the file the same way `maxSamples` does.
  public static let maxClicks = 20_000

  public let url: URL
  public let coordinateSpace: String
  public let includeClicks: Bool
  public let includeKeys: Bool
  public let maxSamples: Int
  public let space: PointerSpace?
  public let sampleHz: Double?

  private let lock = NSLock()
  private var clock = RecordingClock()
  private var samples: [PointerSample] = []
  private var clicks: [(ns: UInt64, click: PointerClick)] = []
  private var _lastSampleMediaNs: UInt64?
  private var _droppedSamples = 0
  private var _nonMonotonic = 0

  public init(
    url: URL,
    coordinateSpace: String = "display",
    includeClicks: Bool = true,
    includeKeys: Bool = false,
    maxSamples: Int = 250_000,
    space: PointerSpace? = nil,
    sampleHz: Double? = nil
  ) {
    self.url = url
    self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks
    self.includeKeys = includeKeys
    self.maxSamples = max(0, maxSamples)
    self.space = space
    self.sampleHz = sampleHz
  }

  public convenience init(url: URL, options: PointerTrackOptions) {
    self.init(
      url: url,
      coordinateSpace: options.coordinateSpace,
      includeClicks: options.includeClicks,
      includeKeys: options.includeKeys,
      maxSamples: options.maxSamples,
      space: options.space,
      sampleHz: options.sampleHz
    )
  }

  public var sampleCount: Int { lock.lock(); defer { lock.unlock() }; return samples.count }
  public var clickCount: Int { lock.lock(); defer { lock.unlock() }; return clicks.count }
  public var droppedSamples: Int { lock.lock(); defer { lock.unlock() }; return _droppedSamples }
  public var nonMonotonic: Int { lock.lock(); defer { lock.unlock() }; return _nonMonotonic }
  public var isPaused: Bool { lock.lock(); defer { lock.unlock() }; return clock.isPaused }
  public var samplesSnapshot: [PointerSample] { lock.lock(); defer { lock.unlock() }; return samples }
  /// Media time of the last accepted sample; the session uses it to cover the tail of a hidden-cursor take.
  public var lastSampleMediaNs: UInt64? { lock.lock(); defer { lock.unlock() }; return _lastSampleMediaNs }

  public func pause(atHostNs: UInt64 = hostNowNs()) {
    lock.lock()
    defer { lock.unlock() }
    clock.pause(atHostNs: atHostNs)
  }

  public func resume(atHostNs: UInt64 = hostNowNs()) {
    lock.lock()
    defer { lock.unlock() }
    clock.resume(atHostNs: atHostNs)
  }

  /// Appends a pointer sample stamped with monotonic `hostNs`, mapped through this writer's `RecordingClock`.
  @discardableResult
  public func append(
    x: Double,
    y: Double,
    event: PointerEventKind,
    button: String? = nil,
    displayId: String? = nil,
    hostNs: UInt64 = hostNowNs(),
    visible: Bool? = nil,
    kind: String? = nil
  ) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard shouldAcceptEventLocked(event, x: x, y: y) else { return false }
    guard let mediaNs = clock.offer(hostNs: hostNs) else {
      _nonMonotonic = clock.nonMonotonic
      return false
    }
    return appendMediaSampleLocked(mediaNs: mediaNs, x: x, y: y, event: event, button: button, displayId: displayId,
                                   visible: visible, kind: kind)
  }

  /// Appends a pointer sample already mapped to recording elapsed nanoseconds (`mediaNs`).
  @discardableResult
  public func appendSample(
    mediaNs: UInt64,
    x: Double,
    y: Double,
    event: PointerEventKind,
    button: String? = nil,
    displayId: String? = nil,
    visible: Bool? = nil,
    kind: String? = nil
  ) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard shouldAcceptEventLocked(event, x: x, y: y) else { return false }
    if let last = _lastSampleMediaNs, mediaNs < last {
      _nonMonotonic += 1
      return false
    }
    return appendMediaSampleLocked(mediaNs: mediaNs, x: x, y: y, event: event, button: button, displayId: displayId,
                                   visible: visible, kind: kind)
  }

  /// Records one real click. Click times are in the past (`now - age`), so there is no monotonic rule between samples
  /// and clicks; only the sample timeline is ordered. Refused when clicks are off, the coordinates are not finite, or
  /// the click cap is reached.
  @discardableResult
  public func appendClick(mediaNs: UInt64, x: Double, y: Double, button: String? = "left") -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard includeClicks, x.isFinite, y.isFinite else { return false }
    guard clicks.count < Self.maxClicks else { return false }
    clicks.append((ns: mediaNs, click: PointerClick(tNs: String(mediaNs), x: x, y: y, button: button)))
    return true
  }

  private func shouldAcceptEventLocked(_ event: PointerEventKind, x: Double, y: Double) -> Bool {
    guard x.isFinite, y.isFinite else { return false }
    if !includeClicks, (event == .down || event == .up) { return false }
    if !includeKeys, case .other(let raw) = event {
      let lower = raw.lowercased()
      if lower.hasPrefix("key") { return false }
    }
    return true
  }

  private func appendMediaSampleLocked(
    mediaNs: UInt64,
    x: Double,
    y: Double,
    event: PointerEventKind,
    button: String?,
    displayId: String?,
    visible: Bool?,
    kind: String?
  ) -> Bool {
    guard samples.count < maxSamples else {
      _droppedSamples += 1
      return false
    }
    _lastSampleMediaNs = mediaNs
    samples.append(PointerSample(
      tNs: String(mediaNs),
      x: x,
      y: y,
      event: event,
      button: button,
      displayId: displayId,
      visible: visible,
      kind: kind
    ))
    return true
  }

  /// Atomically writes `pointer.json` beside tracks via a sibling `.tmp` + `rename`.
  /// Returns nil (removing any partial file) when no samples were recorded.
  public func finish() -> URL? {
    lock.lock()
    let snapshot = samples
    let clickSnapshot = clicks.sorted { $0.ns < $1.ns }.map(\.click)
    lock.unlock()

    guard !snapshot.isEmpty else {
      try? FileManager.default.removeItem(at: url)
      return nil
    }

    let sidecar = PointerTrackSidecar(
      coordinateSpace: coordinateSpace,
      includeClicks: includeClicks,
      includeKeys: includeKeys,
      samples: snapshot,
      space: space,
      sampleHz: sampleHz,
      clicks: clickSnapshot.isEmpty ? nil : clickSnapshot
    )
    let tmp = url.appendingPathExtension("tmp")
    do {
      let data = try PointerTrackCodec.encode(sidecar)
      try data.write(to: tmp)
      guard rename(tmp.path, url.path) == 0 else {
        try? FileManager.default.removeItem(at: tmp)
        return nil
      }
      return url
    } catch {
      try? FileManager.default.removeItem(at: tmp)
      return nil
    }
  }
}
