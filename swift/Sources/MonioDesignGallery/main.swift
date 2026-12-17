// monio-design-gallery: one window showing every MonioDesignKit component.
//
// Flags (for screenshots and smoke runs):
//   --appearance light|dark   window appearance at launch (default light)
//   --print-window-id         print the CGWindowID-compatible window number, then keep running
//   --auto-quit-seconds N     terminate after N seconds
//   --render-png PATH         render offscreen to PNG and exit (no window)
//
// In-window controls switch the material preference, simulate Reduce
// Transparency and Increase Contrast (kit overrides, not system settings), and
// switch appearance. Nothing here changes a system setting.

import AppKit
import SwiftUI
import MonioDesignKit

struct GalleryOptions {
    var appearance: String = "light"
    var printWindowID = false
    var autoQuitSeconds: Double?
    /// Offscreen render to this PNG path, with no window. Fallback when
    /// window capture is refused. Vibrancy does not render offscreen.
    var renderPNG: String?

    static func parse(_ args: [String]) -> GalleryOptions {
        var options = GalleryOptions()
        var index = 1
        while index < args.count {
            switch args[index] {
            case "--appearance":
                if index + 1 < args.count, ["light", "dark"].contains(args[index + 1]) {
                    options.appearance = args[index + 1]
                    index += 1
                }
            case "--render-png":
                if index + 1 < args.count {
                    options.renderPNG = args[index + 1]
                    index += 1
                }
            case "--print-window-id":
                options.printWindowID = true
            case "--auto-quit-seconds":
                if index + 1 < args.count, let seconds = Double(args[index + 1]) {
                    options.autoQuitSeconds = seconds
                    index += 1
                }
            default:
                break
            }
            index += 1
        }
        return options
    }
}

/// Sets the hosting window's appearance so the NSVisualEffectView follows it.
struct WindowAppearance: NSViewRepresentable {
    var dark: Bool

    func makeNSView(context: Context) -> NSView { NSView() }

    func updateNSView(_ nsView: NSView, context: Context) {
        nsView.window?.appearance = NSAppearance(named: dark ? .darkAqua : .aqua)
    }
}

@MainActor
enum GalleryState {
    /// Keeps the HUD panel alive after the button action returns.
    static var hud: MonioHUDPanel?
}

struct GalleryRoot: View {
    @State private var preference: MonioMaterialPreference = .balanced
    @State private var simulateReduceTransparency = false
    @State private var simulateIncreaseContrast = false
    @State private var dark: Bool
    @State private var accent: MonioAccent = .ink

    init(startDark: Bool) {
        _dark = State(initialValue: startDark)
    }

