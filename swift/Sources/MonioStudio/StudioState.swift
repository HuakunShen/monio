// The one object the window observes: current page, permissions, host, capture and media models.

import AppKit
import Foundation
import MonioPermissionKit
import SwiftUI

@MainActor
final class StudioState: ObservableObject {
  @Published var page: StudioPage
  let permissions: PermissionsModel
  let host: HostStatusModel
  let capture = CaptureModel()
  let media = MediaModel()
  let identity: RunningBundleIdentity
  let identityChanged: Bool

  /// - Parameter recordLaunch: write this launch's identity to defaults. Off for offscreen renders.
  init(page: StudioPage = .overview, recordLaunch: Bool = true) {
    self.page = page
    permissions = PermissionsModel(probe: SystemPermissionProbe())
    host = HostStatusModel()
    identity = RunningBundleIdentity.current()
    let record = IdentityLaunchRecord()
    identityChanged = record.identityChangedSinceLastLaunch(identity)
    if recordLaunch { record.recordLaunch(identity) }
    permissions.refresh()  // free reads only; never prompts
  }

  var screenAllowed: Bool { permissions.snapshot[.screenRecording].isGranted }

  func go(_ page: StudioPage) { self.page = page }
}
