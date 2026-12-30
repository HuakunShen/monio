// Human-readable text for what the host can refuse. The host answers with a closed set of codes (native/core/src/error.rs)
// and an additive `reason`; this file turns both into a sentence. Never branch on the host's message text: only on code
// and reason. A test derives the code and reason lists from the Rust sources and the docs and fails when one is missing.

import Foundation
import MonioHostClient

struct RecordRefusal: Equatable {
  var code: String
  var reason: String?
  var text: String
}

enum RefusalText {
  /// Every `ErrorCode` wire string (camelCase) of native/core/src/error.rs.
  static let codes: [String: String] = [
    "unsupported": "The host cannot do this.",
    "consentNeeded": "A macOS permission is needed first. Studio never asks for it on its own.",
    "denied": "The request was denied.",
    "restartSuggested": "The host asks to be restarted before this can work.",
    "staleTarget": "The window changed since it was listed. List the windows again.",
    "staleFrame": "That frame is no longer current.",
    "notAuthorized": "This session is not allowed to do that.",
    "busy": "The host is busy with something else.",
    "resourceLimit": "A resource limit was reached.",
    "freshUnavailable": "No fresh frame was available.",
    "protectedContent": "The window shows protected content and cannot be captured.",
    "clientTooSlow": "This client read too slowly and was dropped.",
    "hostRestarted": "The host restarted. Connect again.",
    "versionMismatch": "This app and the host speak different protocol versions.",
    "outcomeUnknown": "The host could not say whether the action happened. Check before repeating it.",
    "badRequest": "The request was malformed.",
    "notFound": "The host does not know that item.",
    "stopped": "The session or host has stopped.",
    "conflict": "That is not possible in the current state.",
    "internal": "The host or its recorder failed.",
  ]

