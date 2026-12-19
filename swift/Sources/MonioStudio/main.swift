// monio-studio: the Monio reference app (J-1). Evolved from MonioSampleApp, built on MonioDesignKit and MonioPermissionKit.
// Flags: see StudioOptions.swift. Normal launch opens the window.

import AppKit

let studioOptions = StudioOptions.parse(CommandLine.arguments)
StudioLaunch.options = studioOptions

if let path = studioOptions.renderPNG {
  let ok = MainActor.assumeIsolated { StudioRender.renderPNG(studioOptions, to: path) }
  print(ok ? "rendered \(path)" : "render failed")
  exit(ok ? 0 : 1)
}

StudioApp.main()
