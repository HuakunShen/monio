// Window chrome: transparent titlebar, non-opaque window, clear background.
//
// Ported from Xross `apps/apple/Xross/App/XrossApp.swift` (window setup around
// lines 2081-2110: `isOpaque = false`, `backgroundColor = .clear`,
// `titlebarAppearsTransparent = true`). The behind-window blur in
// `MonioAppBackground` only shows through a window configured this way.

import AppKit
import SwiftUI

@MainActor
public enum MonioWindowStyle {
    /// Makes `window` show what is behind it. Safe to call more than once.
    public static func apply(to window: NSWindow) {
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isOpaque = false
        window.backgroundColor = .clear
    }
}

extension View {
    /// Applies `MonioWindowStyle` to the window this view is hosted in. Put it on
    /// the root view of a window.
    public func monioWindowChrome() -> some View {
        background(MonioWindowChromeProbe())
    }
}

private struct MonioWindowChromeProbe: NSViewRepresentable {
    func makeNSView(context: Context) -> MonioWindowChromeView {
        MonioWindowChromeView()
    }

    func updateNSView(_ nsView: MonioWindowChromeView, context: Context) {
        if let window = nsView.window {
            MonioWindowStyle.apply(to: window)
        }
    }
}

private final class MonioWindowChromeView: NSView {
    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let window {
            MonioWindowStyle.apply(to: window)
        }
    }
}