  /// Every `reason` the host can attach, from the Rust sources and the docs. Recording refusals first.
  static let reasons: [String: String] = [
    // record.start and the record group
    "alreadyRecording": "A recording is already running on this host. Stop it first.",
    "indicatorMissing": "The host has no recording indicator installed, so it will not record. The host's owner must install one; Studio cannot work around it.",
    "storageUnavailable": "The recordings folder cannot be used: it is missing, not private, or locked by another host.",
    "consentNeeded": "Screen Recording or Microphone access is not allowed for this app. Allow it in System Settings, then try again.",
    "screenRecordingNotGranted": "Screen Recording is not allowed for this app. Allow it in System Settings, then try again.",
    "microphoneNotGranted": "Microphone access is not allowed for this app. Allow it in System Settings, then try again.",
    "limitAboveCeiling": "The requested limit is higher than the host allows. Limits can only be lowered.",
    "badLimit": "A recording limit must be a positive whole number.",
    "diskLow": "There is not enough free disk space to start (or keep) recording.",
    "indicatorFailed": "The recording indicator failed, so the host stopped the recording.",
    "sourceFailed": "The capture source could not start or failed.",
    "sourceLost": "The window or display being recorded went away.",
    "sourceEnded": "The captured window or display ended; what was recorded was kept.",
    "targetNotFound": "The window to record no longer exists.",
    "finalizeFailed": "The recording could not be finished. The partial files were kept.",
    "writerFailed": "The video writer failed. The partial files were kept.",
    "startTimeout": "The recorder did not start in time.",
    "crash": "The recorder process crashed. Partial files were kept for recovery.",
    "unknownRecording": "This session has no recording with that id.",
    "wrongState": "That is not possible in the recording's current state.",
    "notSupported": "The host does not support that operation yet.",
    "unsupported": "This platform or provider cannot do that.",
    // how a recording ended (state reasons)
    "requested": "You stopped it.",
    "maxDuration": "The maximum duration was reached.",
    "maxBytes": "The maximum size was reached.",
    "maxBytesExceeded": "The size limit was exceeded.",
    "limitReached": "A limit was reached.",
    "sessionEnded": "The session that owned it ended.",
    "hostExit": "The host shut down.",
    // sessions and capabilities
    "notGranted": "This capability was not granted. Turn it on under Grants and restart the host.",
    "policy": "The host owner's policy does not allow this.",
    "policyMissing": "The host has no owner policy for this group, so it refuses everything in it.",
    "notCompiledIn": "This host build does not include that feature.",
    "backendUnavailable": "The host has no working provider for that feature.",
    "platformNotImplemented": "That is not implemented on this platform.",
    "unknownCapability": "The host does not know that capability.",
    "sessionStopped": "The session was stopped.",
    "hostRestarted": "The host restarted; every id from before is void. Connect again.",
    "versionMismatch": "This app and the host speak different protocol versions.",
    "targetNotApproved": "That window has not been approved for this session.",
    "displayNotApproved": "That display has not been approved for this session.",
    "unknownDisplay": "The host does not know that display.",
    "tooManySnapshots": "Too many unclaimed screenshots are already queued. Finish reading or release one first.",
    "snapshotBudgetExceeded": "The host screenshot buffer is full. Try again after reading or releasing a previous snapshot.",
    "peerMismatch": "The connection does not match the client process that opened the session.",
    "peerIdentityUnavailable": "The host could not verify the client process identity for a data channel.",
    "challengeRequired": "Data channels need a connection that used the challenge handshake. Reconnect and try again.",
    "consentDialogActive": "A consent dialog is open (or just closed); wait a moment and try again.",
    "invalidProof": "The data channel proof was missing or invalid.",
    "staleTarget": "The display layout or target changed; list it again.",
    // other requests
    "badParams": "A parameter was missing or of the wrong type.",
    "badRegion": "The requested region is not valid.",
    "badMaxBytes": "The size limit is not valid.",
    "badFormat": "The requested format is not valid.",
    "formatUnsupported": "The requested format is not supported.",
    "outsideWindow": "The point is outside the approved window.",
    "elementOutsideWindow": "The element is outside the approved window.",
    "staleElementToken": "The element changed since it was read. Read the window again.",
    "unknownElementToken": "The host does not know that element.",
    "staleRevision": "A newer annotation revision already exists on screen.",
    "unsupportedHelper": "The configured overlay helper does not support this feature.",
    "secureField": "That is a secure field; its content is never read or written.",
    "foregroundRequired": "This action needs the window in front, which was not allowed.",
    "windowGeometryUnavailable": "The window's size and position cannot be read.",
    "accessibilityNotGranted": "Accessibility access is not allowed for this app.",
    "injectFailed": "Sending the input failed.",
    "hookFailed": "The input hook failed.",
    // input hook and inject (embedder-only RPC; Studio only reads these when the host owner's policy is missing)
    "escapeChord": "The escape chord was pressed, so the hook was stopped.",
    "escapeChordHeld": "The escape chord is held down, so nothing was sent.",
    "escapeChordMissing": "Grabbing input needs an escape chord in the host owner's policy, and there is none.",
    "heartbeatLost": "The hook was stopped because its owner stopped checking in.",
    "hookBusy": "A hook is already running on this host.",
    "noHook": "This session has no hook running.",
    "rateLimited": "Too much input was sent too fast. Try again in a moment.",
    "scopeRequired": "An approved window is required for this.",
    "sessionCapReached": "This session reached its limit for that action.",
    // trajectory and export
    "unknownTrajectory": "This session has no trajectory with that id.",
    "alreadyActive": "A trajectory is already active on this host.",
    "exportDenied": "The host owner's policy does not allow export.",
    "typedTextNotAllowed": "The host does not allow keeping typed text.",
    // batch.run
    "tooManySteps": "The batch has more steps than the host allows.",
    "nestedBatch": "A batch cannot contain another batch.",
    "notBatchable": "That connection-level method cannot be run inside a batch.",
    "batchResultTooLarge": "The combined batch results exceed the frame size limit.",
    // encode
    "encoderStopped": "The encoder session has stopped.",
    "unknownEncoder": "This session has no encoder with that id.",
    // obs
    "unknownPublication": "This session has no OBS publication with that id.",
  ]

  /// The sentence for a refusal: the reason when it is known, else the code, else the raw words.
  static func describe(code: String, reason: String?) -> String {
    if let reason, let text = reasons[reason] { return text }
    if let text = codes[code] { return text }
    if let reason { return "The host refused (\(code), \(reason))." }
    return "The host refused (\(code))."
  }

  static func endReason(_ reason: String?) -> String? {
    guard let reason, !reason.isEmpty else { return nil }
    return reasons[reason] ?? "It ended (\(reason))."
  }

  /// A host error, a missing client or a transport failure as a refusal Studio can show.
  static func refusal(from error: Error) -> RecordRefusal {
    if let host = error as? MonioHostError {
      return RecordRefusal(code: host.code, reason: host.reason, text: describe(code: host.code, reason: host.reason))
    }
    if let client = error as? MonioHostClientError {
      return RecordRefusal(code: "stopped", reason: nil, text: "Could not talk to the host: \(client)")
    }
    return RecordRefusal(code: "internal", reason: nil, text: "\(error)")
  }
}
