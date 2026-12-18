// One borderless overlay panel per display, and its view (S06).
// Adapted from Xross, read-only reference:
//   apps/apple/Xross/Features/Capture/Overlay/CaptureOverlayWindow.swift (panel setup, level .screenSaver,
//   four-argument init, constrainFrameRect) and CaptureOverlayView.swift (dim mask, selection clip,
//   crosshair, size label). Pointer input goes to the picker as global points, not window points.
import AppKit
import CoreGraphics
import MonioPicker

/// What one display's view should draw. Everything is in global points, except the size label, which is computed.
struct PickerOverlayRender: Equatable {
    var mouse: CGPoint?
    var live: CGRect?
    var committed: CGRect?
    var hovered: CGRect?
}

@MainActor
public final class PickerOverlayPanel: NSPanel {
    /// Key codes from the panel's key window. The controller decides what they mean.
    public var onKey: ((UInt16) -> Void)?
    public let overlayView: PickerOverlayView

    public init(display: DisplayGeometry, image: CGImage) {
        overlayView = PickerOverlayView(display: display, image: image)
        // Use the four-argument designated initializer. The subclass's own init does not inherit
        // the `screen:` variant safely (see the Xross CaptureOverlayWindow note).
        super.init(
            contentRect: display.globalFrame,
            styleMask: [.borderless, .nonactivatingPanel],
            backing: .buffered,
            defer: false
        )
        level = .screenSaver
        isOpaque = true
        backgroundColor = .black
        hasShadow = false
        ignoresMouseEvents = false
        acceptsMouseMovedEvents = true
        hidesOnDeactivate = false
        isReleasedWhenClosed = false
        animationBehavior = .none
        collectionBehavior = [.canJoinAllSpaces, .fullScreenAuxiliary, .stationary, .ignoresCycle]
        contentView = overlayView
        setFrame(display.globalFrame, display: false)
    }

    // The overlay covers the menu bar and the Dock, so skip the "keep inside the visible frame" constraint.
    public override func constrainFrameRect(_ frameRect: NSRect, to screen: NSScreen?) -> NSRect {
        frameRect
    }

    public override var canBecomeKey: Bool { true }
    public override var canBecomeMain: Bool { false }

    public override func keyDown(with event: NSEvent) {
        onKey?(event.keyCode)
    }
}

@MainActor
public final class PickerOverlayView: NSView {
    public let display: DisplayGeometry
    let image: CGImage
    /// Set by the controller after every input. Changing it redraws the view.
    var render = PickerOverlayRender() {
        didSet { needsDisplay = true }
    }
    /// Emits pointer input in global points.
    var onInput: ((PickerInput) -> Void)?

    private var trackingArea: NSTrackingArea?

    private static let accent = NSColor(srgbRed: 0.31, green: 0.72, blue: 1.0, alpha: 1)

    init(display: DisplayGeometry, image: CGImage) {
        self.display = display
        self.image = image
        super.init(frame: CGRect(origin: .zero, size: display.globalFrame.size))
        wantsLayer = true
        layer?.masksToBounds = true
    }

    @available(*, unavailable)
    public required init?(coder: NSCoder) {
        fatalError("init(coder:) has not been implemented")
    }

