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
  let record = RecordController()
  let trajectory = TrajectoryController()
  let edit: EditModel
  let identity: RunningBundleIdentity
  let identityChanged: Bool

  /// - Parameter recordLaunch: write this launch's identity to defaults. Off for offscreen renders.
  init(
    page: StudioPage = .overview, recordLaunch: Bool = true, host: HostStatusModel? = nil,
    permissions: PermissionsModel? = nil, edit: EditModel? = nil
  ) {
    self.page = page
    self.permissions = permissions ?? PermissionsModel(probe: SystemPermissionProbe())
    self.host = host ?? HostStatusModel(synthetic: StudioLaunch.options.synthetic)
    self.edit = edit ?? EditModel()
    capture.forceSynthetic = StudioLaunch.options.synthetic
    identity = RunningBundleIdentity.current()
    let record = IdentityLaunchRecord()
    identityChanged = record.identityChangedSinceLastLaunch(identity)
    if recordLaunch { record.recordLaunch(identity) }
    self.permissions.refresh()  // free reads only; never prompts
    // The record and trajectory pages read the host model's client; a restart or exit drops their sessions.
    let hostModel = self.host
    self.record.clientProvider = { [weak hostModel] in hostModel?.client }
    let recordModel = self.record
    hostModel.onDrop { [weak recordModel] in recordModel?.hostDropped() }
    self.trajectory.clientProvider = { [weak hostModel] in hostModel?.client }
    let trajectoryModel = self.trajectory
    hostModel.onDrop { [weak trajectoryModel] in trajectoryModel?.hostDropped() }
    let mediaModel = self.media
    mediaModel.clientProvider = { [weak hostModel] in
      hostModel?.connectDedicatedClient(label: "studio-obs") ?? hostModel?.client
    }
    hostModel.onDrop { [weak mediaModel] in mediaModel?.hostDropped() }
    if recordLaunch {
      // `exit()` does not run deinit: stop the owned host child before the app goes.
      NotificationCenter.default.addObserver(forName: NSApplication.willTerminateNotification, object: nil, queue: .main) { [weak hostModel] _ in
        MainActor.assumeIsolated { hostModel?.stop() }
      }
    }
  }

  var screenAllowed: Bool { permissions.snapshot[.screenRecording].isGranted }

  /// Real ScreenCaptureKit frames or the SIMULATED synthetic ones, for the capture page.
  var captureSource: CaptureSourcePlan {
    CaptureSourcePlan.decide(forceSynthetic: capture.forceSynthetic, screenGranted: screenAllowed)
  }

  func go(_ page: StudioPage) { self.page = page }
}
