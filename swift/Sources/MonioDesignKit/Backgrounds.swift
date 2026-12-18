// Backgrounds: behind-window vibrancy and the soft accent blooms.
//
// Ported from Xross `apps/apple/Xross/Shared/DesignSystem/DesignSystem.swift`
// (VisualEffectBackground, AppBackground) and the token table
// `AppBackgroundTokens` in MaterialSystem.swift. Solid base when the person
// chose `solid`, or Reduce Transparency or Increase Contrast is in force.

import AppKit
import SwiftUI

/// Behind-window vibrancy: the desktop shows through, blurred. The host window
/// must be non-opaque with a clear background (see `MonioWindowStyle`).
public struct MonioVisualEffectBackground: NSViewRepresentable {
    public var material: NSVisualEffectView.Material
    public var blendingMode: NSVisualEffectView.BlendingMode

    public init(
        material: NSVisualEffectView.Material = .underWindowBackground,
        blendingMode: NSVisualEffectView.BlendingMode = .behindWindow
    ) {
        self.material = material
        self.blendingMode = blendingMode
    }

    public func makeNSView(context: Context) -> NSVisualEffectView {
        let view = NSVisualEffectView()
        view.material = material
        view.blendingMode = blendingMode
        view.state = .active
        view.isEmphasized = false
        return view
    }

    public func updateNSView(_ nsView: NSVisualEffectView, context: Context) {
        nsView.material = material
        nsView.blendingMode = blendingMode
        nsView.state = .active
    }
}

/// Opacities for the accent blooms. `forceSolid` picks the solid row, which is
/// fainter, because a solid base should not be tinted as strongly.
public struct MonioBloomTokens: Equatable, Sendable {
    public let primary: Double
    public let violet: Double
    public let cyan: Double

    public static func resolve(
        preference: MonioMaterialPreference,
        isDark: Bool,
        forceSolid: Bool
    ) -> MonioBloomTokens {
        let effective: MonioMaterialPreference = forceSolid ? .solid : preference
        switch (effective, isDark) {
        case (.solid, false): return MonioBloomTokens(primary: 0.12, violet: 0.07, cyan: 0.06)
        case (.solid, true): return MonioBloomTokens(primary: 0.18, violet: 0.10, cyan: 0.08)
        case (.balanced, false): return MonioBloomTokens(primary: 0.18, violet: 0.11, cyan: 0.09)
        case (.balanced, true): return MonioBloomTokens(primary: 0.32, violet: 0.21, cyan: 0.15)
        case (.moreGlass, false): return MonioBloomTokens(primary: 0.23, violet: 0.15, cyan: 0.12)
        case (.moreGlass, true): return MonioBloomTokens(primary: 0.39, violet: 0.27, cyan: 0.19)
        }
    }
}

/// The app's ambient background: vibrancy (or solid) with soft accent blooms
/// behind everything. With the `ink` accent the blooms are not drawn at all.
public struct MonioAppBackground: View {
    @Environment(\.monioMaterialPreference) private var preference
    @Environment(\.monioAccessibilitySimulation) private var simulation
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast
    @Environment(\.colorScheme) private var colorScheme

    public var accent: MonioAccent

    public init(accent: MonioAccent = .ink) {
        self.accent = accent
    }

    private var effective: MonioEffectiveAccessibility {
        MonioEffectiveAccessibility(
            simulation: simulation,
            systemReduceTransparency: systemReduceTransparency,
            systemIncreaseContrast: colorSchemeContrast == .increased
        )
    }

    private var isSolidBase: Bool {
        preference == .solid || effective.reduceTransparency || effective.increaseContrast
    }

    private var tokens: MonioBloomTokens {
        MonioBloomTokens.resolve(
            preference: preference,
            isDark: colorScheme == .dark,
            forceSolid: isSolidBase
        )
    }

    /// The accent's tint normalised so `0.10` (every hue) is full strength.
    /// Zero skips the bloom layer entirely.
    private var glow: Double { accent.tint / 0.10 }

    public var body: some View {
        ZStack {
            if isSolidBase {
                MonioTheme.Surface.window
            } else {
                MonioVisualEffectBackground(material: .underWindowBackground)
            }
            if glow > 0 {
                GeometryReader { proxy in
                    let w = proxy.size.width
                    let h = proxy.size.height
                    Circle()
                        .fill(accent.color.opacity(tokens.primary * glow))
                        .frame(width: w * 0.75)
                        .blur(radius: 120)
                        .offset(x: -w * 0.28, y: -h * 0.32)
                    Circle()
                        .fill(accent.color.opacity(tokens.violet * glow))
                        .frame(width: w * 0.65)
                        .blur(radius: 130)
                        .offset(x: w * 0.42, y: h * 0.36)
                    Circle()
                        .fill(accent.color.opacity(tokens.cyan * glow))
                        .frame(width: w * 0.5)
                        .blur(radius: 130)
                        .offset(x: w * 0.15, y: h * 0.55)
                }
            }
        }
        .ignoresSafeArea()
    }
}
