// Zoom blocks (regions) to camera states. Pure and stateless, so it is safe inside a concurrent compositor callback.
import Foundation

public enum ZoomRegions {
  public static let defaultTransition = 0.6

  /// State of the camera at source time `t`. Regions are sorted by `start`; a later start wins from its start.
  public static func state(at t: Double, regions: [ZoomRegion], transition: Double = defaultTransition) -> ZoomState {
    ZoomPan.state(at: t, keyframes: keyframes(regions: regions, transition: transition))
  }

  /// The equivalent keyframes (used by `state` and by tests).
  ///
  /// Per region `r` with `tin = min(transition, (r.end - r.start) / 2)`:
  ///   `(r.start, previous state, focus)`, `(r.start + tin, r.scale, focus, easeInOut)`, `(r.end, r.scale, focus)`,
  ///   then `(r.end + transition, 1, focus, easeInOut)` unless the next region starts before `r.end + transition`,
  ///   in which case the next region's first keyframe carries `r`'s state and the camera pans directly.
  public static func keyframes(regions: [ZoomRegion], transition: Double = defaultTransition) -> [ZoomKeyframe] {
    tagged(regions: sorted(regions), transition: transition).map(\.keyframe)
  }

  static func sorted(_ regions: [ZoomRegion]) -> [ZoomRegion] {
    regions.enumerated().sorted {
      $0.element.start != $1.element.start ? $0.element.start < $1.element.start : $0.offset < $1.offset
    }.map(\.element)
  }

  /// A keyframe and the index (in the sorted regions) of the region whose focus it holds.
  struct Tagged { var keyframe: ZoomKeyframe; var owner: Int? }

  static func tagged(regions rs: [ZoomRegion], transition: Double) -> [Tagged] {
    guard !rs.isEmpty else { return [] }
    let tr = transition.isFinite ? max(0, transition) : 0
    var out: [Tagged] = []
    out.reserveCapacity(rs.count * 4)
    var carry = ZoomState.identity
    var carryOwner: Int?
    for (i, r) in rs.enumerated() {
      func add(_ time: Double, _ scale: Double, _ cx: Double, _ cy: Double, _ easing: Easing = .linear, owner: Int?) {
        out.append(Tagged(keyframe: ZoomKeyframe(time: time, scale: scale, cx: cx, cy: cy, easing: easing), owner: owner))
      }
      // A later start wins: an overlapping region is cut where the next one begins, so keyframes stay in time order.
      let end = i + 1 < rs.count ? max(r.start, min(r.end, rs[i + 1].start)) : r.end
      let tin = min(tr, max(0, (end - r.start) / 2))
      add(r.start, carry.scale, carry.cx, carry.cy, owner: carryOwner)
      add(r.start + tin, r.scale, r.cx, r.cy, .easeInOut, owner: i)
      add(end, r.scale, r.cx, r.cy, owner: i)
      if i + 1 < rs.count, rs[i + 1].start < end + tr {
        // The next region begins before this one would have zoomed out: pan straight from here to there.
        carry = ZoomState(scale: r.scale, cx: r.cx, cy: r.cy)
      } else {
        add(end + tr, 1, r.cx, r.cy, .easeInOut, owner: i)
        carry = ZoomState(scale: 1, cx: r.cx, cy: r.cy)
      }
      carryOwner = i
    }
    return out
  }
}
