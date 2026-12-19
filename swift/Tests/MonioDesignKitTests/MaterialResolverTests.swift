import XCTest
@testable import MonioDesignKit

/// The resolver truth table. The expected rules are written out here from the
/// source the kit was ported from (`apps/apple/Xross/Shared/DesignSystem/MaterialSystem.swift`,
/// lines 26-48):
///
/// 1. Reduce Transparency, Increase Contrast, or the `solid` preference -> solid.
/// 2. A control (role `.interactive` or `interactive == true`) on a glass-capable OS:
///    `balanced` -> regular glass, `moreGlass` -> clear glass.
/// 3. Otherwise `moreGlass` -> thin material.
/// 4. Otherwise regular material.
final class MaterialResolverTests: XCTestCase {
    private func expectedStyle(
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

    func testFullTruthTableOverEveryCombination() {
        var checked = 0
        for preference in MonioMaterialPreference.allCases {
            for role in MonioMaterialRole.allCases {
                for interactive in [false, true] {
                    for supportsGlass in [false, true] {
                        for reduceTransparency in [false, true] {
                            for increaseContrast in [false, true] {
                                let actual = MonioMaterialStyleResolver.resolve(
                                    preference: preference,
                                    role: role,
                                    interactive: interactive,
                                    supportsGlass: supportsGlass,
                                    reduceTransparency: reduceTransparency,
                                    increaseContrast: increaseContrast
                                )
                                let expected = expectedStyle(
                                    preference: preference,
                                    role: role,
                                    interactive: interactive,
                                    supportsGlass: supportsGlass,
                                    reduceTransparency: reduceTransparency,
                                    increaseContrast: increaseContrast
                                )
                                XCTAssertEqual(
                                    actual, expected,
                                    "pref=\(preference) role=\(role) interactive=\(interactive) glass=\(supportsGlass) rt=\(reduceTransparency) ic=\(increaseContrast)"
                                )
                                checked += 1
                            }
                        }
                    }
                }
            }
        }
        XCTAssertEqual(checked, 3 * 4 * 2 * 2 * 2 * 2)
    }

    func testSpelledOutRows() {
        // balanced control, glass available: regular glass
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .balanced, role: .interactive, interactive: true, supportsGlass: true, reduceTransparency: false, increaseContrast: false), .regularGlass)
        // moreGlass control, glass available: clear glass
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .moreGlass, role: .interactive, interactive: true, supportsGlass: true, reduceTransparency: false, increaseContrast: false), .clearGlass)
        // moreGlass content, glass available: thin material (glass is for controls only)
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .moreGlass, role: .content, interactive: false, supportsGlass: true, reduceTransparency: false, increaseContrast: false), .thinMaterial)
        // balanced control on an older OS: regular material fallback
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .balanced, role: .interactive, interactive: true, supportsGlass: false, reduceTransparency: false, increaseContrast: false), .regularMaterial)
        // Reduce Transparency beats everything
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .moreGlass, role: .interactive, interactive: true, supportsGlass: true, reduceTransparency: true, increaseContrast: false), .solid)
        // Increase Contrast beats everything
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .balanced, role: .pane, interactive: false, supportsGlass: true, reduceTransparency: false, increaseContrast: true), .solid)
        // Solid preference is always solid
        XCTAssertEqual(MonioMaterialStyleResolver.resolve(preference: .solid, role: .interactive, interactive: true, supportsGlass: true, reduceTransparency: false, increaseContrast: false), .solid)
    }

    func testCardLiftOnlyForLightContentCards() {
        XCTAssertEqual(MonioSurfaceTokens.cardLift(role: .content, isDark: false), 0.6)
        XCTAssertEqual(MonioSurfaceTokens.cardLift(role: .content, isDark: true), 0)
        XCTAssertEqual(MonioSurfaceTokens.cardLift(role: .pane, isDark: false), 0)
        XCTAssertEqual(MonioSurfaceTokens.cardShadowOpacity(role: .content, isDark: false), 0.06)
        XCTAssertEqual(MonioSurfaceTokens.cardShadowOpacity(role: .content, isDark: true), 0)
    }
}
