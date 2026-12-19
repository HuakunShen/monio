// Read-only permission state for the display helper. The helper NEVER asks for Screen Recording: it reads the state
// and refuses the capture with `consentNeeded` when the grant is missing, so no system prompt can appear because of it.
// The owner grants the permission in System Settings (see README.md).
import CoreGraphics

struct SystemScreenPermission: ScreenPermission {
  /// CGPreflightScreenCaptureAccess reads the state and shows nothing.
  func screenRecordingGranted() -> Bool { CGPreflightScreenCaptureAccess() }
}
