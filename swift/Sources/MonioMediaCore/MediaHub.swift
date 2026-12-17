import Foundation

/// A live source of one track (camera, microphone, window, test pattern). One capture per source, any number of
/// subscribers: the hub starts the source on the first subscriber and stops it when the last one leaves.
public protocol MediaSource: AnyObject, Sendable {
  var info: TrackInfo { get }
  func start(video: @escaping @Sendable (VideoFrame) -> Void, audio: @escaping @Sendable (AudioChunk) -> Void) throws
  func stop()
}

public final class Subscription: @unchecked Sendable {
  fileprivate let id = UUID()
  fileprivate weak var hub: MediaHub?
  fileprivate let trackID: String
  fileprivate init(hub: MediaHub, trackID: String) { self.hub = hub; self.trackID = trackID }
  public func cancel() { hub?.remove(self) }
  deinit { cancel() }
}

/// Fan-out hub. Frames are immutable values (`Data` is copy-on-write), so N subscribers share one buffer: the
/// number of payload copies does not grow with the number of consumers. Slow consumers are the consumers' problem:
/// callbacks must return fast (hand off to their own latest-wins slot).
public final class MediaHub: @unchecked Sendable {
  private struct Entry {
    var source: MediaSource
    var subs: [UUID: (video: (@Sendable (VideoFrame) -> Void)?, audio: (@Sendable (AudioChunk) -> Void)?)] = [:]
    var running = false
  }
  private let lock = NSLock()
  private var entries: [String: Entry] = [:]
  public private(set) var startCount = 0  // how many physical captures were started (for tests)

  public init() {}

  public func register(_ source: MediaSource) {
    lock.lock(); defer { lock.unlock() }
    entries[source.info.id] = Entry(source: source)
  }
  public func tracks() -> [TrackInfo] {
    lock.lock(); defer { lock.unlock() }
    return entries.values.map { $0.source.info }.sorted { $0.id < $1.id }
  }

  public func subscribe(_ trackID: String, video: (@Sendable (VideoFrame) -> Void)? = nil,
                        audio: (@Sendable (AudioChunk) -> Void)? = nil) throws -> Subscription {
    lock.lock()
    guard var e = entries[trackID] else { lock.unlock(); throw MediaError.unknownTrack(trackID) }
    let sub = Subscription(hub: self, trackID: trackID)
    e.subs[sub.id] = (video, audio)
    let needStart = !e.running
    if needStart { e.running = true; startCount += 1 }
    entries[trackID] = e
    let src = e.source
    lock.unlock()
    if needStart {
      do {
        try src.start(video: { [weak self] f in self?.deliver(trackID, video: f) },
                      audio: { [weak self] c in self?.deliver(trackID, audio: c) })
      } catch {
        lock.lock(); entries[trackID]?.subs[sub.id] = nil; entries[trackID]?.running = false; lock.unlock()
        throw error
      }
    }
    return sub
  }

  fileprivate func remove(_ sub: Subscription) {
    lock.lock()
    guard var e = entries[sub.trackID], e.subs[sub.id] != nil else { lock.unlock(); return }
    e.subs[sub.id] = nil
    let stop = e.subs.isEmpty && e.running
    if stop { e.running = false }
    entries[sub.trackID] = e
    let src = e.source
    lock.unlock()
    if stop { src.stop() }
  }

  public func subscriberCount(_ trackID: String) -> Int {
    lock.lock(); defer { lock.unlock() }
    return entries[trackID]?.subs.count ?? 0
  }

  private func deliver(_ id: String, video f: VideoFrame) {
    lock.lock(); let cbs = entries[id]?.subs.values.compactMap { $0.video } ?? []; lock.unlock()
    for cb in cbs { cb(f) }
  }
  private func deliver(_ id: String, audio c: AudioChunk) {
    lock.lock(); let cbs = entries[id]?.subs.values.compactMap { $0.audio } ?? []; lock.unlock()
    for cb in cbs { cb(c) }
  }
}

public enum MediaError: Error, Equatable {
  case unknownTrack(String)
  case permissionDenied(String)
  case deviceUnavailable(String)
  case notSupported(String)
}
