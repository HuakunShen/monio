// Components: card, section, pill, buttons, bar chrome, status dots.
//
// Ported from Xross `DesignSystem.swift` (Card, SectionBlock, Pill, BrandButtonStyle,
// SoftButtonStyle, StatusDot) and `FloatingBarChrome.swift` (BarChrome, CircleButton,
// PulsingDot). Xross-only types (device status grades, page scaffolds, drag
// handles, QR codes, accent preference box) were left behind.

import SwiftUI

/// A rounded surface that groups content. The fundamental container.
public struct MonioCard<Content: View>: View {
    public var padding: CGFloat
    public var cornerRadius: CGFloat
    public var highlighted: Bool
    @ViewBuilder public var content: Content

    public init(
        padding: CGFloat = MonioTheme.Spacing.md,
        cornerRadius: CGFloat = MonioTheme.Radius.lg,
        highlighted: Bool = false,
        @ViewBuilder content: () -> Content
    ) {
        self.padding = padding
        self.cornerRadius = cornerRadius
        self.highlighted = highlighted
        self.content = content()
    }

    public var body: some View {
        content
            .padding(padding)
            .frame(maxWidth: .infinity, alignment: .leading)
            .monioSurface(role: .content, cornerRadius: cornerRadius)
            .overlay {
                if highlighted {
                    RoundedRectangle(cornerRadius: cornerRadius, style: .continuous)
                        .strokeBorder(MonioTheme.Brand.blue.opacity(0.55), lineWidth: 1.5)
                }
            }
    }
}

/// A small uppercase eyebrow heading followed by content.
public struct MonioSection<Content: View>: View {
    public var title: String
    public var systemImage: String?
    @ViewBuilder public var content: Content

    public init(
        _ title: String,
        systemImage: String? = nil,
        @ViewBuilder content: () -> Content
    ) {
        self.title = title
        self.systemImage = systemImage
        self.content = content()
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            HStack(spacing: MonioTheme.Spacing.xs) {
                if let systemImage {
                    Image(systemName: systemImage)
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(MonioTheme.Brand.blue)
                }
                Text(title.uppercased())
                    .font(.caption.weight(.semibold))
                    .tracking(0.6)
                    .foregroundStyle(.secondary)
            }
            content
        }
    }
}

/// A tinted status label.
public struct MonioPill: View {
    public var text: String
    public var systemImage: String?
    public var tint: Color

    public init(_ text: String, systemImage: String? = nil, tint: Color = MonioTheme.Brand.blue) {
        self.text = text
        self.systemImage = systemImage
        self.tint = tint
    }

    public var body: some View {
        HStack(spacing: 4) {
            if let systemImage {
                Image(systemName: systemImage)
            }
            Text(text)
        }
        .font(.caption.weight(.semibold))
        .padding(.vertical, 4)
        .padding(.horizontal, 9)
        .foregroundStyle(tint)
        .background(tint.opacity(0.14), in: Capsule())
    }
}

/// `.brand` is the filled primary action; `.soft` is the outlined secondary.
public struct MonioButtonStyle: ButtonStyle {
    public enum Kind: Sendable {
        case brand
        case soft
    }

    public var kind: Kind
    public var fullWidth: Bool

    @Environment(\.isEnabled) private var isEnabled
    @Environment(\.colorScheme) private var colorScheme

    /// Resolved from the SwiftUI colour scheme, not from `Color.primary`: inside the Liquid Glass path the label's
    /// text came out black on a dark window (offscreen render, dark appearance), while its icon stayed light.
    private var softLabelColor: Color {
        if !isEnabled {
            return colorScheme == .dark ? Color.white.opacity(0.45) : Color.black.opacity(0.45)
        }
        return colorScheme == .dark ? Color.white.opacity(0.92) : Color.black.opacity(0.85)
    }

    public init(kind: Kind, fullWidth: Bool = false) {
        self.kind = kind
        self.fullWidth = fullWidth
    }

