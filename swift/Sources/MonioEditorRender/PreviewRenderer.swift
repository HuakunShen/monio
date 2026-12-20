// Preview frames rendered from the same RenderPlan composition and video composition as the export.
// No export session, no files: an AVAssetImageGenerator reads one frame at output time `t`.
import AVFoundation
import CoreGraphics
import Foundation

public final class PreviewRenderer: @unchecked Sendable {
  public let plan: RenderPlan
  private let generator: AVAssetImageGenerator
  private let maxDimension: Int

  public var durationSec: Double {
    let s = plan.duration.seconds
    return s.isFinite && s > 0 ? s : 0
  }

  public init(plan: RenderPlan, maxDimension: Int = 1280) {
    self.plan = plan
    self.maxDimension = max(1, maxDimension)
    let g = AVAssetImageGenerator(asset: plan.composition)
    g.videoComposition = plan.videoComposition
    g.requestedTimeToleranceBefore = .zero
    g.requestedTimeToleranceAfter = .zero
    g.appliesPreferredTrackTransform = true
    g.maximumSize = CGSize(width: self.maxDimension, height: self.maxDimension)
    generator = g
  }

  /// The frame the export would write at output time `t` (clamped to `0...durationSec`), scaled to fit `maxDimension`.
  public func image(atOutputTime t: Double) async throws -> CGImage {
    let dur = durationSec
    // No frame exists at the end time itself, so the last one is one frame earlier.
    let last = max(0, dur - 1 / max(1, plan.frameRate))
    let clamped = t.isFinite ? min(max(0, t), last) : 0
    let time = CMTime(seconds: clamped, preferredTimescale: 600)
    return try await generator.image(at: time).image
  }
}
