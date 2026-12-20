# MonioRecorder

AVFoundation recording writer plus a session state machine. Depends on `MonioRecordManifest` (pure Codable manifest v1, Foundation only).
Takes buffers from the caller; opens no capture API and no permission prompt.

```swift
var clock = RecordingClock()                       // pure; offer(hostNs:) -> media ns, nil while paused
let s = RecordSession(directory: dir, recordingId: "9f2c...", options: RecordOptions(systemAudioSampleRate: 48_000, micSampleRate: 48_000))
try s.start()                                      // idle -> starting; creates <id>.partial/ (0700)
s.appendVideo(pixelBuffer)                         // BGRA; first frame creates the writer (real size) and moves to .recording
s.appendSystemAudio(AudioChunk(...))               // second AAC track in video.mp4; skipped while paused
s.appendMic(AudioChunk(...))                       // mic.m4a
s.pause(); s.resume()                              // gapless: paused chunks are skipped, not written as silence
let r = s.stop(reason: "requested")                // idempotent. manifest.json is written last, then ONE rename <id>.partial -> <id>.rec
// r.state (.done/.failed), r.recURL, r.manifest;  s.events (seq, state, reason); s.droppedVideo / s.droppedAudio
```
- `MovieWriter` / `AudioFileWriter` can be used alone. Backpressure never blocks the producer: a buffer is dropped and counted when the input is not ready.
- No frames: `.failed`, no `.partial` and no `.rec` left behind. An existing `.rec` is never overwritten (state `.failed`, footage kept in `.partial`).
- A killed process leaves `<id>.partial` with fragmented files; see `FRAGMENT-RESULTS.md` (fragmented mp4/m4a survive SIGKILL, default ones do not). `PartialInspector.inspect(url)` reads what survived.
- Manifest: `ManifestCodec.decode/encode` (tolerant decode; unknown enum values become `.other`; higher major refused). Shared JSON vectors: `swift/Tests/MonioRecordManifestTests/Fixtures/` (repo-relative).
- Pointer track (opt-in via `RecordOptions.pointerTrack`): `appendPointer` carries optional `visible` (`false` = pointer outside the capture target) and `kind` (recorded cursor kind, omitted for an arrow). `appendPointerClick(x:y:button:hostNs:)` records real clicks in a separate list (times are in the past, mapped through the session clock; dropped while paused or before the first frame), capped at 20,000. `PointerTrackOptions` adds optional `space` (capture target size) and `sampleHz`; `finish()` writes them with the clicks sorted by time. `lastSampleMediaNs` and `clickCount` are readable on the writer.
- `RecordOptions.cursorInVideo` is written on the video track (`nil` omits it, so existing manifests are unchanged). When a pointer file was written and the session has video, `durationSec` and the last segment end at `max(lastVideo + 1/fps, lastPointerSample)` so the take covers the tail after the last frame.
- Design references (behaviour only, code written fresh, decision D1): Xross `MovieRecorder.swift`, `AudioTrackWriter.swift`, `RecordingClock.swift`.

REAL: AVAssetWriter H.264/AAC encoding of synthetic frames, atomic finalize, SIGKILL recovery matrix (this Mac, arm64).
NOT VERIFIED: real ScreenCaptureKit input, sleep/wake, Intel, long soak, clock drift correction.
