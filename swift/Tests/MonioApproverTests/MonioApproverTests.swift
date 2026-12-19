// Security tests for MonioApprover (Item 547 Batch 2: P1-2, A1, A2, F8, N7).
import AppKit
import CoreGraphics
import Foundation
import XCTest
@testable import MonioApprover

final class MonioApproverTests: XCTestCase {
  func testApproverWindowLevelIsAboveScreenSaver() {
    let level = approverWindowLevel()
    let screenSaver = Int(CGWindowLevelForKey(.screenSaverWindow))
    XCTAssertGreaterThan(level.rawValue, screenSaver, "A1: approver must sit above .screenSaver")
  }

  @MainActor
  func testAllowViewRejectsAccessibilityPressAndKeyboardActivation() {
    let view = AllowDecisionView(title: "Allow", frame: NSRect(x: 0, y: 0, width: 100, height: 32))
    var fired = false
    view.onAllow = { fired = true }
    view.isArmed = true

    XCTAssertFalse(view.isAccessibilityElement(), "A2: Allow must not expose as AX element")
    XCTAssertEqual(view.accessibilityRole(), .none, "A2: Allow must not expose button role")
    XCTAssertFalse(view.accessibilityPerformPress(), "A2: AX press must fail closed")
    XCTAssertFalse(view.acceptsFirstResponder, "A2: Allow must refuse keyboard focus")
    XCTAssertFalse(fired, "A2: onAllow must never fire from AX press")
  }

  func testAllowDecisionValidatorChecksEveryCondition() {
    let hid = Int64(CGEventSourceStateID.hidSystemState.rawValue)
    let priv = Int64(CGEventSourceStateID.privateState.rawValue)

    // Valid real hardware HID click.
    XCTAssertTrue(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))

    // Disarmed (within 1.2 s arm delay).
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: false,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))

    // Synthetic event (non-zero source Unix PID).
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 4242,
      sourceStateID: hid,
      hidStateID: hid
    ))

    // Non-HID event source state.
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: priv,
      hidStateID: hid
    ))

    // Missing CGEvent (synthetic/replayed NSEvent).
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: false,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))

    // Out-of-bounds mouseUp or mouseDown.
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: false,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: false,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))

    // Missing mouseDown, stale click (> 3 s), wrong event type.
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: nil,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .leftMouseUp,
      locationInside: true,
      timestamp: 13.5,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))
    XCTAssertFalse(AllowDecisionView.shouldAcceptAllow(
      isArmed: true,
      lastMouseDownTime: 10.0,
      lastMouseDownInside: true,
      eventType: .rightMouseUp,
      locationInside: true,
      timestamp: 10.12,
      hasCGEvent: true,
      sourceUnixPID: 0,
      sourceStateID: hid,
      hidStateID: hid
    ))
  }

  func testParseTargetRequestAndEncodeReply() throws {
    let payload: [String: Any] = [
      "mode": "target",
      "nonce": "deadbeef01234567",
      "targetKey": "window:w1:3",
      "kind": "window",
      "clientLabel": "bad\u{202E}name\n",
      "peerPid": 1234,
      "peerPath": "/usr/local/bin/monio",
      "subject": [
        "targetRef": "w1",
        "incarnation": 3,
        "app": "Editor",
        "title": "Secret\u{202A}Title",
      ],
    ]
    let data = try JSONSerialization.data(withJSONObject: payload)
    let req = try XCTUnwrap(parseTargetRequest(data))
    XCTAssertEqual(req.nonce, "deadbeef01234567")
    XCTAssertEqual(req.targetKey, "window:w1:3")
    XCTAssertEqual(req.kind, "window")
    XCTAssertEqual(req.clientLabel, "badname")
    XCTAssertEqual(req.subject["title"], "SecretTitle")

    let replyData = try XCTUnwrap(encodeTargetReply(nonce: req.nonce, targetKey: req.targetKey))
    let obj = try XCTUnwrap(JSONSerialization.jsonObject(with: replyData) as? [String: Any])
    XCTAssertEqual(obj["allow"] as? Bool, true)
    XCTAssertEqual(obj["nonce"] as? String, "deadbeef01234567")
    XCTAssertEqual(obj["targetKey"] as? String, "window:w1:3")

    // Reject wrong mode / unknown kind / missing nonce.
    XCTAssertNil(parseTargetRequest(Data(#"{"mode":"session","nonce":"a","targetKey":"k","kind":"window"}"#.utf8)))
    XCTAssertNil(parseTargetRequest(Data(#"{"mode":"target","nonce":"a","targetKey":"k","kind":"unknown"}"#.utf8)))
    XCTAssertNil(parseTargetRequest(Data(#"{"mode":"target","nonce":"","targetKey":"k","kind":"window"}"#.utf8)))
  }
}
