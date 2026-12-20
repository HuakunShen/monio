# monio-record-helper (slices R4 and R5)

Helper process for the host's `record` group (`monio-host --record-helper ABS_PATH`). Line JSON over stdio; one recording per
process; the host spawns it at `record.start`, never at host start. Built on `MonioRecorder.RecordSession`.

- `monio-record-helper --recordings-dir ABS_DIR [--source synthetic|screen|window]`. Commands: `start {spec}`, `pause`, `resume`,
  `stop`, `state`; replies matched by `id`; unsolicited `{"event":"state",...}` lines (the terminal one carries `dir`, `durationMs`).
- `--source synthetic`: gradient frames at 320x180/30 fps and a sine tone (48 kHz) made in the helper, no capture API, no permission read.
- `--source screen|window` (R5): real ScreenCaptureKit, see "R5" below. The helper never asks for a permission.
- Records nothing until a valid `start`. Finalizes (`<id>.partial` -> `<id>.rec`, one rename) on `stop`, on stdin close (host died)
  and on SIGTERM; then exits 0. `stop` is idempotent; `maxDurationS` / `maxBytes` end the recording inside the helper.
- Paths: the only directory it writes in is `--recordings-dir`; `start.dir` must equal it (absolute, no `..`), be a plain 0700
  directory of this uid and not a symlink; the id is `[A-Za-z0-9_-]{1,64}`; an existing `<id>.partial` or `<id>.rec` is refused.
- Lines over 64 KiB are dropped with `lineTooLong`; garbage gets `badRequest`; the helper keeps serving.
- Microphone-only recordings are accepted since R5 (the session now leaves `starting` on the first microphone chunk; duration of an audio-only recording is the end of its last chunk).

## Known issue found in R4 (R3 `MovieWriter`, not changed here)

A fragmented mp4 (1 s fragments) written in real time sometimes fails at finalize with AVFoundation error -16341 once the recording
crosses a fragment boundary, and `RecordSession` then removes the partial (state `failed`, footage lost). Measured on this Mac
(arm64, macOS 27.2): 0 of 60 runs at 0.8 s; 10 of 50 at 1.6 s with audio on a shared-queue source; 2 of 60 at 2.3 s after the source was
reworked to pace audio on the video tick (the current source); video only 0 of 30 at 1.5 s, but a 2.8 s pause test failed once; the R3
`monio-recorder-kill-probe mp4-frag` (single thread, its own pacing) failed 1 of 40 at 1.6 s. Without fragments: 0 of 50. So it is the
writer plus real-time timing, not this helper. Fix belongs in `MonioRecorder` (R3 owner): keep the partial on writer failure and find the
trigger. Helper tests that record longer than 1 s retry up to 3 times and print a `NOTE`; the Rust e2e tests stay under 1 s.

## R5: ScreenCaptureKit and microphone sources (code and permission-free tests only)

Status legend: REAL = observed on this machine with the real API, SIMULATED = unit-tested with fake `CMSampleBuffer`s through the
same code, NOT VERIFIED = written but never run against the real API. **Nothing in R5 was run against ScreenCaptureKit, a real
display, or a real microphone.**

`start` spec for `--source screen|window` (extra fields): `target: {kind: "display"|"window", id: <u32>}` (kind must match the helper's
`--source`; the host approved the target already, the helper only checks that the id exists, else `targetNotFound`), `fps` (30, 1..60),
`pixelScale` (1.0, 0.25..4; pixels = target size in points x scale, rounded down to even), `showsCursor` (true), `video`, `systemAudio`,
`mic`, `cursor` (`embedded` default, `separate`, `both`), `pointerHz` (120, 30..125). A microphone-only start needs no target and no
Screen Recording.

- **Cursor mode.** `cursor: "embedded"` is today's behaviour (the cursor is in the pixels, no pointer track). `separate` sets the SCK
  stream `showsCursor = false` and writes a pointer track (`pointer.json` + a `.pointer` manifest track); `both` keeps the embedded
  cursor and still writes the track. When `cursor` is set, `showsCursor` must be absent (`badRequest`); legacy `showsCursor` keeps
  working when `cursor` is absent. `separate`/`both` need `video: true`. Cursor requests are handled before `start` replies:
  `separate`/`both` read the pointer and target rect once before anything exists; if either fails the mode falls back to `embedded`
  before the stream is configured and the reply carries `"cursor":"embedded","cursorFallback":"pointerUnavailable"`. Successful replies
  carry `"cursor"` with the effective mode and no `cursorFallback`. Embedded recordings keep today's manifest (no `cursorInVideo`, no
  pointer track).
- **Pointer sampler** (`PointerSampler.swift`, polling only, no event tap and no keyboard API): a timer on `monio.recordhelper.pointer`
  polls at `pointerHz`; position is normalized to the captured rect (`captureNormalized`, origin top-left), held-state changes give
  `down`/`up`, motion gives `move`/`drag`, and cursor kind is read on the main queue at most every 200 ms (only non-arrow kinds are
  written; `includeKeys` is always `false`). Clicks come from the age of the last left-mouse-down event (`now - age`) into a sorted
  `clicks` list; one click is accepted only when later than the last by more than half a tick and not before the sampler started, and
  clicks outside the target are dropped. Idle ticks are skipped and the last skipped sample is written before the next change; leaving
  the target writes one clamped `visible: false` sample and then nothing until the pointer returns. `stop()` writes the held sample at
  the stop time. Synthetic source uses a deterministic probe in 320x180 with a click every 2 s and no system API; displays use
  `CGDisplayBounds`, windows `CGWindowListCopyWindowInfo` bounds (20 ms cache).

