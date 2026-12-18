# MonioDesignKit

Glass and material components for Monio Studio and demo apps (UI-1). macOS 13+,
SwiftUI and AppKit, no dependency on other Monio targets.

Ported from Xross `apps/apple/Xross/Shared/DesignSystem/` (MaterialSystem,
DesignSystem, FloatingBarChrome, AccentPalette), the HUD recipe in
`Features/Capture/Scroll/ScrollCaptureHUD.swift`, and the window setup in
`App/XrossApp.swift`. Names are Monio's; Xross-only types were not carried over.

## What is in it

- `MonioTheme`: spacing, radius, brand colours, `MonioAccent` (eight presets, dynamic per appearance).
- `MonioMaterialStyleResolver`: pure decision table (preference, role, interactive, glass support, Reduce Transparency, Increase Contrast).
- `.monioSurface(role:cornerRadius:tint:interactive:)`: Liquid Glass on macOS 26+, `.regularMaterial` / `.thinMaterial` / solid otherwise.
- `MonioWindowStyle` and `.monioWindowChrome()`: transparent titlebar, non-opaque clear window.
- `MonioVisualEffectBackground`, `MonioAppBackground`: behind-window vibrancy with accent blooms.
- `MonioCard`, `MonioSection`, `MonioPill`, `.brand` / `.soft` button styles, `MonioBarChrome`, `MonioCircleButton`, `MonioStatusDot`, `MonioPulsingDot`.
- `MonioHUDPanel`: borderless non-activating panel, rounded by `maskImage` (not a layer radius).

## Adopt in an app (10 lines)

```swift
import MonioDesignKit

WindowGroup {
    ZStack {
        MonioAppBackground(accent: .blue)
        MonioCard { Text("Hello").font(.headline) }
            .padding()
    }
    .monioWindowChrome()
    .monioMaterialPreference(.balanced)   // .solid, .balanced, .moreGlass
}
```

## Gallery

`swift run --scratch-path … monio-design-gallery` opens every component. Flags:
`--appearance light|dark`, `--print-window-id`, `--auto-quit-seconds N`,
`--render-png PATH` (offscreen render, no window). In-window toggles simulate
Reduce Transparency and Increase Contrast inside the kit only.

## Verified vs not verified

REAL (run in this repo, macOS 27.2.1 build 26B131, Darwin 27.2):
- 10 XCTest cases pass: full 192-row resolver truth table, token order, accent hex, window transparency, HUD mask corners transparent and centre opaque.
- Negative control: changing one resolver rule makes the truth table fail.
- Gallery builds; light and dark offscreen renders were inspected (`--render-png`).

NOT VERIFIED:
- Liquid Glass path compiled and was selected on this OS (macOS 27 satisfies `#available(macOS 26)`), but its look was not confirmed: offscreen rendering does not draw glass or behind-window blur.
- The macOS 13–25 fallback path is compiled but not run on an older OS.
- Live window screenshot (`screencapture -l`) was refused (Screen Recording not granted to the launching process); no TCC change was made. The PNGs are offscreen renders, so vibrancy and blur are absent from them.
- The HUD panel was not shown on screen and not screenshotted.
- In the dark offscreen render, the `.soft` button label drew dark on dark; looks like an offscreen-material artifact, not checked on screen.
