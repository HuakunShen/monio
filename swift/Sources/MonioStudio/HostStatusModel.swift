// Host status: Studio connects to a running monio-host through MonioHostClient (the Swift HostHandle does not exist
// yet; see native/EMBEDDING.md). The runtime dir is the user's choice, pre-filled from MONIO_HOST_DIR.

import AppKit
import Foundation
import MonioHostClient

@MainActor
final class HostStatusModel: ObservableObject {
  @Published var runtimeDir: String
  @Published private(set) var state: HostState = .notChecked

  init(runtimeDir: String = ProcessInfo.processInfo.environment["MONIO_HOST_DIR"] ?? "") {
    self.runtimeDir = runtimeDir
  }

  /// Blocking socket work runs off the main actor. A failed connect is reported as stopped, with the reason.
  func check() {
    let dir = runtimeDir.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !dir.isEmpty else {
      state = .stopped("no runtime directory chosen")
      return
    }
    state = .checking
    Task {
      let result: HostState = await Task.detached {
        do {
          let client = try MonioHostClient.connect(runtimeDir: dir, name: "studio")
          defer { client.close() }
          let reply = try client.call("host.describe")
          guard let summary = HostDescribeSummary.parse(reply) else { return HostState.stopped("host.describe gave an unexpected reply") }
          return HostState.running(summary)
        } catch {
          return HostState.stopped("\(error)")
        }
      }.value
      state = result
    }
  }

  func chooseDirectory() {
    let panel = NSOpenPanel()
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.prompt = "Use this runtime directory"
    if panel.runModal() == .OK, let url = panel.url {
      runtimeDir = url.path
      check()
    }
  }
}
