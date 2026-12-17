# monio-record-manifest

Recording manifest v1 (`manifest.json`). Rust reference for the Swift library `MonioRecordManifest`
(Codable, Foundation only). Both test against the JSON files in `tests/fixtures/`.

Rules shared by both languages:

- Key names are camelCase exactly as below. Nanosecond values are decimal strings (JSON-safe).
- Decoders ignore unknown keys and default missing optional keys.
- An unknown enum string must decode to an "other" value and be written back unchanged.
- `version` is a major number; additive keys never bump it. A higher major is refused
  (`unsupportedManifestVersion`).
- The `.rec` directory name is the real completeness signal; a manifest inside `.partial` is never trusted.
- Window titles are never written; `source` carries an app name only.

Keys (top level): `schema` ("monio.recording"), `version`, `recordingId`, `complete`, `recovered`,
`completeness` ("complete" | "recoveredPartial"), `state` (idle|starting|recording|paused|finalizing|done|failed),
`reason`, `createdAt`, `clock{base,hostEpoch,t0HostNs,helperOffsetNs}`, `durationSec`, `pausedSec`,
`segments[{mediaStartSec,mediaEndSec,hostStartNs,hostEndNs}]`,
`tracks[{id,kind(video|audio),file,trackIndex,codec,width,height,fpsNominal,framesWritten,framesDropped,
sampleRate,channels,chunksDropped,firstHostNs,lastHostNs,lastHostFrame,driftPpm,source}]`,
`limits{maxDurationSec,maxBytes}`, `producer{monio,helper,os}`, `releasedAt`, `extensions{}`.
