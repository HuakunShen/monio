# MonioPermissionKit

A UI-free library for macOS privacy permissions, ported from Xross (`Features/Permissions`,
PERM-1). It has three layers and one CLI:

- `MonioPermission`, `PermissionState`, `PermissionSnapshot`: the vocabulary, with deep links
  and flags per permission. No I/O.
- `PermissionProbing` and `SystemPermissionProbe`: free status reads, explicit requests, the
  one-shot prompt record, FDA read-open and Local Network Bonjour browse.
- `PermissionsModel`: holds the snapshot. `refresh()` reads free statuses only and runs on app
  activation. `requestAccess(_:)` is the only path that can show a dialog. `pollForGrant` is a
  bounded poll with an injectable clock.
- `RunningBundleIdentity` and `IdentityLaunchRecord`: the signing identity of the running build
  (bundle id, path, signing identifier, team, CDHash) and a flag when it changed since the last
  recorded launch. This is for the stale-grant case: a grant held by an old build with the same
  name.
- `PermissionPresentation` and `PermissionSummary`: pure functions returning plain structs with
  string keys and English defaults. No String Catalog.
- `monio-permissions` (target `MonioPermissionsCLI`): `status [--json]`, `open <permission>`,
  `identity [--json] [--record]`. There is no request subcommand by design.

## Relation to MonioConsent

`MonioConsent` (`swift/Sources/MonioConsent`) is the existing read-only permission check used by
the capture and host targets. It is unchanged. `MonioPermissionKit` depends on nothing from it and
does not replace it. Use `MonioConsent` where a target already links it; use this kit for a UI
that needs the request flow, the presentation and the identity check. Migrating the existing
targets onto this kit is a separate task.

## Rules that hold in the code

- Free reads (`readFreeStatuses`, `readFreeStatus`, `openSettings`) never show a dialog.
- `refresh()` never calls `request`. A test asserts it with a call log.
- Local Network is never read by `refresh`. Its only status read is the Bonjour browse, which is the
  request itself, so it runs only from `request(.localNetwork)`.
- Notifications is not modelled. Its status read is not free in the same way, so it is left out
  for PERM-1.

## Verification status

| Area | Status |
|---|---|
| Permission tables (deep links, flags, purpose), presentation, summary, prompt truth table, identity record | Fake-tested or pure: unit tests in `MonioPermissionKitTests`. |
| Model: refresh never requests, activation refreshes once, requestAccess, bounded poll stop-on-grant and deadline | Fake-tested with `FakePermissionProbe` and `FakePollClock`. No real sleeping. |
| FDA read: missing file gives `couldNotCheck`, readable file gives `granted` | Real file I/O against the checkout's `Package.swift` and a missing path. |
| `RunningBundleIdentity.current()` | Real SecCode call in the test process. Only the path is asserted. |
| `monio-permissions status --json` and `identity --json` | Real run on the build machine (free reads only; nothing clicked, nothing requested, no `open`). |

### Not verified on real hardware

- The request paths (`CGRequestScreenCaptureAccess`, `AXIsProcessTrustedWithOptions` prompt,
  `IOHIDRequestAccess`, `AVCaptureDevice.requestAccess`, `SFSpeechRecognizer.requestAuthorization`)
  are not exercised. They show dialogs, and the PERM-1 run is forbidden from clicking any.
- The Local Network browse (`probeLocalNetwork`) is not run on a real LAN. Its timeout and
  policy-denied mapping are untested.
- Screen Recording and Accessibility "denied" versus "not asked" depends on the prompt record;
  the probe's branch for these is not unit-tested (it needs the real `CGPreflight…` and
  `AXIsProcessTrusted` calls).
- Real per-permission results on this Mac are only what `monio-permissions status --json` printed
  in the PERM-1 run; a different machine or a different TCC state gives different rows.
- Notifications and the macOS 27 Accessibility list name (`Device Control and Data Access`) are
  not modelled.
- No UI is included. Presentation is data, not views.
