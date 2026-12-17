# Crash readability of AVAssetWriter output (design 05, section 2.5 [?])

Question: is an mp4 or m4a written with `AVAssetWriter` readable after the writing process is `SIGKILL`ed mid-recording?

REAL results, measured on this Mac (macOS 27.2, arm64, 2026-12-18) by `Sources/MonioRecorderKillProbe` (synthetic 640x360
BGRA frames at ~30 fps plus PCM audio, real AVAssetWriter encoding), killed with `kill -9`, then opened with `AVURLAsset`
(`isReadable`, `duration`, tracks) and `ffprobe`. Repeated as XCTest in `Tests/MonioRecorderTests/KillRecoveryTests.swift`.
"Wall" is the time from process start to the kill, including about 0.5 s of startup.

| Config | Wall | Leftover size | AVURLAsset | ffprobe | Recovered duration |
|---|---|---|---|---|---|
| mp4, default (no fragments) | 3.5 s | 244 KB | NOT readable ("Cannot Open") | `moov atom not found` | none, footage lost |
| mp4, `movieFragmentInterval` 1 s, `shouldOptimizeForNetworkUse` false | 3.5 s | 236 KB | readable, 1 video + 1 audio track | h264 + aac | 1.10 s |
| mp4 fragmented 1 s | 2 s | 84 KB | NOT readable (no fragment flushed yet) | n/a | none |
| mp4 fragmented 1 s | 6 s | 589 KB | readable, 1 video + 1 audio | n/a | 3.02 s |
| mp4 fragmented 1 s | 9 s | 1.13 MB | readable, 1 video + 1 audio | n/a | 5.00 s |
| m4a (AAC), default | 3.5 s | 9 KB | NOT readable | `moov atom not found` | none |
| m4a fragmented 1 s | 3.5 s | 10 KB | readable, 1 audio | aac | 1.96 s |
| m4a fragmented 1 s | 2 s | 5.8 KB | readable | n/a | 0.96 s |
| m4a fragmented 1 s | 9 s | 46 KB | readable | n/a | 6.97 s |
| caf (LPCM via AVAudioFile) | 3.5 s | 561 KB | readable | pcm_f32le | 2.90 s |
| caf | 9 s | 1.4 MB | readable | n/a | 7.40 s |
| Controls: clean `finish` after 2 s (mp4 frag, m4a, caf) | 2 s | | readable | | 2.08 / 1.66 / 1.70 s |

## Findings

1. A default (non-fragmented) mp4 or m4a is **lost** on SIGKILL: the `moov` atom is only written at finish.
2. With `movieFragmentInterval` set, both **mp4 (H.264 + AAC) and m4a (AAC) are readable** after SIGKILL. The `.m4a` container does accept fragments.
3. Loss is the tail: roughly 2 s of m4a and 2 to 4 s of mp4 at a 1 s interval (the writer flushes a fragment late, and the first fragment must exist before anything is readable). A recording killed before its first fragment is lost.
4. CAF (LPCM) is readable with the smallest loss (about 0.6 to 1.6 s) but is large (about 190 KB/s mono Float32) and needs a transcode at finalize.

## Chosen format

Fragmented MP4 for `video.mp4` and fragmented M4A for `mic.m4a` / `system-audio.m4a`, `movieFragmentInterval` = 1 s,
`shouldOptimizeForNetworkUse` = false (`RecordOptions.fragmentInterval`, default 1.0). The design's CAF fallback is NOT needed and is not used
by `RecordSession`; `AudioFileWriter.Container.caf` stays available for later. The design's 2 s default is replaced by 1 s to cut the tail loss.
A clean finish writes the final `moov`, so a finished file is an ordinary mp4/m4a.

NOT verified: kill timing finer than the table, ffprobe on the m4a/mp4 beyond the rows marked (both were checked at 3.5 s), real ScreenCaptureKit input, sleep/wake, Intel.

## Flake investigation (R3-fix, 2026-12-18)

Symptom (found by R4): a fragmented mp4 sometimes fails at `finishWriting` with AVFoundation -11800 / OSStatus **-16341** once the
recording passes a fragment boundary, and `RecordSession` deleted the partial.

Measurement: `monio-recorder-kill-probe rt-frag <file> 3` (pre-generated 640x360 BGRA frames, 30 fps deadline pacing, 48 kHz stereo audio,
1 s fragments, finish after 3 s), 60 runs per row (3 rows ran 3 in parallel). `FlakeLoopTests` repeats it
(`MONIO_FLAKE_RUNS=60 swift test --filter FlakeLoopTests`; `MONIO_REORDER=1` reintroduces the cause).
Observations: the writer status stays `.writing` until finish, so the error only surfaces there; failures happen with 0 dropped frames, so
backpressure is a symptom at most.

| Change tried (one at a time) | Failed / 60 |
|---|---|
| Baseline (H.264 High, default reordering) | 27 |
| Video-only (no audio track) | 16 |
| Video timescale 90000 instead of 1e9 | 23 |
| `endSession(atSourceTime:)` before finish | 25 |
| `expectsMediaDataInRealTime = false` | 24 |
| 0.5 s wait before `markAsFinished` | 23 |
| Fragment interval 2 s (fewer boundaries) | 3 |
| **`AVVideoAllowFrameReorderingKey: false`** | **0** |
| Fixed code, confirmation run | **0 / 100** |
| Negative control: reordering back on (`MONIO_REORDER=1`) | 18 / 40 |

Cause: H.264 B-frame reordering (the High profile default) gives the encoder out-of-order output with composition offsets; the fragment writer cannot
close a fragment cleanly in some timings. It is independent of audio, timescale and finish ordering. Fix: `MovieWriterConfig.allowFrameReordering`
(default false) is passed as `AVVideoAllowFrameReorderingKey`. Cost: slightly lower compression, irrelevant for a recorder.

Also changed: `MovieWriter.failureDescription` surfaces the real `writer.error`; `finish()` no longer deletes the file when the writer failed
(a fragmented file is usually readable); `RecordSession` on a writer failure with frames written keeps `<id>.partial` (never renamed to `.rec`) and writes
`manifest.json` with `completeness: recoveredPartial`, `state: failed`, `reason: "writerFailed: <error>"`.
Residual: none measured at 3 s (0/160 fixed runs); longer runs (minutes) are NOT verified.
