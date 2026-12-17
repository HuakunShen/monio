# monio-record-helper (slice R4)

Helper process for the host's `record` group (`monio-host --record-helper ABS_PATH`). Line JSON over stdio; one recording per
process; the host spawns it at `record.start`, never at host start. Built on `MonioRecorder.RecordSession`.

- `monio-record-helper --recordings-dir ABS_DIR [--source synthetic|screen|window]`. Commands: `start {spec}`, `pause`, `resume`,
  `stop`, `state`; replies matched by `id`; unsolicited `{"event":"state",...}` lines (the terminal one carries `dir`, `durationMs`).
- **SYNTHETIC sources only.** Gradient frames at 320x180/30 fps and a sine tone (48 kHz) made in the helper, no capture API, no
  permission prompt. `--source screen|window` starts but every `start` is refused with `unsupportedSource` until slice R5.
- Records nothing until a valid `start`. Finalizes (`<id>.partial` -> `<id>.rec`, one rename) on `stop`, on stdin close (host died)
  and on SIGTERM; then exits 0. `stop` is idempotent; `maxDurationS` / `maxBytes` end the recording inside the helper.
- Paths: the only directory it writes in is `--recordings-dir`; `start.dir` must equal it (absolute, no `..`), be a plain 0700
  directory of this uid and not a symlink; the id is `[A-Za-z0-9_-]{1,64}`; an existing `<id>.partial` or `<id>.rec` is refused.
- Lines over 64 KiB are dropped with `lineTooLong`; garbage gets `badRequest`; the helper keeps serving.
- Microphone-only recordings are refused (`badRequest`): `RecordSession` only reaches `recording` on a video frame or system audio.

## Known issue found in R4 (R3 `MovieWriter`, not changed here)

A fragmented mp4 (1 s fragments) written in real time sometimes fails at finalize with AVFoundation error -16341 once the recording
crosses a fragment boundary, and `RecordSession` then removes the partial (state `failed`, footage lost). Measured on this Mac
(arm64, macOS 27.2): 0 of 60 runs at 0.8 s; 10 of 50 at 1.6 s with audio on a shared-queue source; 2 of 60 at 2.3 s after the source was
reworked to pace audio on the video tick (the current source); video only 0 of 30 at 1.5 s, but a 2.8 s pause test failed once; the R3
`monio-recorder-kill-probe mp4-frag` (single thread, its own pacing) failed 1 of 40 at 1.6 s. Without fragments: 0 of 50. So it is the
writer plus real-time timing, not this helper. Fix belongs in `MonioRecorder` (R3 owner): keep the partial on writer failure and find the
trigger. Helper tests that record longer than 1 s retry up to 3 times and print a `NOTE`; the Rust e2e tests stay under 1 s.