    public override var acceptsFirstResponder: Bool { true }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let trackingArea {
            removeTrackingArea(trackingArea)
        }
        let area = NSTrackingArea(
            rect: .zero,
            options: [.activeAlways, .mouseMoved, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        trackingArea = area
    }

    public override func mouseMoved(with event: NSEvent) {
        onInput?(.pointerMoved(globalPoint(for: event)))
    }

    public override func mouseDown(with event: NSEvent) {
        onInput?(.pointerDown(globalPoint(for: event)))
    }

    public override func mouseDragged(with event: NSEvent) {
        onInput?(.pointerMoved(globalPoint(for: event)))
    }

    public override func mouseUp(with event: NSEvent) {
        onInput?(.pointerUp(globalPoint(for: event)))
    }

    // Key events are not overridden here: the default NSView keyDown passes them up to the panel.

    private func globalPoint(for event: NSEvent) -> CGPoint {
        guard let window else { return NSEvent.mouseLocation }
        return window.convertPoint(toScreen: event.locationInWindow)
    }

    private func localPoint(fromGlobal point: CGPoint) -> CGPoint {
        CGPoint(x: point.x - display.globalFrame.minX, y: point.y - display.globalFrame.minY)
    }

    private func localRect(fromGlobal rect: CGRect) -> CGRect {
        rect.offsetBy(dx: -display.globalFrame.minX, dy: -display.globalFrame.minY)
    }

    public override func draw(_ dirtyRect: NSRect) {
        super.draw(dirtyRect)
        guard let context = NSGraphicsContext.current?.cgContext else { return }

        // Frozen frame, then a dim layer over all of it.
        context.draw(image, in: bounds)
        NSColor.black.withAlphaComponent(0.38).setFill()
        bounds.fill()

        if let globalRect = render.committed ?? render.live {
            let local = localRect(fromGlobal: globalRect).intersection(bounds)
            if !local.isNull, !local.isEmpty {
                // The bright copy of the frozen frame shows only inside the selection.
                context.saveGState()
                context.clip(to: local)
                context.draw(image, in: bounds)
                context.restoreGState()

                let isCommitted = render.committed != nil
                let border = NSBezierPath(rect: local.insetBy(dx: 0.5, dy: 0.5))
                border.lineWidth = isCommitted ? 2 : 1.5
                (isCommitted ? Self.accent : NSColor.white.withAlphaComponent(0.95)).setStroke()
                border.stroke()
                drawSizeLabel(for: globalRect, localRect: local)
            }
        } else if let hovered = render.hovered {
            let local = localRect(fromGlobal: hovered).intersection(bounds)
            if !local.isNull, !local.isEmpty {
                let border = NSBezierPath(rect: local.insetBy(dx: 1, dy: 1))
                border.lineWidth = 2
                Self.accent.setStroke()
                border.stroke()
            }
        }

        if let mouse = render.mouse {
            drawCrosshair(at: localPoint(fromGlobal: mouse))
            drawHint()
        }
    }

    private func drawSizeLabel(for globalRect: CGRect, localRect: CGRect) {
        let pixels = display.globalRectToPixelRect(globalRect)
        guard !pixels.isNull else { return }
        let text = "\(max(0, Int(pixels.width.rounded()))) × \(max(0, Int(pixels.height.rounded())))"
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.monospacedSystemFont(ofSize: 12, weight: .medium),
            .foregroundColor: NSColor.white,
        ]
        let size = (text as NSString).size(withAttributes: attributes)
        var box = CGRect(x: localRect.minX, y: localRect.maxY + 8, width: size.width + 16, height: size.height + 8)
        if box.maxY > bounds.maxY - 8 {
            box.origin.y = max(bounds.minY + 8, localRect.minY - box.height - 8)
        }
        drawRoundedBox(box)
        (text as NSString).draw(at: CGPoint(x: box.minX + 8, y: box.minY + 4), withAttributes: attributes)
    }

    private func drawCrosshair(at point: CGPoint) {
        // Half-pixel offsets keep the line one physical pixel wide on Retina.
        let x = point.x.rounded() + 0.5
        let y = point.y.rounded() + 0.5
        let path = NSBezierPath()
        path.lineWidth = 1
        path.move(to: CGPoint(x: bounds.minX, y: y))
        path.line(to: CGPoint(x: bounds.maxX, y: y))
        path.move(to: CGPoint(x: x, y: bounds.minY))
        path.line(to: CGPoint(x: x, y: bounds.maxY))
        Self.accent.withAlphaComponent(0.9).setStroke()
        path.stroke()
    }

    private func drawHint() {
        let text = "Drag to select · Return to capture · Esc to cancel"
        let attributes: [NSAttributedString.Key: Any] = [
            .font: NSFont.systemFont(ofSize: 12, weight: .medium),
            .foregroundColor: NSColor.white.withAlphaComponent(0.92),
        ]
        let size = (text as NSString).size(withAttributes: attributes)
        let box = CGRect(x: bounds.minX + 20, y: bounds.minY + 20, width: size.width + 24, height: size.height + 14)
        drawRoundedBox(box)
        (text as NSString).draw(at: CGPoint(x: box.minX + 12, y: box.minY + 7), withAttributes: attributes)
    }

    private func drawRoundedBox(_ rect: CGRect) {
        NSColor.black.withAlphaComponent(0.8).setFill()
        NSBezierPath(roundedRect: rect, xRadius: 8, yRadius: 8).fill()
    }
}
