// Read-only permission state for the real sources (slice R5). The helper NEVER asks for a permission: it only reads the
// state and refuses `start` with a typed error when the grant is missing, so no system prompt can appear because of it.
// The host asks the owner and sends `start` only after the grant exists (design 05, section 2.5).
import AVFoundation
import CoreGraphics
import Foundation

enum MicStatus: Equatable { case authorized, notDetermined, denied, restricted }

/// Injectable so tests can answer "denied" without touching the real TCC state.
protocol PermissionProbe: Sendable {
  /// Screen Recording (also what system audio capture needs through ScreenCaptureKit).
  func screenRecordingGranted() -> Bool
  func microphoneStatus() -> MicStatus
}

struct SystemPermissionProbe: PermissionProbe {
  /// CGPreflightScreenCaptureAccess reads the state and shows nothing.
  func screenRecordingGranted() -> Bool { CGPreflightScreenCaptureAccess() }
  func microphoneStatus() -> MicStatus {
    switch AVCaptureDevice.authorizationStatus(for: .audio) {   // read-only status, never requestAccess
    case .authorized: return .authorized
    case .notDetermined: return .notDetermined
    case .denied: return .denied
    case .restricted: return .restricted
    @unknown default: return .denied
    }
  }
}

/// What the recording does with the system cursor: in the pixels (`embedded`, the default), recorded separately as a
/// pointer track with the stream cursor hidden (`separate`), or both (`both`: the track still drives auto zoom).
enum CursorMode: String {
  case embedded, separate, both
}

/// Where a separate pointer track comes from: the real pointer (`sampled`, default) or the host's forwarded agent
/// actions (`virtual`: the real pointer is never read; needs cursor `separate`).
enum PointerSourceKind: String {
  case sampled, virtual
}

/// What `start` asked for, after the spec was parsed and validated (no capture API touched yet).
struct SourcePlan: Equatable {
  enum TargetKind: String { case display, window }
  var targetKind: TargetKind?
  var targetId: UInt32?
  var video: Bool, systemAudio: Bool, mic: Bool
  var fps: Int
  var pixelScale: Double
  var showsCursor: Bool
  var cursorMode: CursorMode = .embedded
  var pointerHz: Int = 120
  var excludedWindowIDs: [UInt32] = []
  var annotationMode: String? = nil
  var pointerSource: PointerSourceKind = .sampled
  var wantsPointerTrack: Bool { cursorMode != .embedded }
  var needsScreenRecording: Bool { video || systemAudio }
}

enum PermissionGate {
  /// Typed refusal, evaluated before any session, directory or source exists.
  static func check(_ plan: SourcePlan, probe: PermissionProbe) throws {
    if plan.needsScreenRecording, !probe.screenRecordingGranted() {
      throw HelperError(code: "screenRecordingNotGranted", msg: "Screen Recording is not granted to this process; the helper never asks for it")
    }
    if plan.mic, probe.microphoneStatus() != .authorized {
      throw HelperError(code: "microphoneNotGranted", msg: "Microphone access is not authorized for this process; the helper never asks for it")
    }
  }
}
