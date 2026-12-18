// COPY ME (2 of 5): read the Screen Recording status, never request it.
//
// Free read only (CGPreflightScreenCaptureAccess through MonioPermissionKit). There is no code path here
// that shows a system dialog. The one action is "Open Settings", which opens the Privacy pane.
import Foundation
import MonioPermissionKit

@MainActor
final class PermissionGate: ObservableObject {
  @Published private(set) var state: PermissionState = .unknown
  private let probe: any PermissionProbing

  init(probe: (any PermissionProbing)? = nil) {
    self.probe = probe ?? SystemPermissionProbe()
  }

  /// Call on launch and when the app becomes active again (the user may have flipped the switch).
  func refresh() {
    state = probe.readFreeStatus(for: .screenRecording)
  }

  var isGranted: Bool { state.isGranted }

  /// The only action: open System Settings at Screen Recording.
  func openSettings() {
    probe.openSettings(for: .screenRecording)
  }

  var statusText: String {
    switch state {
    case .granted: return "Screen Recording granted"
    case .denied: return "Screen Recording off"
    case .notDetermined: return "Screen Recording not set"
    case .couldNotCheck(let why): return "Could not check: \(why)"
    case .unknown, .checking: return "Checking Screen Recording"
    }
  }
}
