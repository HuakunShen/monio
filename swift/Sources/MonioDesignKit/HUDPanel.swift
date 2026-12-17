// HUDPanel: a borderless, non-activating HUD with rounded behind-window blur.
//
// Recipe from Xross `apps/apple/Xross/Features/Capture/Scroll/ScrollCaptureHUD.swift`
// (lines 71-78: .hudWindow, behind-window, active) and
// `docs/research/2026-09-05-appkit-chrome-for-a-hosted-swiftui-panel.md` section 1:
// a layer corner radius does not clip a behind-window blur, because the window
// server composites it. The clip is `maskImage`, a stretchable rounded
// rectangle, and the shadow is refreshed with `invalidateShadow()`.

import AppKit

@MainActor
public final class MonioHUDPanel: NSPanel {
    /// A square mask of side `2 * radius + 1`, with cap insets at the radius, so
    /// AppKit stretches the middle and never distorts the corners at any size.
    public static func cornerMask(radius: CGFloat) -> NSImage {
        let side = 2 * radius + 1
        let image = NSImage(size: NSSize(width: side, height: side), flipped: false) { rect in
            NSColor.black.setFill()
            NSBezierPath(roundedRect: rect, xRadius: radius, yRadius: radius).fill()
            return true
        }
        image.capInsets = NSEdgeInsets(top: radius, left: radius, bottom: radius, right: radius)
        image.resizingMode = .stretch
        return image
    }

    /// The blur view that fills the panel. Put content in it with `setContent`.
    public let blurView: NSVisualEffectView

    public init(contentSize: NSSize, cornerRadius: CGFloat = 16) {
        let effect = NSVisualEffectView(frame: NSRect(origin: .zero, size: contentSize))
        effect.material = .hudWindow
        effect.blendingMode = .behindWindow
        effect.state = .active
        effect.autoresizingMask = [.width, .height]
        effect.maskImage = MonioHUDPanel.cornerMask(radius: cornerRadius)
        effect.wantsLayer = true
        effect.layer?.cornerRadius = cornerRadius
        effect.layer?.cornerCurve = .continuous
        effect.layer?.masksToBounds = true
        blurView = effect

        super.init(
            contentRect: NSRect(origin: .zero, size: contentSize),
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: true
        )
        isOpaque = false
        backgroundColor = .clear
        hasShadow = true
        level = .floating
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        isMovableByWindowBackground = true
        contentView = effect
        invalidateShadow()
    }

    /// Replaces the panel's content with `view`, filling the blur view.
    public func setContent(_ view: NSView) {
        blurView.subviews.forEach { $0.removeFromSuperview() }
        view.frame = blurView.bounds
        view.autoresizingMask = [.width, .height]
        blurView.addSubview(view)
        invalidateShadow()
    }

    /// Shows the panel without taking key focus from the app underneath.
    public func showWithoutActivating() {
        orderFrontRegardless()
    }
}
