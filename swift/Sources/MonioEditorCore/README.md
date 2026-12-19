# MonioEditorCore

Pure edit-decision-list model for a monio recording (`.rec` folder). Foundation only (no AVFoundation, AppKit,
CoreImage); the one monio dependency is `MonioRecordManifest`. It runs in the embedding app, never in `monio-host`,
and nothing else in the package depends on it. Design: Drive `05-record-trajectory-design.md` section 4.
Design reference for the three-way settings split: Xross `XrossRecordCore/RenderSettings.swift` (rule only, no code copied).

## API (20 lines)
- `EditProject` (`monio.edit` v1): `recordingId`, relative `recordingPath`, `ops: [EditOp]`, `render: RenderSettings`.
- `EditOp`: `.trim(inSec,outSec)` `.cut(start,end)` `.speed(start,end,factor 0.25...8)` `.crop(NormRect)`
  `.zoomPan([ZoomKeyframe])` `.annotation(Annotation)` `.audio(track,gain,muted)` `.unknown(kind,raw)` (kept verbatim).
- All times are source seconds; rects and points are normalized 0...1, origin top-left.
- `op.problems()` per-op validity; `EditValidator.validate(project, manifest:) -> [EditProblem]` (codes: badRange,
  speedOutOfRange, badRect, badKeyframe, opBeyondDuration, trimOutside, overlappingCuts, unknownTrack, unknownOp, badPath, ...).
- `project.resolve(sourceDuration:) -> ResolvedTimeline` (`pieces`, `duration`, `sourceTime(forOutputTime:)`,
  `outputTime(forSourceTime:)`); convenience `resolvedDuration`, `sourceTime`, `outputTime` on the project.
- `ZoomPan.state(at:keyframes:)` pure keyframe interpolation with `Easing`.
- `EditSession(project:maxDepth:)`: `apply(.add/.remove/.replace/.setRender)`, `undo()`, `redo()`; value type.
- `EditProjectCodec.encode/decode/save/load`: tolerant decode (unknown keys ignored), refuses other schemas and version > 1.
- `CaptureSettings` (fixed at record time) / `RenderSettings` (in the project) / `ExportSettings` (per export call).

## What Xross would import
`MonioRecordManifest` always; `MonioEditorCore` (+ `MonioEditorRender`) only if Xross drops its own `DemoRenderer`
composition. Xross keeps `DemoCaptureModel`, `RecordingOutput` and its UI. Its `DemoTrack` pointer/keys sidecar would
map to a future optional `pointer.json` track (R12), not to this package.
