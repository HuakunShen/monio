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
    let rs = regions.enumerated().sorted {
      $0.element.start != $1.element.start ? $0.element.start < $1.element.start : $0.offset < $1.offset
    }.map(\.element)
    guard !rs.isEmpty else { return [] }
    let tr = transition.isFinite ? max(0, transition) : 0
    var out: [ZoomKeyframe] = []
    out.reserveCapacity(rs.count * 4)
    var carry = ZoomState.identity
    for (i, r) in rs.enumerated() {
      // A later start wins: an overlapping region is cut where the next one begins, so keyframes stay in time order.
      let end = i + 1 < rs.count ? max(r.start, min(r.end, rs[i + 1].start)) : r.end
      let tin = min(tr, max(0, (end - r.start) / 2))
      out.append(ZoomKeyframe(time: r.start, scale: carry.scale, cx: carry.cx, cy: carry.cy))
      out.append(ZoomKeyframe(time: r.start + tin, scale: r.scale, cx: r.cx, cy: r.cy, easing: .easeInOut))
      out.append(ZoomKeyframe(time: end, scale: r.scale, cx: r.cx, cy: r.cy))
      if i + 1 < rs.count, rs[i + 1].start < end + tr {
        // The next region begins before this one would have zoomed out: pan straight from here to there.
        carry = ZoomState(scale: r.scale, cx: r.cx, cy: r.cy)
      } else {
        out.append(ZoomKeyframe(time: end + tr, scale: 1, cx: r.cx, cy: r.cy, easing: .easeInOut))
        carry = ZoomState(scale: 1, cx: r.cx, cy: r.cy)
      }
    }
    return out
  }
}
