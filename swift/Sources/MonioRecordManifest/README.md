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
- Additive cursor and pointer fields stay at version 1: a video track's `cursorInVideo` (`Bool?`, missing
  reads as `true`), and on `pointer.json` `space` (`PointerSpace{kind,widthPt,heightPt}`), `sampleHz`,
  `clicks` (`PointerClick{tNs,x,y,button}`) plus per-sample `visible: Bool?` and `kind: String?`. `nil`
  optionals are not written. `PointerSample.cursorKinds` lists the recorded kind vocabulary
  (`arrow, iBeam, hand, resizeHorizontal, resizeVertical, other`); an unknown `kind` is kept verbatim and
  is not a validation problem. `PointerTrackSidecar.normalizedSpace` is `"captureNormalized"`.
- `PointerTrackSidecar.problems()` also reports `space_invalid` (space present with a non-finite or
  non-positive width/height), `click_ns_invalid` and `click_coord_invalid` (same rules as the Rust crate).