    var body: some View {
        ZStack {
            MonioAppBackground(accent: accent)
            ScrollView {
                VStack(alignment: .leading, spacing: MonioTheme.Spacing.lg) {
                    header
                    controls
                    tokens
                    MonioSection("Cards", systemImage: "rectangle.on.rectangle") {
                        HStack(alignment: .top, spacing: MonioTheme.Spacing.md) {
                            MonioCard {
                                Text("Content card").font(.headline)
                                Text("Primary text on a material card. Background colour should stay visible without competing with the words.")
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                            }
                            MonioCard(highlighted: true) {
                                Text("Highlighted card").font(.headline)
                                Text("Accent outline marks the selected item.")
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                            }
                        }
                    }
                    MonioSection("Buttons", systemImage: "hand.tap") {
                        HStack(spacing: MonioTheme.Spacing.sm) {
                            Button("Brand action") {}.buttonStyle(.brand)
                            Button("Disabled brand") {}.buttonStyle(.brand).disabled(true)
                            Button("Soft action") {}.buttonStyle(.soft)
                            Button("Disabled soft") {}.buttonStyle(.soft).disabled(true)
                        }
                    }
                    MonioSection("Pills and status", systemImage: "tag") {
                        HStack(spacing: MonioTheme.Spacing.sm) {
                            MonioPill("Connected", systemImage: "checkmark.circle", tint: .green)
                            MonioPill("Degraded", systemImage: "exclamationmark.triangle", tint: .orange)
                            MonioPill("Brand")
                            MonioStatusDot(color: .green, pulsing: true)
                            MonioStatusDot(color: .secondary)
                        }
                    }
                    MonioSection("Floating bar", systemImage: "record.circle") {
                        MonioBarChrome {
                            MonioCircleButton(systemImage: "pause.fill", help: "Pause") {}
                            MonioPulsingDot()
                            Text("00:12").font(.system(.body, design: .monospaced))
                            Spacer(minLength: MonioTheme.Spacing.md)
                            MonioCircleButton(systemImage: "stop.fill", help: "Stop") {}
                        }
                        .frame(maxWidth: 360)
                    }
                    MonioSection("HUD panel", systemImage: "rectangle.inset.filled") {
                        Button("Show HUD sample") { showHUD() }
                            .buttonStyle(.soft)
                        Text("Opens a borderless, non-activating panel with a rounded mask on its blur. The panel is a separate window, so it is not in this screenshot.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(MonioTheme.Spacing.lg)
            }
        }
        .background(WindowAppearance(dark: dark))
        .monioMaterialPreference(preference)
        .monioAccessibilitySimulation(
            reduceTransparency: simulateReduceTransparency ? true : nil,
            increaseContrast: simulateIncreaseContrast ? true : nil
        )
        .preferredColorScheme(dark ? .dark : .light)
        .frame(minWidth: 820, minHeight: 700)
    }

    private var header: some View {
        HStack(alignment: .firstTextBaseline, spacing: MonioTheme.Spacing.sm) {
            Text("Monio Design Kit").font(.title.weight(.bold))
            Spacer()
            MonioPill(MonioGlassSupport.isAvailable ? "Liquid Glass" : "Materials fallback",
                      systemImage: "sparkles")
        }
    }

    private var controls: some View {
        MonioCard {
            HStack {
                Text("Material").frame(width: 120, alignment: .leading)
                Picker("Material", selection: $preference) {
                    Text("Solid").tag(MonioMaterialPreference.solid)
                    Text("Balanced").tag(MonioMaterialPreference.balanced)
                    Text("More glass").tag(MonioMaterialPreference.moreGlass)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }
            HStack {
                Text("Appearance").frame(width: 120, alignment: .leading)
                Picker("Appearance", selection: $dark) {
                    Text("Light").tag(false)
                    Text("Dark").tag(true)
                }
                .pickerStyle(.segmented)
                .labelsHidden()
            }
            Toggle("Simulate Reduce Transparency", isOn: $simulateReduceTransparency)
            Toggle("Simulate Increase Contrast", isOn: $simulateIncreaseContrast)
            Text("Simulation overrides the system value inside the kit only. Off means follow the system.")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private var tokens: some View {
        MonioSection("Tokens", systemImage: "circle.grid.2x2") {
            HStack(spacing: MonioTheme.Spacing.sm) {
                ForEach(MonioAccent.allCases) { swatch in
                    Button {
                        accent = swatch
                    } label: {
                        VStack(spacing: 4) {
                            Circle()
                                .fill(swatch.color)
                                .frame(width: 22, height: 22)
                                .overlay(Circle().strokeBorder(Color.primary.opacity(accent == swatch ? 0.9 : 0.15), lineWidth: accent == swatch ? 2 : 1))
                            Text(swatch.title).font(.caption2).foregroundStyle(.secondary)
                        }
                    }
                    .buttonStyle(.plain)
                }
            }
            HStack(spacing: MonioTheme.Spacing.sm) {
                ForEach(Array([MonioTheme.Spacing.xxs, MonioTheme.Spacing.xs, MonioTheme.Spacing.md, MonioTheme.Spacing.lg].enumerated()), id: \.offset) { _, value in
                    RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous)
                        .fill(Color.primary.opacity(0.25))
                        .frame(width: value * 2, height: 18)
                }
                Spacer()
                Text("Spacing 4 / 8 / 16 / 24 · radius 8 / 12 / 18 / 26").font(.caption).foregroundStyle(.secondary)
            }
        }
    }
}

@MainActor
func showHUD() {
    let hud = MonioHUDPanel(contentSize: NSSize(width: 260, height: 64))
    let label = NSTextField(labelWithString: "Recording 00:12")
    label.font = .monospacedDigitSystemFont(ofSize: 13, weight: .medium)
    label.textColor = .labelColor
    label.frame = NSRect(x: 16, y: 22, width: 228, height: 20)
    let container = NSView(frame: NSRect(x: 0, y: 0, width: 260, height: 64))
    container.addSubview(label)
    hud.setContent(container)
    if let screen = NSScreen.main {
        let origin = NSPoint(x: screen.visibleFrame.midX - 130, y: screen.visibleFrame.maxY - 120)
        hud.setFrameOrigin(origin)
    }
    hud.showWithoutActivating()
    GalleryState.hud = hud
}

@MainActor
func renderGalleryPNG(_ options: GalleryOptions, to path: String) -> Bool {
    // An offscreen window that is never ordered front: no screen capture
    // permission is needed, because this process draws its own views into a
    // bitmap. ImageRenderer was tried first and produced a placeholder image.
    // Tall enough that the whole scroll content is in the bitmap.
    let size = NSSize(width: 880, height: 1500)
    let window = NSWindow(
        contentRect: NSRect(origin: .zero, size: size),
        styleMask: [.titled, .fullSizeContentView],
        backing: .buffered,
        defer: false
    )
    MonioWindowStyle.apply(to: window)
    window.appearance = NSAppearance(named: options.appearance == "dark" ? .darkAqua : .aqua)
    let hosting = NSHostingView(rootView: GalleryRoot(startDark: options.appearance == "dark"))
    hosting.frame = NSRect(origin: .zero, size: size)
    window.contentView = hosting
    hosting.layoutSubtreeIfNeeded()
    guard let rep = hosting.bitmapImageRepForCachingDisplay(in: hosting.bounds) else { return false }
    hosting.cacheDisplay(in: hosting.bounds, to: rep)
    guard let data = rep.representation(using: .png, properties: [:]) else { return false }
    do {
        try data.write(to: URL(fileURLWithPath: path))
        return true
    } catch {
        return false
    }
}

@MainActor
func runGallery(_ options: GalleryOptions) {
    if let path = options.renderPNG {
        let ok = renderGalleryPNG(options, to: path)
        print(ok ? "rendered \(path)" : "render failed")
        exit(ok ? 0 : 1)
    }
    let app = NSApplication.shared
    app.setActivationPolicy(.regular)

    let window = NSWindow(
        contentRect: NSRect(x: 0, y: 0, width: 880, height: 1000),
        styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
        backing: .buffered,
        defer: false
    )
    window.title = "Monio Design Gallery"
    window.isReleasedWhenClosed = false
    window.minSize = NSSize(width: 820, height: 700)
    MonioWindowStyle.apply(to: window)
    window.appearance = NSAppearance(named: options.appearance == "dark" ? .darkAqua : .aqua)
    window.contentView = NSHostingView(rootView: GalleryRoot(startDark: options.appearance == "dark"))
    window.center()
    window.makeKeyAndOrderFront(nil)
    app.activate(ignoringOtherApps: true)

    if options.printWindowID {
        print(window.windowNumber)
        fflush(stdout)
    }
    if let seconds = options.autoQuitSeconds {
        DispatchQueue.main.asyncAfter(deadline: .now() + seconds) {
            NSApplication.shared.terminate(nil)
        }
    }
    app.run()
}

MainActor.assumeIsolated {
    runGallery(GalleryOptions.parse(CommandLine.arguments))
}
