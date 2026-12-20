# MonioEditorRender

AVFoundation export for `MonioEditorCore` edit projects. Imports AVFoundation, CoreImage, CoreGraphics, CoreText; depends
only on `MonioEditorCore` and `MonioRecordManifest`. It runs in the embedding app, never in `monio-host`, needs no
permission and no GUI, and nothing else in the package depends on it (a test checks `Package.swift`).

`try await Exporter.export(recFolder:project:settings:progress:)` reads `<id>.rec/` (manifest, `video.mp4`, `mic.m4a`
if listed) and writes one mp4/mov.
- trim, cut, speed: `AVMutableComposition` inserted ranges + `scaleTimeRange`; audio follows (spectral pitch).
- crop, zoom/pan, zoom regions, annotations, padding, rounded corners, shadow, background: CoreImage per frame.
  Annotation and zoom times are source seconds; annotation coordinates are relative to the visible (cropped, zoomed)
  frame, top-left origin.
- backdrop (`Backdrop.swift`): colour, gradient or aspect-filled image, drawn once per render plan. An unreadable or
  oversized image is `ExportError.backgroundImageUnreadable` / `backgroundImageTooLarge`. `projectFolder` (where the
  image path starts) defaults to `recordingPath` steps above the recording.
- render order per frame: crop, zoom, annotations, fit into the canvas, cursor, rounded mask and backdrop.
- cursor: when the manifest video track says `cursorInVideo: false`, the pointer track (`pointer.json`) is read and the
  cursor is drawn at export time (`CursorLook`: show/hide, style `auto`/`arrow`/`hand`/`dot`, scale). Styles are original
  vector shapes rasterised at the exact output pixel height and cached by (shape, integer height), so they stay sharp at
  any size and while zoomed. Size is `naturalHeightNorm * contentRect.height * scale` and does not change with the zoom;
  position goes through the same crop and zoom transform as the picture. `auto` follows the recorded kind (`iBeam`,
  `hand`, otherwise arrow). A missing pointer track is refused with `sourceMissing("pointer track")` unless the cursor
  is hidden; an embedded-cursor recording ignores the cursor op (warning `cursorAlreadyInVideo`). Old recordings whose
  manifest has no `cursorInVideo` key are treated as embedded and export exactly as before.
- zoom regions (`ZoomRegion` ops) drive the camera when present: move in from `start`, hold, move out from `end`
  (transition 0.6 s, shortened for short regions; adjacent regions pan directly). `zoomPan` keyframes stay valid and
  are ignored, with warning `zoomPanShadowed`, when any region exists.
- fixed frame timing: whenever the cursor is drawn or a zoom is active, the video composition uses fixed timing
  (`sourceTrackIDForFrameTiming = invalid`), `frameDuration` from `RenderSettings.fps ?? video.fpsNominal ?? 30`
  (clamped 1...120), the manifest duration as the source duration, and a tail hold: a timeline piece reaching past the
  last video frame inserts the available video and stretches its last frame (`HoldPlan`) so the cursor keeps moving
  over held footage. Why: with source-driven timing, a static screen produces no new frames, so the drawn cursor and
  the camera would freeze between screen changes and stop at the last frame. Fixed timing gives every output tick a
  frame that is computed from the pointer track and the zoom state. Projects with neither cursor nor zoom keep the old
  composition settings.
- ranges: `CursorLook.scale` is valid 0.25...8 (default 1.5); a zoom region's `scale` is valid 1...16 (the Studio UI
  offers 1.2...4) and its focus must lie inside 0...1. Out-of-range values block the export (`badCursorScale`,
  `badZoomRegion`).
- audio gain/mute per manifest track id through `AVMutableAudioMix`.
- output goes to a hidden temp file beside the destination and is renamed on success: cancelling the Task, or any failure,
  leaves no file; an existing destination is refused (`ExportError.destinationExists`), never overwritten.
- typed errors: `sourceMissing`, `sourceUnreadable`, `sourceIncomplete`, `invalidProject`, `destinationExists`,
  `emptyOutput`, `cancelled`, `exportFailed`.
- `ExportSettings.bitrate` is advisory in this version (`AVAssetExportSession` chooses the bitrate); codec h264/hevc is
  a preset choice.

`RenderPlan.build(recFolder:project:)` is the single composition builder used by both `Exporter.export` and the preview.
It returns the `AVMutableComposition`, optional `AVVideoComposition` and `AVMutableAudioMix`, the video duration,
canvas size and frame rate. `PreviewRenderer(plan:maxDimension:)` wraps an `AVAssetImageGenerator` over the same
composition and video composition (zero tolerance) and returns `CGImage` frames at output time `t` (clamped to the
duration), scaled to fit `maxDimension`. The edit preview is therefore the frame the export would write, without
starting an export.

Non-blocking validation codes (warnings: the export normalises or ignores the op): `unknownOp`, `overlappingCuts`,
`badPath`, `unknownCursorStyle`, `noPointerTrack`, `cursorAlreadyInVideo`, `zoomPanShadowed`.
