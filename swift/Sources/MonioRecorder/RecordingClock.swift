// design reference: Xross XrossAudio/RecordingClock.swift (behaviour only; written fresh, see decision D1).
// One monotonic media timeline. `offer` maps a host time to a media time, or nil while paused, so paused time never
// appears in the file: pause and resume are gapless.
import Foundation

public struct RecordingClock: Sendable, Equatable {
  public private(set) var t0HostNs: UInt64?
  public private(set) var pausedTotalNs: UInt64 = 0
  public private(set) var pausedSinceNs: UInt64?
  /// Pauses so far: media time of the cut and the host span.
  public private(set) var pauses: [(atMediaNs: UInt64, hostStartNs: UInt64, hostEndNs: UInt64)] = []
  public private(set) var nonMonotonic = 0
  private var lastMediaNs: UInt64?

  public init() {}

  public var isPaused: Bool { pausedSinceNs != nil }

  public static func == (a: RecordingClock, b: RecordingClock) -> Bool {
    a.t0HostNs == b.t0HostNs && a.pausedTotalNs == b.pausedTotalNs && a.pausedSinceNs == b.pausedSinceNs
  }

  /// Media time (ns) for a sample or chunk taken at `hostNs`; nil while paused or when it precedes the last accepted one.
  public mutating func offer(hostNs: UInt64) -> UInt64? {
    if pausedSinceNs != nil { return nil }
    if t0HostNs == nil { t0HostNs = hostNs }
    guard let t0 = t0HostNs, hostNs >= t0 &+ pausedTotalNs else { nonMonotonic += 1; return nil }
    let media = hostNs - t0 - pausedTotalNs
    if let last = lastMediaNs, media < last { nonMonotonic += 1; return nil }
    lastMediaNs = media
    return media
  }

  public mutating func pause(atHostNs: UInt64) {
    guard pausedSinceNs == nil, t0HostNs != nil else { return }
    pausedSinceNs = atHostNs
  }

  public mutating func resume(atHostNs: UInt64) {
    guard let since = pausedSinceNs else { return }
    let span = atHostNs > since ? atHostNs - since : 0
    pausedTotalNs += span
    pauses.append((atMediaNs: lastMediaNs ?? 0, hostStartNs: since, hostEndNs: atHostNs))
    pausedSinceNs = nil
  }

  /// Total paused wall time including an open pause measured to `nowNs`.
  public func pausedNs(now nowNs: UInt64) -> UInt64 {
    if let since = pausedSinceNs, nowNs > since { return pausedTotalNs + (nowNs - since) }
    return pausedTotalNs
  }
}
