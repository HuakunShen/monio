# MonioRecordManifest

Swift side of recording manifest v1 (`manifest.json`, design 05 section 2.7). Pure Codable, Foundation only,
no AVFoundation. The Rust reference is the crate `native/record-manifest` (`monio-record-manifest`).

- Key names, tolerant decode rules and validation codes match the Rust crate. See
  `native/record-manifest/README.md` for the full rule list.
- Both languages test against `native/record-manifest/shared-fixtures/` (single source of truth). Tests:
  `swift/Tests/MonioRecordManifestTests/SharedFixturesTests.swift` and `ManifestTests.swift`.
- Cross-encode with Rust: set `MONIO_COMPAT_DIR` to a temp directory and follow the run order in the Rust README.
- Unknown `state` or track `kind` values are kept as `.other(raw)` and written back unchanged.
- `complete` and `recovered` are the wire flags. `completeness` is derived from them, not stored.
- `pauses` and `droppedFrames` are derived views (gaps between segments; the video track's `framesDropped`),
  not stored and not written. `RecordManifest.init(... completeness:, pauses:, droppedFrames:)` accepts the
  older arguments so the recorder compiles; the arguments that are not stored are ignored.