- **Permissions, read-only.** `screenRecordingNotGranted` (video or system audio; `CGPreflightScreenCaptureAccess`) and
  `microphoneNotGranted` (`AVCaptureDevice.authorizationStatus` must be `.authorized`) refuse `start` before any directory, session or
  source exists. No request API, no `tccutil`, no TCC.db, no dialog clicking; a test greps the sources for those names. SIMULATED
  (injected `PermissionProbe`): refusal for every non-authorized mic status, no source created, nothing written.
  Nothing records until a valid `start` names the source; `state`/`pause`/`stop` and shutdown never start anything. SIMULATED.
- **Screen/window source** (`SCKSource.swift`): `SCStream`, filter for a display or `desktopIndependentWindow` (never a display crop), BGRA,
  `queueDepth` 5, `minimumFrameInterval` from fps; pixel buffers go to `MovieWriter` unchanged (no JPEG, no MediaHub). NOT VERIFIED.
- **System audio**: `capturesAudio`, `excludesCurrentProcessAudio`, 48 kHz stereo, becomes video.mp4's second track. NOT VERIFIED.
- **Microphone**: `AVCaptureSession` + `AVCaptureAudioDataOutput` converted to 48 kHz mono Float32, written to `mic.m4a`. NOT VERIFIED.
- **After the stream** (`SampleIngest.swift`, SIMULATED with a `FrameSource` fake feeding `CMSampleBuffer`s built from `CVPixelBuffer`s):
  BGRA only (others skipped and counted), stride padding, odd sizes, frames of another size dropped and counted, idle/blank SCK frames
  skipped, PCM planar/interleaved Float32 and Int16 with mono/stereo conversion, drops counted and never blocking.
- **Clock**: every sample's presentation timestamp is mapped to host ns (host-clock PTS used as is; a foreign clock through one shared
  offset), so a late first frame (writer init 0.1-0.2 s) and queueing delay do not shift the timeline; audio and video share the origin;
  pause is gapless. SIMULATED (negative control below). Whether real SCK/AVCapture PTS are on `hostNowNs()`'s clock is NOT VERIFIED
  (both are mach-time based; the foreign-clock offset path covers the other case).
- **Source ends by itself** (display unplugged, window closed, `SCStreamError`): the file is finalized as complete, reason `sourceEnded`,
  never deleted; before the first frame the start fails with `sourceFailed` and leaves nothing. SIMULATED; the real callback NOT VERIFIED.
- Mic-only: session goes to `recording` on the first audio. SIMULATED.

### OWNER-RUN real checks (not run by an agent)

Who gets the grant (T1): macOS attributes Screen Recording and Microphone to the *responsible process*. Started from Terminal or an IDE,
that is Terminal/the IDE; started by `monio-host`, the grant must be on the host or the embedding app that spawns the helper (the
helper inherits the responsibility; if it does not, grant the helper binary itself). Grant it by hand in System Settings > Privacy &
Security; the helper will not prompt.

1. Build: `cd swift && swift build -c release --product monio-record-helper` (binary in `.build/release/`).
2. Permission-gated test (skips itself unless both hold): `MONIO_REAL_SCK=1 TMPDIR=$HOME/.xross-tmp swift test --filter MonioRecordHelperTests.RealCaptureTests`.
   PASS = 1 test executed (not skipped), 0 failures: a 3 s main-display recording, readable mp4, 1 video track, duration 3.0 +- 0.5 s.
3. CLI, 3 s recording (display id from `swift run monio-permissions` or `system_profiler SPDisplaysDataType`; the main display is usually 1):
   ```
   D=$(mktemp -d "$HOME/.xross-tmp/r5.XXXX") && chmod 700 "$D"
   ( printf '%s\n' '{"id":1,"cmd":"start","spec":{"recordingId":"real0001","dir":"'"$D"'","video":true,"systemAudio":true,"mic":false,"target":{"kind":"display","id":1},"fps":30}}'
     sleep 3; printf '%s\n' '{"id":2,"cmd":"stop"}'; sleep 1 ) | .build/release/monio-record-helper --source screen --recordings-dir "$D"
   ffprobe -v error -show_entries stream=codec_type,codec_name,width,height,duration -of compact "$D/real0001.rec/video.mp4"
   ```
   PASS = reply 1 `{"ok":true,"state":"recording"}`, reply 2 `"state":"done"`, `real0001.rec` exists (no `.partial`), ffprobe shows an h264
   video stream and (with systemAudio) an aac stream, durations about 3 s. `--source window` with `"target":{"kind":"window","id":<CGWindowID>}`
   likewise. Add `"mic":true` for `mic.m4a`.
4. Refusal check (no prompt may appear): run step 3 from a process without the grant: PASS = `{"error":"screenRecordingNotGranted"}`, empty `$D`, no system dialog.
5. Source-ended check: while recording, close the target window: PASS = terminal event `done`, reason `sourceEnded`, the `.rec` is playable.
6. Clean up: `rm -rf "$D"`.

Not done in R5: the Rust host spec fields and error mapping (`record_helper.rs` still sends no `target` and maps unknown codes to
`SourceFailed`); the host must send `target` before `--source screen|window` works end to end.
