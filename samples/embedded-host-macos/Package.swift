// swift-tools-version: 5.10
import PackageDescription

// UI-less embedder sample (design 19 §3.1, step X2 / test T1).
// One executable: EmbeddedHostDemo. It is packaged as an app bundle by scripts/build-app.sh with
// monio-host, monio and monio-capture-helper under Contents/Helpers. It has no window (LSUIElement).
// The client is a minimal in-file implementation of the host framing and handshake, because the
// host's --token-fd mode writes no host.token file for MonioHostClient to read.
let package = Package(
  name: "EmbeddedHostDemo",
  platforms: [.macOS(.v13)],
  products: [
    .executable(name: "EmbeddedHostDemo", targets: ["EmbeddedHostDemo"]),
  ],
  targets: [
    .executableTarget(name: "EmbeddedHostDemo", path: "Sources/EmbeddedHostDemo"),
  ]
)
