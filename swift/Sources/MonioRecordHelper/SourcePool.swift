// SourcePool (R4): reference-counted physical/factory source multiplexing with open-once coalescing,
// exact SourceKey equality, and bounded per-subscriber delivery queues so a slow subscriber never stalls
// capture callbacks or healthy sibling recordings.
import CoreMedia
import Foundation

struct SourceKey: Hashable, Sendable {
  let sourceKind: String
  let targetKind: SourcePlan.TargetKind?
  let targetId: UInt32?
  let fps: Int
  let pixelScaleBits: UInt64
  let showsCursor: Bool
  let systemAudio: Bool
  let mic: Bool
  let excludedWindowIDs: [UInt32]
  let exclusionEpoch: UInt64

  init(sourceKind: String, plan: SourcePlan, exclusionEpoch: UInt64 = 0) {
    self.sourceKind = sourceKind
    self.targetKind = plan.targetKind
    self.targetId = plan.targetId
    self.fps = plan.fps
    self.pixelScaleBits = plan.pixelScale.bitPattern
    self.showsCursor = plan.showsCursor
    self.systemAudio = plan.systemAudio
    self.mic = plan.mic
    self.excludedWindowIDs = plan.excludedWindowIDs.sorted()
    self.exclusionEpoch = exclusionEpoch
  }
}

final class PoolSubscription: @unchecked Sendable {
  let id: UInt64
  private let queue: DispatchQueue
  private weak var sink: FrameSink?
  private let lock = NSLock()
  private var queuedVideo = 0
  private var queuedAudio = 0
  private var closed = false
  private var lagged = false
  private(set) var droppedVideoFrames = 0

  static let maxVideoQueue = 8
  static let maxAudioQueue = 480

  init(id: UInt64, sink: FrameSink) {
    self.id = id
    self.sink = sink
    self.queue = DispatchQueue(label: "monio.recordhelper.poolsub.\(id)")
  }

  func enqueueVideo(_ sb: CMSampleBuffer) {
    lock.lock()
    if closed || lagged {
      lock.unlock()
      return
    }
    if queuedVideo >= Self.maxVideoQueue {
      droppedVideoFrames += 1
      if droppedVideoFrames >= Self.maxVideoQueue {
        // Persistent overflow fails only this lagging subscriber; sibling subscribers continue untouched.
        lagged = true
        let s = sink
        lock.unlock()
        queue.async { s?.ended("queueOverflow") }
        return
      }
      lock.unlock()
      return
    }
    queuedVideo += 1
    let s = sink
    lock.unlock()
    queue.async { [weak self] in
      s?.video(sb)
      guard let self else { return }
      self.lock.lock()
      self.queuedVideo = max(0, self.queuedVideo - 1)
      self.lock.unlock()
    }
  }

  func enqueueSystemAudio(_ sb: CMSampleBuffer) {
    lock.lock()
    if closed || queuedAudio >= Self.maxAudioQueue {
      lock.unlock()
      return
    }
    queuedAudio += 1
    let s = sink
    lock.unlock()
    queue.async { [weak self] in
      s?.systemAudio(sb)
      guard let self else { return }
      self.lock.lock()
      self.queuedAudio = max(0, self.queuedAudio - 1)
      self.lock.unlock()
    }
  }

  func enqueueMic(_ sb: CMSampleBuffer) {
    lock.lock()
    if closed || queuedAudio >= Self.maxAudioQueue {
      lock.unlock()
      return
    }
    queuedAudio += 1
    let s = sink
    lock.unlock()
    queue.async { [weak self] in
      s?.mic(sb)
      guard let self else { return }
      self.lock.lock()
      self.queuedAudio = max(0, self.queuedAudio - 1)
      self.lock.unlock()
    }
  }

  func enqueueEnded(_ detail: String?) {
    lock.lock()
    if closed {
      lock.unlock()
      return
    }
    let s = sink
    lock.unlock()
    queue.async { s?.ended(detail) }
  }

  func close() {
    lock.lock()
    closed = true
    sink = nil
    lock.unlock()
    queue.sync {}
  }
}

private final class PoolEntry: FrameSink, @unchecked Sendable {
  let key: SourceKey
  var source: FrameSource?
  private let lock = NSLock()
  private var subs: [UInt64: PoolSubscription] = [:]

  init(key: SourceKey) {
    self.key = key
  }

