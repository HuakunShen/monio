// swift-tools-version: 6.0
// Screenshot template: a third-party app that starts from this directory alone.
// The only link to monio is the path below. The empty-dir script rewrites it to an absolute path;
// in your own project, point it at a monio checkout or (later) a tagged release URL.
import PackageDescription

let monio = "swift"  // package identity of ../../swift (the directory name)

let package = Package(
  name: "ScreenshotTemplate",
  platforms: [.macOS(.v14)],
  dependencies: [
    .package(path: "../../swift")
  ],
  targets: [
    .executableTarget(
      name: "ScreenshotTemplate",
      dependencies: [
        .product(name: "MonioHostHandle", package: monio),
        .product(name: "MonioHostClient", package: monio),
        .product(name: "MonioPicker", package: monio),
        .product(name: "MonioPickerUI", package: monio),
        .product(name: "MonioPermissionKit", package: monio),
        .product(name: "MonioDesignKit", package: monio),
      ],
      swiftSettings: [.swiftLanguageMode(.v5)]
    ),
    .testTarget(
      name: "ScreenshotTemplateTests",
      dependencies: [
        "ScreenshotTemplate",
        .product(name: "MonioHostHandle", package: monio),
        .product(name: "MonioPicker", package: monio),
        .product(name: "MonioPickerUI", package: monio),
        .product(name: "MonioPermissionKit", package: monio),
      ],
      swiftSettings: [.swiftLanguageMode(.v5)]
    ),
  ]
)