    @ViewBuilder
    public func makeBody(configuration: Configuration) -> some View {
        let label = configuration.label
            .font(.callout.weight(kind == .brand ? .semibold : .medium))
            .lineLimit(1)
            .minimumScaleFactor(0.7)
            .padding(.vertical, kind == .brand ? 10 : 9)
            .padding(.horizontal, kind == .brand ? 18 : 16)
            .frame(maxWidth: fullWidth ? .infinity : nil)
            .scaleEffect(configuration.isPressed ? 0.97 : 1)
            .animation(.spring(response: 0.3, dampingFraction: 0.7), value: configuration.isPressed)
            .contentShape(Rectangle())

        switch kind {
        case .brand:
            label
                .foregroundStyle(isEnabled ? Color.white : Color.secondary)
                .background {
                    RoundedRectangle(cornerRadius: MonioTheme.Radius.md, style: .continuous)
                        .fill(isEnabled
                            ? AnyShapeStyle(MonioTheme.Brand.gradient)
                            : AnyShapeStyle(Color.secondary.opacity(0.16)))
                }
                .shadow(color: MonioTheme.Brand.blue.opacity(isEnabled ? 0.3 : 0), radius: 8, x: 0, y: 4)
        case .soft:
            label
                .foregroundStyle(softLabelColor)
                .monioSurface(role: .interactive, cornerRadius: MonioTheme.Radius.md, interactive: true)
        }
    }
}

extension ButtonStyle where Self == MonioButtonStyle {
    public static var brand: MonioButtonStyle { MonioButtonStyle(kind: .brand) }
    public static var soft: MonioButtonStyle { MonioButtonStyle(kind: .soft) }
}

/// A floating bar's background and padding. Wrap a bar's contents in it.
public struct MonioBarChrome<Content: View>: View {
    @ViewBuilder public var content: Content

    public init(@ViewBuilder content: () -> Content) {
        self.content = content()
    }

    public var body: some View {
        HStack(spacing: MonioTheme.Spacing.xs) {
            content
        }
            .padding(.horizontal, MonioTheme.Spacing.sm)
            .padding(.vertical, MonioTheme.Spacing.xs)
            .monioSurface(role: .pane, cornerRadius: 16)
    }
}

/// A small round icon button for a bar.
public struct MonioCircleButton: View {
    public let systemImage: String
    public let help: String
    public let action: () -> Void

    public init(systemImage: String, help: String, action: @escaping () -> Void) {
        self.systemImage = systemImage
        self.help = help
        self.action = action
    }

    public var body: some View {
        Button(action: action) {
            Image(systemName: systemImage)
                .font(.system(size: 12, weight: .semibold))
                .frame(width: 26, height: 26)
                .background(Color.primary.opacity(0.08), in: Circle())
                .contentShape(Circle())
        }
        .buttonStyle(.plain)
        .help(help)
    }
}

/// A round status dot. With `pulsing`, a ring expands and fades.
public struct MonioStatusDot: View {
    public var color: Color
    public var pulsing: Bool
    @State private var animate = false

    public init(color: Color, pulsing: Bool = false) {
        self.color = color
        self.pulsing = pulsing
    }

    public var body: some View {
        Circle()
            .fill(color)
            .frame(width: 9, height: 9)
            .overlay(
                Circle()
                    .stroke(color.opacity(0.35), lineWidth: pulsing && animate ? 7 : 0)
            )
            .animation(pulsing ? .easeOut(duration: 1.1).repeatForever(autoreverses: false) : .default, value: animate)
            .onAppear { if pulsing { animate = true } }
    }
}

/// A red recording dot that fades in and out.
public struct MonioPulsingDot: View {
    public var color: Color
    @State private var faded = false

    public init(color: Color = .red) {
        self.color = color
    }

    public var body: some View {
        Circle()
            .fill(color)
            .frame(width: 10, height: 10)
            .opacity(faded ? 0.35 : 1)
            .animation(.easeInOut(duration: 0.9).repeatForever(autoreverses: true), value: faded)
            .onAppear { faded = true }
    }
}
