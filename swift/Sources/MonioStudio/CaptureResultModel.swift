// The result of a region capture. The PNG is encoded at ingest, so the result owns its bytes and stays valid
// after the picker session, its frames and its overlay panels are gone.

import AppKit
import CoreGraphics
import Foundation
import ImageIO
import MonioPicker
import MonioPickerUI

struct CaptureResult: Equatable, Identifiable {
  var id: String
  var pixelWidth: Int
  var pixelHeight: Int
  var png: Data
  var synthetic: Bool
  var capturedAt: Date

  var sizeText: String { "\(pixelWidth) × \(pixelHeight) px" }
}

enum CapturePhase: Equatable {
  case idle
  case picking
  case cancelled(String)
  case failed(String)
}

enum PNGEncoder {
  static func png(bgra: Data, width: Int, height: Int) -> Data? {
    guard let image = PickerImage.cgImage(bgra: bgra, width: width, height: height) else { return nil }
    let data = NSMutableData()
    guard let destination = CGImageDestinationCreateWithData(data, "public.png" as CFString, 1, nil) else { return nil }
    CGImageDestinationAddImage(destination, image, nil)
    return CGImageDestinationFinalize(destination) ? data as Data : nil
  }
}

@MainActor
final class CaptureModel: ObservableObject {
  @Published private(set) var latest: CaptureResult?
  @Published private(set) var phase: CapturePhase = .idle
  /// The user's choice of frames: synthetic always works; real needs Screen Recording granted.
  @Published var forceSynthetic = false
  private var controller: PickerOverlayController?

  /// Store a committed shot. The previous result is replaced only by a successful new one.
  @discardableResult
  func ingest(shot: Shot, synthetic: Bool, now: Date = Date()) -> Bool {
    guard let png = PNGEncoder.png(bgra: shot.bytes, width: shot.pixelWidth, height: shot.pixelHeight) else {
      phase = .failed("The shot could not be encoded as PNG.")
      return false
    }
    latest = CaptureResult(
      id: shot.id, pixelWidth: shot.pixelWidth, pixelHeight: shot.pixelHeight,
      png: png, synthetic: synthetic, capturedAt: now)
    phase = .idle
    return true
  }

  /// Apply any picker outcome. Cancel and failure never clear an earlier result.
  func apply(_ outcome: MonioPickerUI.PickerOutcome, synthetic: Bool) {
    switch outcome {
    case .shot(let shot): ingest(shot: shot, synthetic: synthetic)
    case .cancelled(let reason): phase = .cancelled("\(reason)")
    case .failed(.permissionMissing): phase = .failed("Screen Recording is not allowed for this build.")
    case .failed(let error): phase = .failed("\(error)")
    }
  }

  /// The session is over: drop the controller. The stored result is untouched.
  func sessionEnded() {
    controller = nil
    if phase == .picking { phase = .idle }
  }

  /// Run one region pick. Real ScreenCaptureKit frames only when `realAllowed` (Screen Recording granted).
  func pick(realAllowed: Bool) async {
    guard controller == nil else { return }
    let synthetic = !realAllowed
    let provider: any FrameProvider
    if realAllowed, #available(macOS 14.0, *) {
      provider = ScreenCaptureKitFrameProvider()
    } else {
      provider = SyntheticFrameProvider()
    }
    let controller = PickerOverlayController(frames: provider, timeout: 120)
    self.controller = controller
    phase = .picking
    let outcome = await controller.pick()
    apply(outcome, synthetic: synthetic || !(realAllowed && isRealAvailable))
    sessionEnded()
  }

  private var isRealAvailable: Bool {
    if #available(macOS 14.0, *) { return true }
    return false
  }

  func copyPNG() {
    guard let latest else { return }
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setData(latest.png, forType: .png)
  }

  func savePNG() {
    guard let latest, !StudioLaunch.options.automated else { return }
    let panel = NSSavePanel()
    panel.allowedContentTypes = [.png]
    panel.nameFieldStringValue = "monio-shot-\(latest.pixelWidth)x\(latest.pixelHeight).png"
    if panel.runModal() == .OK, let url = panel.url {
      do { try latest.png.write(to: url) } catch { phase = .failed("Save failed: \(error)") }
    }
  }
}
