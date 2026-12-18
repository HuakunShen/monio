// MaterialSystem: which surface a view draws, and how it degrades.
//
// Ported from Xross `apps/apple/Xross/Shared/DesignSystem/MaterialSystem.swift`
// (MaterialStyleResolver, SurfaceContrastTokens, the xrossSurface modifier and
// its #available(macOS 26) Liquid Glass ladder). The resolver is pure so the
// whole decision table is unit-tested without a window.
//
// Two differences from the source, both deliberate:
// - The resolver takes `interactive` as a plain input and treats a
//   `.interactive` role as interactive too. The source keyed glass only on the
//   role; a caller that marks a control with the flag alone now gets glass.
// - Reduce Transparency and Increase Contrast can be *simulated* through
//   `monioAccessibilitySimulation`, so the gallery can show the solid path
//   without touching system settings. `nil` means "use the system value".

import SwiftUI

/// The person's material choice. `solid` is always opaque.
public enum MonioMaterialPreference: String, CaseIterable, Sendable {
    case solid
    case balanced
    case moreGlass
}

/// What a surface is for. Only `.interactive` changes the resolved style on
/// its own; the others change card lift and shadow.
public enum MonioMaterialRole: CaseIterable, Sendable {
    case content
    case pane
    case field
    case interactive
}

public enum MonioResolvedMaterial: Equatable, Sendable {
    case solid
    case regularMaterial
    case thinMaterial
    case regularGlass
    case clearGlass
}

public enum MonioMaterialStyleResolver {
    /// The decision table. Solid wins for Reduce Transparency, Increase Contrast
    /// and the `solid` preference. Otherwise a control on a glass-capable OS gets
    /// glass (regular for `balanced`, clear for `moreGlass`); everything else gets
    /// a material, thin for `moreGlass` and regular for `balanced`.
    public static func resolve(
        preference: MonioMaterialPreference,
        role: MonioMaterialRole,
        interactive: Bool,
        supportsGlass: Bool,
        reduceTransparency: Bool,
        increaseContrast: Bool
    ) -> MonioResolvedMaterial {
        if reduceTransparency || increaseContrast || preference == .solid {
            return .solid
        }
        let isControl = interactive || role == .interactive
        if isControl && supportsGlass {
            switch preference {
            case .balanced: return .regularGlass
            case .moreGlass: return .clearGlass
            case .solid: return .solid
            }
        }
        if preference == .moreGlass {
            return .thinMaterial
        }
        return .regularMaterial
    }
}

/// Light-mode lift and shadow for content cards. On a light window the regular
/// material is nearly the same grey as the ground, so a card needs a white wash
/// to show an edge; dark mode relies on the hairline instead.
public enum MonioSurfaceTokens {
    public static func cardLift(role: MonioMaterialRole, isDark: Bool) -> Double {
        guard role == .content, !isDark else { return 0 }
        return 0.6
    }

    public static func cardShadowOpacity(role: MonioMaterialRole, isDark: Bool) -> Double {
        guard role == .content, !isDark else { return 0 }
        return 0.06
    }
}

/// True when the running OS has the macOS 26 Liquid Glass API.
public enum MonioGlassSupport {
    public static var isAvailable: Bool {
        if #available(macOS 26.0, *) {
            return true
        }
        return false
    }
}

/// Accessibility overrides for the kit. `nil` means "use the system value".
public struct MonioAccessibilitySimulation: Equatable, Sendable {
    public var reduceTransparency: Bool?
    public var increaseContrast: Bool?

    public init(reduceTransparency: Bool? = nil, increaseContrast: Bool? = nil) {
        self.reduceTransparency = reduceTransparency
        self.increaseContrast = increaseContrast
    }
}

/// The values a kit view acts on, after simulation is applied.
struct MonioEffectiveAccessibility: Equatable {
    let reduceTransparency: Bool
    let increaseContrast: Bool

    init(simulation: MonioAccessibilitySimulation, systemReduceTransparency: Bool, systemIncreaseContrast: Bool) {
        reduceTransparency = simulation.reduceTransparency ?? systemReduceTransparency
        increaseContrast = simulation.increaseContrast ?? systemIncreaseContrast
    }
}

private struct MonioMaterialPreferenceKey: EnvironmentKey {
    static let defaultValue: MonioMaterialPreference = .balanced
}

private struct MonioAccessibilitySimulationKey: EnvironmentKey {
    static let defaultValue = MonioAccessibilitySimulation()
}

extension EnvironmentValues {
    public var monioMaterialPreference: MonioMaterialPreference {
        get { self[MonioMaterialPreferenceKey.self] }
        set { self[MonioMaterialPreferenceKey.self] = newValue }
    }

    public var monioAccessibilitySimulation: MonioAccessibilitySimulation {
        get { self[MonioAccessibilitySimulationKey.self] }
        set { self[MonioAccessibilitySimulationKey.self] = newValue }
    }
}

extension View {
    /// Sets the material preference for every surface beneath this view.
    public func monioMaterialPreference(_ preference: MonioMaterialPreference) -> some View {
        environment(\.monioMaterialPreference, preference)
    }

