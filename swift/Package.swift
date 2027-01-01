// swift-tools-version: 6.0
import PackageDescription

// Monio's native Apple input layer.
//
// A sibling of the Rust crate rather than a binding to it: capture and
// injection on Apple platforms need a CFRunLoop, a signed bundle identity for
// TCC, and CoreGraphics types that are far more natural from Swift. The two
// implementations share a *contract* — the same neutral key codes, the same
// self-injection provenance scheme — not code.
let package = Package(
  name: "MonioInput",
  platforms: [.macOS(.v13)],
  products: [
    .library(name: "MonioInput", targets: ["MonioInput"]),
    // The equivalent of the Rust crate's `examples/`: run them by hand on a
    // machine that has Accessibility, because that is the only way to observe
    // what the OS actually does.
    .executable(name: "monio-capture-demo", targets: ["MonioCaptureDemo"]),
    .executable(name: "monio-selftest", targets: ["MonioSelfTest"]),
    // Native-host SDK pieces (see ../native): read-only permission checks, and
    // single-window ScreenCaptureKit capture that never falls back to a display crop.
    .library(name: "MonioConsent", targets: ["MonioConsent"]),
    // Swift client of monio-host and a MediaSource built on it.
    .library(name: "MonioHostClient", targets: ["MonioHostClient"]),
    .library(name: "MonioHostSource", targets: ["MonioHostSource"]),
    .library(name: "MonioHostHandle", targets: ["MonioHostHandle"]),
    // Media (optional; a screenshot-only consumer never links these): core types + hub, and obs-websocket control.
    .library(name: "MonioMediaCore", targets: ["MonioMediaCore"]),
    .library(name: "MonioOBSControl", targets: ["MonioOBSControl"]),
    .library(name: "MonioMic", targets: ["MonioMic"]),
    .library(name: "MonioCamera", targets: ["MonioCamera"]),
    .library(name: "MonioScreenTrack", targets: ["MonioScreenTrack"]),
    .library(name: "MonioSystemAudio", targets: ["MonioSystemAudio"]),
    .executable(name: "monio-sample-app", targets: ["MonioSampleApp"]),
    // Agent cursor overlay (a visible, click-through cursor for what an agent is doing) and its command tool.
    .library(name: "MonioAgentCursor", targets: ["MonioAgentCursor"]),
    .executable(name: "monio-cursor", targets: ["MonioCursorTool"]),
    .library(name: "MonioCapture", targets: ["MonioCapture"]),
    .executable(name: "monio-consent-probe", targets: ["MonioConsentProbe"]),
    .executable(name: "monio-fixture-window", targets: ["MonioFixtureWindow"]),
    .executable(name: "monio-capture-helper", targets: ["MonioCaptureHelper"]),
    // Read-only Accessibility tree library (zero private SPI by default; `_AXUIElementGetWindow` gated behind `MONIO_AX_PRIVATE_GET_WINDOW`).
    .library(name: "MonioAXRead", targets: ["MonioAXRead"]),
    // Desktop-control group providers for monio-host, one product per group so a build without the group lacks
    // its OS symbols: `window` (CGWindowList) and `ui-tree` (AX).
    .executable(name: "monio-window-helper", targets: ["MonioWindowHelper"]),
    .executable(name: "monio-window-manage-helper", targets: ["MonioWindowManageHelper"]),
    .executable(name: "monio-ui-tree-helper", targets: ["MonioUITree"]),
    // Group `input-control`: background click/type/key/scroll/drag/set value (AX actions, CGEventPostToPid).
    .executable(name: "monio-input-helper", targets: ["MonioInputHelper"]),
    // Group `display` (G7): one-shot display and region screenshot (ScreenCaptureKit, preflight only, never prompts).
    .executable(name: "monio-display-helper", targets: ["MonioDisplayHelper"]),
    // Group `menu` (G6): application menu bar enumeration and invocation (AX, preflight only, never prompts).
    .executable(name: "monio-menu-helper", targets: ["MonioMenuHelper"]),
    // Group `encode` (G16): VideoToolbox H.264 hardware encoder over NDJSON stdio.
    .executable(name: "monio-encode-helper", targets: ["MonioEncodeHelper"]),
    // Group `cursor` (G8): click-through AppKit agent cursor overlay over NDJSON stdio.
    .executable(name: "monio-cursor-helper", targets: ["MonioCursorHelper"]),
    // Group `scroll-capture` (G17): scrolling window capture + vertical stitcher over NDJSON stdio.
    .executable(name: "monio-scroll-helper", targets: ["MonioScrollHelper"]),
    // Permission guide (open the Privacy pane, drag this app into the list) and a demo app using it.
    .library(name: "MonioPermissionGuide", targets: ["MonioPermissionGuide"]),
    .executable(name: "monio-demo-app", targets: ["MonioDemoApp"]),
    // Per-session approval dialog used by `monio-host --approval-cmd`.
    .executable(name: "monio-approver", targets: ["MonioApprover"]),
    // Region picker contract: pure geometry, interaction state machine and result ownership (no AppKit).
    .library(name: "MonioPicker", targets: ["MonioPicker"]),
    // AppKit overlay, ScreenCaptureKit frame provider and the demo that drives them (S06).
    .library(name: "MonioPickerUI", targets: ["MonioPickerUI"]),
    .executable(name: "monio-picker-demo", targets: ["MonioPickerDemo"]),
    // Permission checks ported from Xross (PERM-1): free status reads, explicit requests, presentation, stale-grant identity. No UI.
    .library(name: "MonioPermissionKit", targets: ["MonioPermissionKit"]),
    .executable(name: "monio-permissions", targets: ["MonioPermissionsCLI"]),
    // Glass and material design kit for Studio and demo apps (UI-1), and its gallery window.
    .library(name: "MonioDesignKit", targets: ["MonioDesignKit"]),
    .executable(name: "monio-design-gallery", targets: ["MonioDesignGallery"]),
    // Monio Studio: the full reference app on DesignKit and PermissionKit (J-1). MonioSampleApp stays as it was.
    .executable(name: "monio-studio", targets: ["MonioStudio"]),
    // Recording (R3): manifest v1 (pure Codable) and the AVFoundation writer; the kill probe backs the crash-recovery tests.
    .library(name: "MonioRecordManifest", targets: ["MonioRecordManifest"]),
    .library(name: "MonioRecorder", targets: ["MonioRecorder"]),
    .executable(name: "monio-recorder-kill-probe", targets: ["MonioRecorderKillProbe"]),
    // Group `record` provider process for monio-host (R4): synthetic sources only until R5.
    .executable(name: "monio-record-helper", targets: ["MonioRecordHelper"]),
    // Optional editor (R9/R10): pure edit-decision-list model and the AVFoundation export. Runs in the embedding app; nothing here depends on it.
    .library(name: "MonioEditorCore", targets: ["MonioEditorCore"]),
    .library(name: "MonioEditorRender", targets: ["MonioEditorRender"]),
    // Headless editing and export of a recording for scripts and agents: a CLI and a stdio MCP server over the editor.
    .executable(name: "monio-render", targets: ["MonioRender"]),
  ],
  targets: [
    .target(name: "MonioInput"),
    .executableTarget(name: "MonioCaptureDemo", dependencies: ["MonioInput"]),
    .executableTarget(name: "MonioSelfTest", dependencies: ["MonioInput"]),
    .target(name: "MonioConsent"),
    .target(name: "MonioHostClient"),
    .target(name: "MonioHostSource", dependencies: ["MonioHostClient", "MonioMediaCore"]),
    .target(name: "MonioHostHandle", dependencies: ["MonioHostClient"], exclude: ["README.md"]),
    .target(name: "MonioMediaCore"),
    .target(name: "MonioOBSControl"),
    .target(name: "MonioMic", dependencies: ["MonioMediaCore"]),
    .target(name: "MonioCamera", dependencies: ["MonioMediaCore"]),
    .target(name: "MonioScreenTrack", dependencies: ["MonioMediaCore", "MonioCapture", "MonioConsent"]),
    .target(name: "MonioSystemAudio", dependencies: ["MonioMediaCore", "MonioConsent"]),
    .executableTarget(name: "MonioSampleApp", dependencies: ["MonioMediaCore", "MonioMic", "MonioCamera", "MonioScreenTrack", "MonioSystemAudio", "MonioOBSControl", "MonioHostClient", "MonioHostSource", "MonioPermissionGuide", "MonioConsent", "MonioCapture"]),
    .target(name: "MonioAgentCursor"),
    .executableTarget(name: "MonioCursorTool", dependencies: ["MonioAgentCursor"]),
    .target(name: "MonioCapture", dependencies: ["MonioConsent"]),
    .executableTarget(name: "MonioConsentProbe", dependencies: ["MonioConsent", "MonioCapture"]),
    .executableTarget(name: "MonioFixtureWindow"),
    .target(name: "MonioPermissionGuide", dependencies: ["MonioConsent"]),
    .executableTarget(name: "MonioDemoApp", dependencies: ["MonioPermissionGuide"]),
    .executableTarget(name: "MonioApprover", dependencies: ["MonioPermissionGuide"]),
    .testTarget(name: "MonioApproverTests", dependencies: ["MonioApprover"]),
    .executableTarget(name: "MonioCaptureHelper", dependencies: ["MonioConsent", "MonioCapture"]),
    .executableTarget(name: "MonioWindowHelper"),
    .executableTarget(name: "MonioWindowManageHelper", swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioWindowManageHelperTests", dependencies: ["MonioWindowManageHelper"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .target(name: "MonioAXRead"),
    .target(name: "MonioAXPrivateWindow"),
    .testTarget(name: "MonioAXReadTests", dependencies: ["MonioAXRead"]),
    .executableTarget(name: "MonioUITree", dependencies: ["MonioAXRead", "MonioAXPrivateWindow"]),
    .executableTarget(name: "MonioInputHelper", dependencies: ["MonioAXRead", "MonioAXPrivateWindow", "MonioAgentCursor"]),
    .testTarget(name: "MonioInputHelperTests", dependencies: ["MonioInputHelper", "MonioAgentCursor"]),
    .executableTarget(name: "MonioDisplayHelper", exclude: ["README.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioDisplayHelperTests", dependencies: ["MonioDisplayHelper"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioMenuHelper", swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioMenuHelperTests", dependencies: ["MonioMenuHelper"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioEncodeHelper", dependencies: ["MonioCapture", "MonioConsent"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioEncodeHelperTests", dependencies: ["MonioEncodeHelper"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioCursorHelper", dependencies: ["MonioAgentCursor"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioCursorHelperTests", dependencies: ["MonioCursorHelper", "MonioAgentCursor"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioScrollHelper", dependencies: ["MonioAXRead", "MonioAXPrivateWindow"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioScrollHelperTests", dependencies: ["MonioScrollHelper"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioInputTests", dependencies: ["MonioInput"]),
    .testTarget(name: "MonioHostClientTests", dependencies: ["MonioHostClient", "MonioHostSource", "MonioMediaCore"]),
    .testTarget(name: "MonioHostHandleTests", dependencies: ["MonioHostHandle", "MonioHostClient"]),
    .testTarget(name: "MonioConsentTests", dependencies: ["MonioConsent"]),
    .testTarget(name: "MonioMediaCoreTests", dependencies: ["MonioMediaCore"]),
    .testTarget(name: "MonioOBSControlTests", dependencies: ["MonioOBSControl"]),
    .testTarget(name: "MonioAgentCursorTests", dependencies: ["MonioAgentCursor"]),
    .target(name: "MonioPicker", exclude: ["README.md"]),
    .testTarget(name: "MonioPickerTests", dependencies: ["MonioPicker"]),
    .target(name: "MonioPickerUI", dependencies: ["MonioPicker"]),
    .executableTarget(name: "MonioPickerDemo", dependencies: ["MonioPickerUI", "MonioPicker"], exclude: ["README.md"]),
    .testTarget(name: "MonioPickerUITests", dependencies: ["MonioPickerUI", "MonioPicker"]),
    .target(name: "MonioPermissionKit", exclude: ["README.md"]),
    .executableTarget(name: "MonioPermissionsCLI", dependencies: ["MonioPermissionKit"]),
    .testTarget(name: "MonioPermissionKitTests", dependencies: ["MonioPermissionKit"]),
    .target(name: "MonioDesignKit", exclude: ["README.md"]),
    .executableTarget(name: "MonioDesignGallery", dependencies: ["MonioDesignKit"]),
    .testTarget(name: "MonioDesignKitTests", dependencies: ["MonioDesignKit"]),
    .executableTarget(name: "MonioStudio", dependencies: ["MonioDesignKit", "MonioPermissionKit", "MonioPermissionGuide", "MonioPicker", "MonioPickerUI", "MonioHostClient", "MonioHostSource", "MonioMediaCore", "MonioOBSControl", "MonioMic", "MonioCamera", "MonioScreenTrack", "MonioSystemAudio", "MonioCapture", "MonioHostHandle", "MonioRecordManifest", "MonioEditorCore", "MonioEditorRender", "MonioAgentCursor"], exclude: ["README.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioStudioTests", dependencies: ["MonioStudio"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .target(name: "MonioRecordManifest"),
    .target(name: "MonioRecorder", dependencies: ["MonioRecordManifest"], exclude: ["README.md", "FRAGMENT-RESULTS.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioRecorderKillProbe", dependencies: ["MonioRecorder"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioRecordHelper", dependencies: ["MonioRecorder", "MonioRecordManifest", "MonioAgentCursor"], exclude: ["README.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioRecordHelperTests", dependencies: ["MonioRecordHelper", "MonioRecorder", "MonioRecordManifest", "MonioAgentCursor"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioRecordManifestTests", dependencies: ["MonioRecordManifest"], resources: [.copy("Fixtures")]),
    .testTarget(name: "MonioRecorderTests", dependencies: ["MonioRecorder", "MonioRecordManifest", "MonioRecorderKillProbe"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .target(name: "MonioEditorCore", dependencies: ["MonioRecordManifest"], exclude: ["README.md"]),
    .target(name: "MonioEditorRender", dependencies: ["MonioEditorCore", "MonioRecordManifest"], exclude: ["README.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioEditorCoreTests", dependencies: ["MonioEditorCore", "MonioRecordManifest"], resources: [.copy("Fixtures")]),
    .testTarget(name: "MonioEditorRenderTests", dependencies: ["MonioEditorRender", "MonioEditorCore", "MonioRecordManifest", "MonioRecorder"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .target(name: "MonioRenderKit", dependencies: ["MonioEditorCore", "MonioEditorRender", "MonioRecordManifest"], exclude: ["README.md"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .executableTarget(name: "MonioRender", dependencies: ["MonioRenderKit"], swiftSettings: [.swiftLanguageMode(.v5)]),
    .testTarget(name: "MonioRenderKitTests", dependencies: ["MonioRenderKit", "MonioEditorCore", "MonioRecordManifest", "MonioRecorder"], swiftSettings: [.swiftLanguageMode(.v5)]),
  ]
)
