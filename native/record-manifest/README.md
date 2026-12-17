# monio-record-manifest

Recording manifest v1 (`manifest.json`), design 05 section 2.7. Rust reference for the Swift library
`MonioRecordManifest` (`swift/Sources/MonioRecordManifest`, Codable, Foundation only).

Both languages test against one shared vector set: `shared-fixtures/`. Each `<name>.json` has a
`<name>.expect.json` saying what both sides must conclude (decodes or refused, `complete`, `recovered`,
`state`, `durationSec`, track count, validation problem codes, extension keys). Tests:

- `tests/shared_fixtures.rs`: every fixture against its expectation, round trip, and the cross-encode
  steps (`compat_write_rust_encoded`, `compat_read_swift_encoded`, active when `MONIO_COMPAT_DIR` is set).
- `swift/Tests/MonioRecordManifestTests/SharedFixturesTests.swift`: the same checks in Swift. Its
  cross-encode test runs only when `MONIO_COMPAT_DIR` is set (otherwise XCTSkip).

Cross-encode run (both directions, same temp dir `D`):

```sh
MONIO_COMPAT_DIR=D cargo test -p monio-record-manifest --test shared_fixtures compat_write_rust_encoded  # Rust -> D/rust
MONIO_COMPAT_DIR=D swift test --filter SharedFixturesTests/testCrossEncode   # Swift reads D/rust, writes D/swift
MONIO_COMPAT_DIR=D cargo test -p monio-record-manifest --test shared_fixtures compat_read_swift_encoded  # reads D/swift
```

Rules shared by both languages:

- Key names are camelCase exactly as below. Nanosecond values are decimal strings (JSON-safe).
- Decoders ignore unknown keys and do not write them back. Missing optional keys default.
- An unknown enum string (`state`, track `kind`) is kept verbatim and written back unchanged.
- `extensions` is the only free-form map; its values are preserved as JSON.
- A missing `schema` or a `schema` other than `monio.recording` is refused (`notAManifest`).
- `version` is a major number; additive keys never bump it. A higher major is refused
  (`unsupportedManifestVersion`). Decode order: shape, then schema, then version.
- A missing `state` decodes as `idle`; a missing track `kind` decodes as unknown (never guessed).
- `complete` is true only for a finalized `.rec`; `recovered` marks an adopted `.partial`. Both false is
  a manifest still being written and is never read as complete.
- Validation reports stable codes (`problems()` in Rust, `problems()` in Swift): `schema_mismatch`,
  `version_unsupported`, `recording_id_empty`, `recording_id_invalid`, `created_at_empty`,
  `duration_invalid`, `paused_invalid`, `state_unknown`, `complete_and_recovered`,
  `complete_state_not_done`, `segment_range`, `segment_ns_invalid`, `track_id_empty`, `track_id_duplicate`,
  `track_kind_unknown`, `track_file_invalid`, `track_ns_invalid`, `clock_ns_invalid`.
- The `.rec` directory name is the real completeness signal; a manifest inside `.partial` is never trusted.
- Window titles are never written; `source` carries an app name only.

Keys (top level): `schema` ("monio.recording"), `version`, `recordingId`, `complete`, `recovered`,
`state` (idle|starting|recording|paused|finalizing|done|failed), `reason`, `createdAt`,
`clock{base,hostEpoch,t0HostNs,helperOffsetNs}`, `durationSec`, `pausedSec`,
`segments[{mediaStartSec,mediaEndSec,hostStartNs,hostEndNs}]`,
`tracks[{id,kind(video|audio),file,trackIndex,codec,width,height,fpsNominal,framesWritten,framesDropped,
sampleRate,channels,chunksDropped,firstHostNs,lastHostNs,lastHostFrame,driftPpm,source}]`,
`limits{maxDurationSec,maxBytes}`, `producer{monio,helper,os}`, `driftWarning`, `nonMonotonic`,
`releasedAt`, `extensions{}`.

Not in the v1 schema (design 2.7 has none of them): `completeness`, `pauses`, top-level `droppedFrames`,
track `durationSec`. Older drafts wrote them; decoders ignore them. Pauses are carried by `segments`, and
drop counts by per-track `framesDropped` / `chunksDropped`.
