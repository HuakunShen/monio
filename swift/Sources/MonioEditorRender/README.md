# MonioEditorRender

AVFoundation export for `MonioEditorCore` edit projects. Imports AVFoundation, CoreImage, CoreGraphics, CoreText; depends
only on `MonioEditorCore` and `MonioRecordManifest`. It runs in the embedding app, never in `monio-host`, needs no
permission and no GUI, and nothing else in the package depends on it (a test checks `Package.swift`).

`try await Exporter.export(recFolder:project:settings:progress:)` reads `<id>.rec/` (manifest, `video.mp4`, `mic.m4a`
if listed) and writes one mp4/mov.
- trim, cut, speed: `AVMutableComposition` inserted ranges + `scaleTimeRange`; audio follows (spectral pitch).
- crop, zoom/pan, annotations, padding, rounded corners, shadow, background: CoreImage per frame. Annotation and zoom
  times are source seconds; annotation coordinates are relative to the visible (cropped, zoomed) frame, top-left origin.
- audio gain/mute per manifest track id through `AVMutableAudioMix`.
- output goes to a hidden temp file beside the destination and is renamed on success: cancelling the Task, or any failure,
  leaves no file; an existing destination is refused (`ExportError.destinationExists`), never overwritten.
- typed errors: `sourceMissing`, `sourceUnreadable`, `sourceIncomplete`, `invalidProject`, `destinationExists`,
  `emptyOutput`, `cancelled`, `exportFailed`.
- `RenderSettings.fps` and `ExportSettings.bitrate` are advisory in this version (`AVAssetExportSession` chooses the bitrate and keeps the source frame rate); codec h264/hevc is a preset choice.
