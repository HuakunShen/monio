// COPY ME (3 of 5): one async pick() that returns a Shot.
//
// Permission granted -> ScreenCaptureKit frames (REAL). Otherwise, or with --synthetic, the synthetic
// provider (SIMULATED) and the result says so. Nothing here requests permission.
import AppKit
import CoreGraphics
import Foundation
import MonioPicker
import MonioPickerUI

enum FrameSource: Equatable {
  case screenCaptureKit
  case synthetic(reason: String)

  var isSynthetic: Bool { if case .synthetic = self { return true } else { return false } }
  var label: String {
    switch self {
    case .screenCaptureKit: return "ScreenCaptureKit (real)"
    case .synthetic(let reason): return "SYNTHETIC frames (\(reason))"
    }
  }
}

enum CaptureOutcome {
  case shot(Shot, FrameSource)
  case cancelled(String)
  case failed(String)
  case permissionMissing
}

/// How `--auto-select x,y,w,h` becomes pointer input. The rect is in AppKit GLOBAL POINTS with a
/// BOTTOM-LEFT origin at the primary display's lower-left corner (see README, "Coordinate convention").
enum SelectionConvention {
  static func parse(_ text: String) -> CGRect? {
    let parts = text.split(separator: ",").compactMap { Double($0) }
    guard parts.count == 4, parts[2] > 0, parts[3] > 0 else { return nil }
    return CGRect(x: parts[0], y: parts[1], width: parts[2], height: parts[3])
  }

  /// press at the rect's (minX, minY), drag to (maxX, maxY), release, then Return.
  static func inputs(for rect: CGRect) -> [PickerInput] {
    [.pointerDown(CGPoint(x: rect.minX, y: rect.minY)),
     .pointerMoved(CGPoint(x: rect.maxX, y: rect.maxY)),
     .pointerUp(CGPoint(x: rect.maxX, y: rect.maxY)),
     .key(36)]
  }
}

@MainActor
final class CaptureFlow {
  /// Pure decision, tested without a screen.
  nonisolated static func chooseSource(forceSynthetic: Bool, permissionGranted: Bool) -> FrameSource {
    if forceSynthetic { return .synthetic(reason: "--synthetic") }
    if permissionGranted { return .screenCaptureKit }
    return .synthetic(reason: "Screen Recording not granted")
  }

  private var controller: PickerOverlayController?

  func pick(forceSynthetic: Bool, permissionGranted: Bool, autoSelect: CGRect? = nil,
            timeout: TimeInterval = 60) async -> CaptureOutcome {
    let source = Self.chooseSource(forceSynthetic: forceSynthetic, permissionGranted: permissionGranted)
    let provider: any FrameProvider
    switch source {
    case .screenCaptureKit: provider = ScreenCaptureKitFrameProvider()
    case .synthetic: provider = SyntheticFrameProvider()
    }
    let controller = PickerOverlayController(frames: provider, timeout: timeout)
    if let rect = autoSelect {
      controller.onOverlayShown = { picker in
        for input in SelectionConvention.inputs(for: rect) { picker.send(input) }
      }
    }
    self.controller = controller
    defer { self.controller = nil }
    switch await controller.pick() {
    case .shot(let shot): return .shot(shot, source)
    case .cancelled(let reason): return .cancelled("\(reason)")
    case .failed(.permissionMissing): return .permissionMissing
    case .failed(let error): return .failed("\(error)")
    }
  }
}
