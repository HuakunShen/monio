// MonioTheme: spacing, radius, brand colour and accent tokens.
//
// Ported from Xross `apps/apple/Xross/Shared/DesignSystem/DesignSystem.swift`
// (Theme enum, brand palette, semantic surfaces) and `AccentPalette.swift`
// (the six-row accent table, here with the eight rows the Xross table gained
// later: ink, graphite, slate, blue, indigo, teal, amber, rose). Names are
// Monio's; no Xross-only types came across.

import AppKit
import SwiftUI

public enum MonioTheme {
    public enum Spacing {
        public static let xxs: CGFloat = 4
        public static let xs: CGFloat = 8
        public static let sm: CGFloat = 12
        public static let md: CGFloat = 16
        public static let lg: CGFloat = 24
        public static let xl: CGFloat = 32
        public static let xxl: CGFloat = 48
    }

    public enum Radius {
        public static let sm: CGFloat = 8
        public static let md: CGFloat = 12
        public static let lg: CGFloat = 18
        public static let xl: CGFloat = 26
        public static let pill: CGFloat = 999
    }

    /// Maximum width for reading-optimised panes.
    public static let contentMaxWidth: CGFloat = 860

    /// Brand identity colours. These do not move with the chosen accent.
    public enum Brand {
        public static let blue = Color(red: 0.18, green: 0.57, blue: 0.78)
        public static let violet = Color(red: 0.31, green: 0.42, blue: 0.95)
        public static let cyan = Color(red: 0.18, green: 0.70, blue: 0.92)

        public static var gradient: LinearGradient {
            LinearGradient(colors: [blue, violet], startPoint: .topLeading, endPoint: .bottomTrailing)
        }
    }

    /// Semantic AppKit-backed colours, so a kit view follows the system.
    public enum Surface {
        public static var window: Color { Color(nsColor: .windowBackgroundColor) }
        public static var control: Color { Color(nsColor: .controlBackgroundColor) }
        public static var hairline: Color { Color(nsColor: .separatorColor) }
    }
}

/// The colour a person chooses for the things an app highlights.
///
/// Six authored rows plus two neutrals. `ink` is the colourless default:
/// near-black on light, near-white on dark. Every light value is dark enough to
/// carry white text and every dark value pale enough to carry near-black, which
/// is why `MonioAccent.color` is dynamic rather than one fixed colour.
public enum MonioAccent: String, CaseIterable, Identifiable, Sendable {
    case ink
    case graphite
    case slate
    case blue
    case indigo
    case teal
    case amber
    case rose

    public var id: String { rawValue }

    /// How much colour the ambient background carries. `0` draws no blooms.
    public var tint: Double {
        switch self {
        case .ink, .graphite: 0
        case .slate: 0.06
        case .blue, .indigo, .teal, .amber, .rose: 0.10
        }
    }

    /// `(light, dark)` as `#RRGGBB`. Strings, so a table check can read them.
    public var hex: (light: String, dark: String) {
        switch self {
        case .ink: ("#1A1A1A", "#F2F2F2")
        case .graphite: ("#4A5560", "#A9B4C0")
        case .slate: ("#4A5A6B", "#9DB0C4")
        case .blue: ("#0A7CFF", "#5EA1FF")
        case .indigo: ("#4B4ACF", "#9B9AFF")
        case .teal: ("#00706B", "#5FD6CE")
        case .amber: ("#8A5A00", "#F5BE55")
        case .rose: ("#B02352", "#FF8FB0")
        }
    }

    public var title: String {
        switch self {
        case .ink: "Ink"
        case .graphite: "Graphite"
        case .slate: "Slate"
        case .blue: "Blue"
        case .indigo: "Indigo"
        case .teal: "Teal"
        case .amber: "Amber"
        case .rose: "Rose"
        }
    }

    /// The accent, resolved per appearance.
    public var color: Color {
        let table = hex
        return Color(nsColor: NSColor(name: nil) { appearance in
            let dark = appearance.bestMatch(from: [.aqua, .darkAqua]) == .darkAqua
            return MonioColorHex.color(dark ? table.dark : table.light)
        })
    }
}

/// `#RRGGBB` to NSColor. A malformed entry falls back to a clearly wrong blue
/// rather than black, so a bad table value is visible in a screenshot.
enum MonioColorHex {
    static func color(_ hex: String) -> NSColor {
        let body = hex.hasPrefix("#") ? String(hex.dropFirst()) : hex
        guard body.count == 6, let value = UInt32(body, radix: 16) else {
            return NSColor(srgbRed: 1, green: 0, blue: 1, alpha: 1)
        }
        return NSColor(
            srgbRed: Double((value >> 16) & 0xFF) / 255,
            green: Double((value >> 8) & 0xFF) / 255,
            blue: Double(value & 0xFF) / 255,
            alpha: 1
        )
    }
}
