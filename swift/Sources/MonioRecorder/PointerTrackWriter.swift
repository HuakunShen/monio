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

  public init(
    coordinateSpace: String = "display",
    includeClicks: Bool = true,
    includeKeys: Bool = false,
    maxSamples: Int = 250_000
  ) {
    self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks
    self.includeKeys = includeKeys
    self.maxSamples = max(0, maxSamples)
  }
}

public final class PointerTrackWriter: @unchecked Sendable {
  public let url: URL
  public let coordinateSpace: String
  public let includeClicks: Bool
  public let includeKeys: Bool
  public let maxSamples: Int

  private let lock = NSLock()
  private var clock = RecordingClock()
  private var samples: [PointerSample] = []
  private var lastSampleMediaNs: UInt64?
  private var _droppedSamples = 0
  private var _nonMonotonic = 0

  public init(
    url: URL,
    coordinateSpace: String = "display",
    includeClicks: Bool = true,
    includeKeys: Bool = false,
    maxSamples: Int = 250_000
  ) {
    self.url = url
    self.coordinateSpace = coordinateSpace
    self.includeClicks = includeClicks
    self.includeKeys = includeKeys
    self.maxSamples = max(0, maxSamples)
  }

  public convenience init(url: URL, options: PointerTrackOptions) {
    self.init(
      url: url,
      coordinateSpace: options.coordinateSpace,
      includeClicks: options.includeClicks,
      includeKeys: options.includeKeys,
      maxSamples: options.maxSamples
    )
  }

  public var sampleCount: Int { lock.lock(); defer { lock.unlock() }; return samples.count }
  public var droppedSamples: Int { lock.lock(); defer { lock.unlock() }; return _droppedSamples }
  public var nonMonotonic: Int { lock.lock(); defer { lock.unlock() }; return _nonMonotonic }
  public var isPaused: Bool { lock.lock(); defer { lock.unlock() }; return clock.isPaused }
  public var samplesSnapshot: [PointerSample] { lock.lock(); defer { lock.unlock() }; return samples }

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
    hostNs: UInt64 = hostNowNs()
  ) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard shouldAcceptEventLocked(event, x: x, y: y) else { return false }
    guard let mediaNs = clock.offer(hostNs: hostNs) else {
      _nonMonotonic = clock.nonMonotonic
      return false
    }
    return appendMediaSampleLocked(mediaNs: mediaNs, x: x, y: y, event: event, button: button, displayId: displayId)
  }

  /// Appends a pointer sample already mapped to recording elapsed nanoseconds (`mediaNs`).
  @discardableResult
  public func appendSample(
    mediaNs: UInt64,
    x: Double,
    y: Double,
    event: PointerEventKind,
    button: String? = nil,
    displayId: String? = nil
  ) -> Bool {
    lock.lock()
    defer { lock.unlock() }
    guard shouldAcceptEventLocked(event, x: x, y: y) else { return false }
    if let last = lastSampleMediaNs, mediaNs < last {
      _nonMonotonic += 1
      return false
    }
    return appendMediaSampleLocked(mediaNs: mediaNs, x: x, y: y, event: event, button: button, displayId: displayId)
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
    displayId: String?
  ) -> Bool {
    guard samples.count < maxSamples else {
      _droppedSamples += 1
      return false
    }
    lastSampleMediaNs = mediaNs
    samples.append(PointerSample(
      tNs: String(mediaNs),
      x: x,
      y: y,
      event: event,
      button: button,
      displayId: displayId
    ))
    return true
  }

  /// Atomically writes `pointer.json` beside tracks via a sibling `.tmp` + `rename`.
  /// Returns nil (removing any partial file) when no samples were recorded.
  public func finish() -> URL? {
    lock.lock()
    let snapshot = samples
    lock.unlock()

    guard !snapshot.isEmpty else {
      try? FileManager.default.removeItem(at: url)
      return nil
    }

    let sidecar = PointerTrackSidecar(
      coordinateSpace: coordinateSpace,
      includeClicks: includeClicks,
      includeKeys: includeKeys,
      samples: snapshot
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
