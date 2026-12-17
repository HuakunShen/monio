// Command-line flags for automated checks.
//   --page <name>             start on (or render) this page
//   --appearance light|dark   window appearance
//   --render-png PATH         render the page offscreen to a PNG and exit (no window; vibrancy is not drawn)
//   --print-window-id         print the window number once the window exists
//   --auto-quit-seconds N     terminate after N seconds
//   --synthetic               start the Studio-owned host with --synthetic and force synthetic capture frames

import Foundation

struct StudioOptions: Equatable {
  var page: StudioPage = .overview
  var dark = false
  var appearanceGiven = false
  var renderPNG: String?
  var printWindowID = false
  var autoQuitSeconds: Double?
  var synthetic = false

  /// True for runs driven by a script: no save, open or export panel may appear.
  var automated: Bool { autoQuitSeconds != nil || renderPNG != nil }

  static func parse(_ args: [String]) -> StudioOptions {
    var options = StudioOptions()
    var index = 1
    func next() -> String? {
      guard index + 1 < args.count else { return nil }
      index += 1
      return args[index]
    }
    while index < args.count {
      switch args[index] {
      case "--page":
        if let value = next(), let page = StudioPage.parse(value) { options.page = page }
      case "--appearance":
        if let value = next(), ["light", "dark"].contains(value) {
          options.dark = value == "dark"
          options.appearanceGiven = true
        }
      case "--render-png":
        options.renderPNG = next()
      case "--print-window-id":
        options.printWindowID = true
      case "--auto-quit-seconds":
        if let value = next(), let seconds = Double(value), seconds >= 0 { options.autoQuitSeconds = seconds }
      case "--synthetic":
        options.synthetic = true
      default:
        break
      }
      index += 1
    }
    return options
  }
}
