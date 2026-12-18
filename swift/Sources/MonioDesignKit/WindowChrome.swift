// Window chrome: frameless transparent titlebar, custom drag region, and non-opaque window.
//
// Ported from Xross `apps/apple/Xross/App/XrossApp.swift` (window setup around
// lines 2081-2110: `isOpaque = false`, `backgroundColor = .clear`,
// `titlebarAppearsTransparent = true`). The behind-window blur in
// `MonioAppBackground` only shows through a window configured this way.

import AppKit
import SwiftUI

@MainActor
public enum MonioWindowStyle {
    /// Makes `window` show what is behind it and optionally hides the system
    /// traffic lights so apps can render a custom drag header instead.
    public static func apply(to window: NSWindow, hideStandardButtons: Bool = false) {
        window.styleMask.insert(.fullSizeContentView)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.titlebarSeparatorStyle = .none
        window.isOpaque = false
        window.backgroundColor = .clear
        window.isMovableByWindowBackground = false
        if hideStandardButtons {
            window.toolbar = nil
            for kind: NSWindow.ButtonType in [.closeButton, .miniaturizeButton, .zoomButton] {
                window.standardWindowButton(kind)?.isHidden = true
            }
        }
    }
}

extension View {
    /// Applies `MonioWindowStyle` to the window this view is hosted in. Put it on
    /// the root view of a window.
    public func monioWindowChrome(hideStandardButtons: Bool = false) -> some View {
        background(MonioWindowChromeProbe(hideStandardButtons: hideStandardButtons))
    }
}

private struct MonioWindowChromeProbe: NSViewRepresentable {
    let hideStandardButtons: Bool

    func makeNSView(context: Context) -> MonioWindowChromeView {
        MonioWindowChromeView(hideStandardButtons: hideStandardButtons)
    }

    func updateNSView(_ nsView: MonioWindowChromeView, context: Context) {
        nsView.hideStandardButtons = hideStandardButtons
        if let window = nsView.window {
            MonioWindowStyle.apply(to: window, hideStandardButtons: hideStandardButtons)
        }
    }
}

private final class MonioWindowChromeView: NSView {
    var hideStandardButtons: Bool

    init(hideStandardButtons: Bool) {
        self.hideStandardButtons = hideStandardButtons
        super.init(frame: .zero)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError() }

    override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        guard let window else { return }
        MonioWindowStyle.apply(to: window, hideStandardButtons: hideStandardButtons)
        let hide = hideStandardButtons
        DispatchQueue.main.async { [weak window] in
            guard let window else { return }
            MonioWindowStyle.apply(to: window, hideStandardButtons: hide)
        }
    }
}

/// Interactive AppKit drag surface for custom borderless/hidden-titlebar headers.
/// Single-drag moves the host window (including first-click when inactive); double-click zooms.
public struct MonioWindowDragArea: NSViewRepresentable {
    public init() {}

    public func makeNSView(context: Context) -> DragRegionView {
        DragRegionView()
    }

    public func updateNSView(_ nsView: DragRegionView, context: Context) {}

    public final class DragRegionView: NSView {
        public override var mouseDownCanMoveWindow: Bool { true }
        public override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

        public override func mouseDown(with event: NSEvent) {
            if event.clickCount == 2 {
                window?.performZoom(nil)
            } else {
                window?.performDrag(with: event)
            }
        }
    }
}

/// Minimal translucent centered pill indicating an interactive custom window drag region.
public struct MonioDragHandlePill: View {
    public var hovering: Bool

    public init(hovering: Bool = false) {
        self.hovering = hovering
    }

    public var body: some View {
        Capsule(style: .continuous)
            .fill(Color.primary.opacity(hovering ? 0.32 : 0.16))
            .frame(width: 38, height: 4)
            .animation(.easeOut(duration: 0.15), value: hovering)
            .allowsHitTesting(false)
    }
}

/// Custom macOS-styled window control cluster (Close, Minimize, Zoom) for frameless headers.
public struct MonioWindowControls: View {
    @Environment(\.controlActiveState) private var controlActiveState
    @State private var hostWindow: NSWindow?
    @State private var hoveringCluster = false

    public init() {}

    private var targetWindow: NSWindow? {
        hostWindow ?? NSApp.keyWindow
    }

    private var isActive: Bool {
        controlActiveState != .inactive || hoveringCluster
    }

    public var body: some View {
        HStack(spacing: 8) {
            controlDot(
                color: Color(red: 1.0, green: 0.373, blue: 0.341),
                symbol: "xmark",
                label: "Close"
            ) {
                targetWindow?.performClose(nil)
            }
            controlDot(
                color: Color(red: 0.996, green: 0.737, blue: 0.180),
                symbol: "minus",
                label: "Minimize"
            ) {
                targetWindow?.miniaturize(nil)
            }
            controlDot(
                color: Color(red: 0.157, green: 0.784, blue: 0.251),
                symbol: "plus",
                label: "Zoom"
            ) {
                targetWindow?.zoom(nil)
            }
        }
        .onHover { hoveringCluster = $0 }
        .background(WindowCaptureView(window: $hostWindow))
    }

    private func controlDot(
        color: Color,
        symbol: String,
        label: String,
        action: @escaping () -> Void
    ) -> some View {
        Button(action: action) {
            ZStack {
                Circle()
                    .fill(isActive ? color : Color.primary.opacity(0.16))
                    .overlay(
                        Circle()
                            .strokeBorder(
                                Color.black.opacity(isActive ? 0.14 : 0.08),
                                lineWidth: 0.5
                            )
                    )
                if hoveringCluster {
                    Image(systemName: symbol)
                        .font(.system(size: 6.5, weight: .bold))
                        .foregroundStyle(Color.black.opacity(0.62))
                }
            }
            .frame(width: 12, height: 12)
            .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .accessibilityLabel(label)
    }
}

private struct WindowCaptureView: NSViewRepresentable {
    @Binding var window: NSWindow?

    func makeNSView(context: Context) -> CaptureNSView {
        let view = CaptureNSView()
        view.onWindow = { win in
            DispatchQueue.main.async {
                if window !== win { window = win }
            }
        }
        return view
    }

    func updateNSView(_ nsView: CaptureNSView, context: Context) {
        if let win = nsView.window, window !== win {
            DispatchQueue.main.async { window = win }
        }
    }

    final class CaptureNSView: NSView {
        var onWindow: ((NSWindow?) -> Void)?

        override func viewDidMoveToWindow() {
            super.viewDidMoveToWindow()
            onWindow?(window)
        }
    }
}
