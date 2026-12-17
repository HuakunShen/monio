# Manifest fixtures moved

The manifest JSON vectors are no longer kept per language. The single source of truth is
`native/record-manifest/shared-fixtures/` (each `<name>.json` has a `<name>.expect.json` with what both
the Rust and Swift decoders must conclude). `SharedFixturesTests.swift` and `ManifestTests.swift` read them
from there by path. This directory stays only because `Package.swift` declares it as a test resource.
