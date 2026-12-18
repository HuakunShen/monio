// Offscreen render of one page to a PNG (`--render-png`). The page is drawn into a bitmap by AppKit from a window that
// is never shown, so no Screen Recording permission is involved. Behind-window vibrancy (NSVisualEffectView) and
// Liquid Glass are NOT drawn offscreen: the render shows the layout, text, spacing and the translucent fills' fallback,
// not the live blur.

import AppKit
import MonioDesignKit
import SwiftUI

@MainActor
enum StudioRender {
  static func renderPNG(_ options: StudioOptions, to path: String) -> Bool {
    _ = NSApplication.shared
    let state = StudioState(page: options.page, recordLaunch: false)
    return renderPNG(state: state, dark: options.dark, to: path)
  }

  /// Renders `state`'s current page. Used by tests that want a page in a specific state.
  static func renderPNG(state: StudioState, dark: Bool, to path: String) -> Bool {
    _ = NSApplication.shared
    // A render shows real, free state only. The sources page registers devices lazily, so keep the page cheap.
    let size = NSSize(width: 1100, height: 760)
    let window = NSWindow(
      contentRect: NSRect(origin: .zero, size: size),
      styleMask: [.titled, .fullSizeContentView], backing: .buffered, defer: false)
    window.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    MonioWindowStyle.apply(to: window, hideStandardButtons: true)
    let root = RootView(state: state).preferredColorScheme(dark ? .dark : .light)
    let hosting = NSHostingView(rootView: root)
    hosting.frame = NSRect(origin: .zero, size: size)
    window.contentView = hosting
    hosting.layoutSubtreeIfNeeded()
    // One run-loop turn so onAppear-driven state settles.
    RunLoop.current.run(until: Date().addingTimeInterval(0.4))
    hosting.layoutSubtreeIfNeeded()
    guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else { return false }
    hosting.cacheDisplay(in: hosting.bounds, to: rep)
    guard let data = rep.representation(using: .png, properties: [:]) else { return false }
    do {
      try FileManager.default.createDirectory(
        at: URL(fileURLWithPath: path).deletingLastPathComponent(), withIntermediateDirectories: true)
      try data.write(to: URL(fileURLWithPath: path))
      return true
    } catch {
      return false
    }
  }
}