  func addSubscriber(_ sub: PoolSubscription) {
    lock.lock()
    subs[sub.id] = sub
    lock.unlock()
  }

  func removeSubscriber(_ id: UInt64) -> Int {
    lock.lock()
    subs.removeValue(forKey: id)
    let remaining = subs.count
    lock.unlock()
    return remaining
  }

  func video(_ sb: CMSampleBuffer) {
    lock.lock()
    let list = Array(subs.values)
    lock.unlock()
    for s in list { s.enqueueVideo(sb) }
  }

  func systemAudio(_ sb: CMSampleBuffer) {
    lock.lock()
    let list = Array(subs.values)
    lock.unlock()
    for s in list { s.enqueueSystemAudio(sb) }
  }

  func mic(_ sb: CMSampleBuffer) {
    lock.lock()
    let list = Array(subs.values)
    lock.unlock()
    for s in list { s.enqueueMic(sb) }
  }

  func ended(_ detail: String?) {
    lock.lock()
    let list = Array(subs.values)
    lock.unlock()
    for s in list { s.enqueueEnded(detail) }
  }
}

private final class PendingOpen {
  let group = DispatchGroup()
  var result: Result<PoolEntry, Error>?
  init() { group.enter() }
}

final class SourcePool: @unchecked Sendable {
  private let factory: SourceFactory
  private let lock = NSLock()
  private var active: [SourceKey: PoolEntry] = [:]
  private var pending: [SourceKey: PendingOpen] = [:]
  private var nextSubId: UInt64 = 1

  init(factory: @escaping SourceFactory = defaultSourceFactory) {
    self.factory = factory
  }

  var activeSourceCount: Int {
    lock.lock(); defer { lock.unlock() }
    return active.count
  }

  func acquire(key: SourceKey, plan: SourcePlan, sink: FrameSink) throws -> PoolLease {
    var subId: UInt64 = 0
    while true {
      lock.lock()
      if let entry = active[key] {
        subId = nextSubId; nextSubId += 1
        let sub = PoolSubscription(id: subId, sink: sink)
        entry.addSubscriber(sub)
        lock.unlock()
        return PoolLease(pool: self, key: key, subId: subId, sub: sub)
      }
      if let wait = pending[key] {
        lock.unlock()
        wait.group.wait()
        guard let res = wait.result else { continue }
        switch res {
        case .success:
          continue
        case .failure(let err):
          throw err
        }
      }
      // This caller is the atomic open-once initiator for `key`.
      let opener = PendingOpen()
      pending[key] = opener
      subId = nextSubId; nextSubId += 1
      let sub = PoolSubscription(id: subId, sink: sink)
      lock.unlock()

      let entry = PoolEntry(key: key)
      entry.addSubscriber(sub)
      let src = factory(plan)
      do {
        try src.start(sink: entry)
        entry.source = src
        lock.lock()
        pending.removeValue(forKey: key)
        active[key] = entry
        opener.result = .success(entry)
        lock.unlock()
        opener.group.leave()
        return PoolLease(pool: self, key: key, subId: subId, sub: sub)
      } catch {
        src.stop()
        sub.close()
        lock.lock()
        pending.removeValue(forKey: key)
        opener.result = .failure(error)
        lock.unlock()
        opener.group.leave()
        throw error
      }
    }
  }

  fileprivate func release(key: SourceKey, subId: UInt64, sub: PoolSubscription) {
    sub.close()
    var toStop: FrameSource?
    lock.lock()
    if let entry = active[key] {
      if entry.removeSubscriber(subId) == 0 {
        active.removeValue(forKey: key)
        toStop = entry.source
      }
    }
    lock.unlock()
    toStop?.stop()
  }
}

final class PoolLease: @unchecked Sendable {
  private let pool: SourcePool
  private let key: SourceKey
  private let subId: UInt64
  private let sub: PoolSubscription
  private let lock = NSLock()
  private var released = false

  fileprivate init(pool: SourcePool, key: SourceKey, subId: UInt64, sub: PoolSubscription) {
    self.pool = pool
    self.key = key
    self.subId = subId
    self.sub = sub
  }

  func stop() {
    lock.lock()
    if released { lock.unlock(); return }
    released = true
    lock.unlock()
    pool.release(key: key, subId: subId, sub: sub)
  }

  deinit {
    stop()
  }
}
