// swift-tools-version: 6.0
import PackageDescription

// Standalone package for Monio's read-only macOS Accessibility reader.
// Kept in `ax-read/` (NOT `swift/`) so downstream SwiftPM consumers that already depend on a
// local package named `swift` do not hit a conflicting package identity.
// Contains 100% public macOS APIs only (zero private SPI symbols).
let package = Package(
  name: "MonioAXRead",
  platforms: [.macOS(.v13)],
  products: [
    .library(name: "MonioAXRead", targets: ["MonioAXRead"]),
  ],
  targets: [
    .target(name: "MonioAXRead"),
    .testTarget(name: "MonioAXReadTests", dependencies: ["MonioAXRead"]),
  ]
)
