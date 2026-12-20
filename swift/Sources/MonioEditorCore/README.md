# MonioEditorCore

Pure edit-decision-list model for a monio recording (`.rec` folder). Foundation only (no AVFoundation, AppKit,
CoreImage, CoreGraphics); the one monio dependency is `MonioRecordManifest`. It runs in the embedding app, never in
`monio-host`, and nothing else in the package depends on it. Design: Drive `05-record-trajectory-design.md` section 4.
Design reference for the three-way settings split: Xross `XrossRecordCore/RenderSettings.swift` (rule only, no code copied).

## API (20 lines)
- `EditProject` (`monio.edit` v1): `recordingId`, relative `recordingPath`, `ops: [EditOp]`, `render: RenderSettings`.
- `EditOp`: `.trim(inSec,outSec)` `.cut(start,end)` `.speed(start,end,factor 0.25...8)` `.crop(NormRect)`
  `.zoomPan([ZoomKeyframe])` `.cursor(CursorLook)` `.zoomRegion(ZoomRegion)` `.annotation(Annotation)`
  `.audio(track,gain,muted)` `.unknown(kind,raw)` (kept verbatim).
- `CursorLook`: `visible` (default true), `style` (`"auto"`, `"arrow"`, `"hand"`, `"dot"`; unknown strings are kept and
  drawn as an arrow), `scale` (default 1.5, 0.25...8). The last cursor op wins, like crop.
- `ZoomRegion`: `id` (8 characters, random when not given), `start`, `end` (source seconds), `scale` (1...16), `cx`, `cy`
  (focus, normalized, top-left origin), `source` (`"auto"` | `"manual"`, unknown strings kept). `project.zoomRegions` is
  every region sorted by `start`. When a project has regions they drive the camera and `zoomPan` is ignored (warning
  `zoomPanShadowed`). Both ops are additive: `monio.edit` stays at version 1, and an older reader keeps them as
  `.unknown`.
- `RenderSettings` backdrop: `background` colour, optional `gradient` (`BackdropGradient`: 2...16 colours, `angle`) and
  optional `backgroundImage` (relative to the folder of `edit.json`, no `..`). Image wins over gradient over colour.
  Both are additive: omitted when unset.
- All times are source seconds; rects and points are normalized 0...1, origin top-left.
- `op.problems()` per-op validity; `EditValidator.validate(project, manifest:) -> [EditProblem]` (codes: badRange,
  speedOutOfRange, badRect, badKeyframe, badCursorScale, unknownCursorStyle, badZoomRegion, opBeyondDuration,
  trimOutside, overlappingCuts, unknownTrack, unknownOp, badPath, noPointerTrack, cursorAlreadyInVideo, zoomPanShadowed,
  ...). `noPointerTrack` (video without a cursor in its pixels but no pointer track) and `cursorAlreadyInVideo` are
  project rules and mutually exclusive; a hidden cursor (`visible: false`) needs neither a track nor a cursor-free video.
- `project.resolve(sourceDuration:) -> ResolvedTimeline` (`pieces`, `duration`, `sourceTime(forOutputTime:)`,
  `outputTime(forSourceTime:)`); convenience `resolvedDuration`, `sourceTime`, `outputTime` on the project.
- `ZoomPan.state(at:keyframes:)` pure keyframe interpolation with `Easing`.
- `ZoomRegions.state(at:regions:transition:)` / `ZoomRegions.keyframes(regions:transition:)`: pure, stateless camera from
  zoom regions. Per region `r` with `tin = min(transition, (r.end - r.start) / 2)` the keyframes are
  `(r.start, previous state, focus)`, `(r.start + tin, r.scale, focus, easeInOut)`, `(r.end, r.scale, focus)`, then
  `(r.end + transition, 1, focus, easeInOut)` unless the next region starts before `r.end + transition`, in which case
  the next region's first keyframe carries `r`'s state and the camera pans straight across. Default transition 0.6 s.
- `AutoZoom.regions(clicks:duration:options:)`: clicks grouped by time (`mergeGap` 2.0 s) and distance to the group's
  running centroid (`mergeDistance` 0.28); one region per group with `start = max(0, first.t - leadIn)`,
  `end = min(duration, last.t + holdAfter)`, focus = centroid, `source = "auto"`. Defaults: scale 1.9, lead-in 0.4 s,
  hold 1.3 s, clicks later than `duration - 0.5` ignored, regions shorter than 0.3 s dropped.
  `AutoZoom.replaceAutoCommands(in:with:)` returns a `.batch` that removes every automatic region and adds the new ones;
  manual regions stay.
- `PointerPath(sidecar:)` (`MonioRecordManifest.PointerTrackSidecar`): only `captureNormalized` tracks are accepted
  (`unsupportedSpace`), an empty track is `.empty`, a bad sample is `.badSample(index)`. `state(at:)` returns `nil` when
  the sample at or before `t` is `visible: false`; position interpolates linearly over gaps up to 0.25 s and holds
  beyond; `pressed` and `kind` come from the earlier sample (`"arrow"` when none was recorded). `clicks` are the
  sidecar's click list, or the left-button `down` samples when the list is absent. `naturalHeightNorm` is
  `22 / space.heightPt` (0.03 without a usable space).
- `EditSession(project:maxDepth:)`: `apply(.add/.remove/.replace/.setRender/.batch)`, `undo()`, `redo()`; value type.
  `.batch([EditCommand])` applies its commands to a copy, validates each, and is one undo entry: if any fails nothing
  changes and no history entry is added.
- `EditProjectCodec.encode/decode/save/load`: tolerant decode (unknown keys ignored), refuses other schemas and version > 1.
- `CaptureSettings` (fixed at record time) / `RenderSettings` (in the project) / `ExportSettings` (per export call).

## What Xross would import
`MonioRecordManifest` always; `MonioEditorCore` (+ `MonioEditorRender`) only if Xross drops its own `DemoRenderer`
composition. Xross keeps `DemoCaptureModel`, `RecordingOutput` and its UI. Its `DemoTrack` pointer/keys sidecar would
map to a future optional `pointer.json` track (R12), not to this package.