    /// Forces Reduce Transparency and/or Increase Contrast for the subtree.
    /// Pass `nil` (the default) to follow the system.
    public func monioAccessibilitySimulation(
        reduceTransparency: Bool? = nil,
        increaseContrast: Bool? = nil
    ) -> some View {
        environment(\.monioAccessibilitySimulation, MonioAccessibilitySimulation(
            reduceTransparency: reduceTransparency,
            increaseContrast: increaseContrast
        ))
    }
}

private struct MonioSurfaceModifier: ViewModifier {
    let role: MonioMaterialRole
    let cornerRadius: CGFloat
    let tint: Color?
    let interactive: Bool

    @Environment(\.monioMaterialPreference) private var preference
    @Environment(\.monioAccessibilitySimulation) private var simulation
    @Environment(\.accessibilityReduceTransparency) private var systemReduceTransparency
    @Environment(\.colorSchemeContrast) private var colorSchemeContrast
    @Environment(\.colorScheme) private var colorScheme

    private var effective: MonioEffectiveAccessibility {
        MonioEffectiveAccessibility(
            simulation: simulation,
            systemReduceTransparency: systemReduceTransparency,
            systemIncreaseContrast: colorSchemeContrast == .increased
        )
    }

    private var resolved: MonioResolvedMaterial {
        MonioMaterialStyleResolver.resolve(
            preference: preference,
            role: role,
            interactive: interactive,
            supportsGlass: MonioGlassSupport.isAvailable,
            reduceTransparency: effective.reduceTransparency,
            increaseContrast: effective.increaseContrast
        )
    }

    private var isDark: Bool { colorScheme == .dark }

    private var shape: RoundedRectangle {
        RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
    }

    private func materialFill(_ material: Material) -> some View {
        ZStack {
            shape.fill(material)
            shape.fill(Color.white.opacity(MonioSurfaceTokens.cardLift(role: role, isDark: isDark)))
        }
    }

    @ViewBuilder
    func body(content: Content) -> some View {
        switch resolved {
        case .solid:
            content
                .background(tint ?? MonioTheme.Surface.control, in: shape)
                .overlay(shape.strokeBorder(MonioTheme.Surface.hairline, lineWidth: 1))
        case .regularMaterial:
            content
                .background { materialFill(.regularMaterial) }
                .overlay(shape.strokeBorder(MonioTheme.Surface.hairline, lineWidth: 1))
                .shadow(color: .black.opacity(MonioSurfaceTokens.cardShadowOpacity(role: role, isDark: isDark)), radius: 1.5, y: 1)
        case .thinMaterial:
            content
                .background { materialFill(.thinMaterial) }
                .overlay(shape.strokeBorder(MonioTheme.Surface.hairline, lineWidth: 1))
                .shadow(color: .black.opacity(MonioSurfaceTokens.cardShadowOpacity(role: role, isDark: isDark)), radius: 1.5, y: 1)
        case .regularGlass:
            if #available(macOS 26.0, *) {
                regularGlass(content: content)
            } else {
                content
                    .background(.regularMaterial, in: shape)
                    .overlay(shape.strokeBorder(MonioTheme.Surface.hairline, lineWidth: 1))
            }
        case .clearGlass:
            if #available(macOS 26.0, *) {
                clearGlass(content: content)
            } else {
                content
                    .background(.thinMaterial, in: shape)
                    .overlay(shape.strokeBorder(MonioTheme.Surface.hairline, lineWidth: 1))
            }
        }
    }

    @available(macOS 26.0, *)
    private func regularGlass(content: Content) -> some View {
        content
            .glassEffect(configuredGlass(base: .regular), in: shape)
            .overlay(
                shape.strokeBorder(Color.white.opacity(isDark ? 0.14 : 0.24), lineWidth: 0.75)
            )
    }

    @available(macOS 26.0, *)
    private func clearGlass(content: Content) -> some View {
        content
            .background(
                isDark ? Color.black.opacity(0.18) : Color.white.opacity(0.10),
                in: shape
            )
            .glassEffect(configuredGlass(base: .clear), in: shape)
            .overlay(
                shape.strokeBorder(Color.white.opacity(isDark ? 0.18 : 0.30), lineWidth: 0.75)
            )
    }

    @available(macOS 26.0, *)
    private func configuredGlass(base: Glass) -> Glass {
        var result = base
        if let tint {
            result = result.tint(tint)
        }
        if interactive {
            result = result.interactive()
        }
        return result
    }
}

extension View {
    /// The kit's one surface: a translucent or solid rounded fill, chosen by
    /// `MonioMaterialStyleResolver` from the preference and accessibility state.
    public func monioSurface(
        role: MonioMaterialRole = .content,
        cornerRadius: CGFloat = MonioTheme.Radius.lg,
        tint: Color? = nil,
        interactive: Bool = false
    ) -> some View {
        modifier(MonioSurfaceModifier(
            role: role,
            cornerRadius: cornerRadius,
            tint: tint,
            interactive: interactive
        ))
    }
}
