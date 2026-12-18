// The SwiftUI app: one window, a Go menu with Command-1...0, and the flags for automated runs.

import AppKit
import MonioDesignKit
import SwiftUI

enum StudioLaunch {
  nonisolated(unsafe) static var options = StudioOptions()
}

struct StudioApp: App {
  @StateObject private var state: StudioState

  init() {
    let options = StudioLaunch.options
    _state = StateObject(wrappedValue: StudioState(page: options.page))
    if let seconds = options.autoQuitSeconds {
      DispatchQueue.main.asyncAfter(deadline: .now() + seconds) { NSApplication.shared.terminate(nil) }
    }
  }

  var body: some Scene {
    WindowGroup("Monio Studio") {
      RootView(state: state)
        .preferredColorScheme(StudioLaunch.options.appearanceOverride)
        .background(WindowHook(options: StudioLaunch.options))
        .onAppear {
          NSApplication.shared.setActivationPolicy(.regular)
          NSApplication.shared.activate(ignoringOtherApps: true)
        }
    }
    .defaultSize(width: 1100, height: 760)
    .windowResizability(.contentMinSize)
    .windowStyle(.hiddenTitleBar)
    .commands {
      CommandGroup(replacing: .newItem) {}
      CommandMenu("Go") {
        ForEach(StudioPage.allCases) { page in
          Button(page.title) { state.go(page) }
            .keyboardShortcut(KeyEquivalent(page.shortcutCharacter), modifiers: .command)
        }
      }
    }
  }
}

extension StudioOptions {
  /// Light or dark when a flag was given; the app follows the system otherwise.
  var appearanceOverride: ColorScheme? { appearanceGiven ? (dark ? .dark : .light) : nil }
}

/// Applies the window appearance, minimum size and prints the window number, once the view has a window.
struct WindowHook: NSViewRepresentable {
  let options: StudioOptions

  func makeNSView(context: Context) -> NSView { HookView(options: options) }
  func updateNSView(_ nsView: NSView, context: Context) {}

  final class HookView: NSView {
    let options: StudioOptions
    private var done = false
    init(options: StudioOptions) {
      self.options = options
      super.init(frame: .zero)
    }
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidMoveToWindow() {
      super.viewDidMoveToWindow()
      guard let window, !done else { return }
      done = true
      window.minSize = NSSize(width: 900, height: 600)
      MonioWindowStyle.apply(to: window, hideStandardButtons: true)
      if options.appearanceGiven { window.appearance = NSAppearance(named: options.dark ? .darkAqua : .aqua) }
      DispatchQueue.main.async { [weak window] in
        guard let window else { return }
        MonioWindowStyle.apply(to: window, hideStandardButtons: true)
      }
      if options.printWindowID {
        let number = window.windowNumber
        DispatchQueue.main.async {
          print(number)
          fflush(stdout)
        }
      }
    }
  }
}
