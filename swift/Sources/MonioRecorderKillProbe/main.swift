// Subprocess for the crash-recovery matrix: records synthetic frames and PCM in real time until it is SIGKILLed.
// usage: monio-recorder-kill-probe <mode> <outPath> [finishAfterSec]
// modes: mp4-default | mp4-frag | m4a-default | m4a-frag | caf
import Foundation
import MonioRecorder

let args = CommandLine.arguments
guard args.count >= 3 else { FileHandle.standardError.write(Data("usage: <mode> <out> [finishAfterSec]\n".utf8)); exit(2) }
let mode = args[1]
let url = URL(fileURLWithPath: args[2])
let finishAfter = args.count > 3 ? Double(args[3]) : nil
let t0 = hostNowNs()
var clock = RecordingClock()
var audioFrame = 0
func announce() { print("started"); fflush(stdout) }

func done(_ u: URL?) -> Never { print("finished \(u?.path ?? "nil")"); fflush(stdout); exit(u == nil ? 1 : 0) }

if mode.hasPrefix("mp4") {
  let w = MovieWriter(url: url, config: MovieWriterConfig(fps: 30, fragmentInterval: mode == "mp4-frag" ? 1.0 : nil, audioSampleRate: 48_000, audioChannels: 2))
  var i = 0
  var announced = false
  while true {
    let now = hostNowNs()
    guard let ms = clock.offer(hostNs: now), let pb = SyntheticFrames.gradient(width: 640, height: 360, index: i) else { continue }
    if w.appendVideo(pb, mediaNs: ms) && !announced { announce(); announced = true }
    // 33 ms of audio per frame (1584 frames at 48 kHz)
    w.appendAudio(AudioChunk.tone(sampleRate: 48_000, channels: 2, frames: 1600, startFrame: audioFrame), mediaNs: ms)
    audioFrame += 1600; i += 1
    if let f = finishAfter, Double(now - t0) / 1e9 >= f { done(w.finish()) }
    Thread.sleep(forTimeInterval: 1.0 / 30)
  }
} else {
  let container: AudioFileWriter.Container = mode == "caf" ? .caf : .m4a(fragmentInterval: mode == "m4a-frag" ? 1.0 : nil)
  let aw = AudioFileWriter(url: url, container: container, sampleRate: 48_000, channels: 1)
  var announced = false
  while true {
    let now = hostNowNs()
    if aw.append(AudioChunk.tone(sampleRate: 48_000, channels: 1, frames: 960, startFrame: audioFrame)) && !announced { announce(); announced = true }
    audioFrame += 960
    if let f = finishAfter, Double(now - t0) / 1e9 >= f { done(aw.finish()) }
    Thread.sleep(forTimeInterval: 0.02)
  }
}
