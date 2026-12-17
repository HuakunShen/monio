// monio-obs-demo: publish tracks to a loopback URL for an OBS Browser Source.
//   monio-obs-demo [--seconds N] [--window <app-substring>] [--system-audio] [--obs-add <scene>]
// --obs-add creates a Browser Source "Monio" in that scene via obs-websocket (user enables the server; password in env MONIO_OBS_PASSWORD, port MONIO_OBS_PORT).
// Default is the synthetic pattern + tone (SIMULATED). --window / --system-audio use real capture (need Screen Recording).
import Foundation
import MonioCapture
import MonioHostClient
import MonioHostSource
import MonioMediaCore
import MonioOBSBridge
import MonioOBSControl
import MonioScreenTrack
import MonioSystemAudio

let args = CommandLine.arguments
let hub = MediaHub()
hub.register(TestPatternVideo()); hub.register(TestToneAudio()); hub.register(SystemAudioSource())
let server = BridgeServer(hub: hub)

func log(_ s: String) { FileHandle.standardError.write(Data((s + "\n").utf8)) }

Task {
  var vid = "test-video", aud = "test-audio"
  if let i = args.firstIndex(of: "--window"), i + 1 < args.count {
    let q = args[i + 1].lowercased()
    do {
      let ws = try await MonioCapture.listWindows()
      if let w = ws.first(where: { $0.app.lowercased().contains(q) && $0.frame.width > 200 }) {
        hub.register(WindowSource(window: w)); vid = "window:\(w.windowID)"; log("window: \(w.app) / \(w.title)")
      } else { log("no matching window") }
    } catch { log("window list failed: \(error)") }
  }
  // --host-dir <runtime-dir>: consume the first target of a running `monio-host --helper-jpeg` (shared capture).
  if let i = args.firstIndex(of: "--host-dir"), i + 1 < args.count {
    hub.register(HostWindowSource(id: "host-window", label: "Host window", runtimeDir: args[i + 1])); vid = "host-window"
    if args.contains("--host-audio") { hub.register(HostAudioSource(runtimeDir: args[i + 1])); aud = "host-audio" }
  }
  if args.contains("--system-audio") { aud = "system-audio" }
  do { try server.start() } catch { log("server: \(error)"); exit(1) }
  let pub = server.publish(PublicationSpec(video: vid, audio: aud))
  print(pub.url); fflush(stdout)
  if let i = args.firstIndex(of: "--obs-add"), i + 1 < args.count {
    let env = ProcessInfo.processInfo.environment
    do {
      let c = try OBSClient(port: Int(env["MONIO_OBS_PORT"] ?? "4455") ?? 4455, password: env["MONIO_OBS_PASSWORD"] ?? "")
      try await c.connect()
      log("OBS \(try await c.version())")
      let id = try await c.addBrowserSource(scene: args[i + 1], name: "Monio", url: pub.url)
      log("added Browser Source Monio (\(id)); start/stop recording stays with you")
    } catch { log("obs-add failed: \(error)") }
  }
  if let i = args.firstIndex(of: "--seconds"), i + 1 < args.count, let s = Double(args[i + 1]) {
    DispatchQueue.main.asyncAfter(deadline: .now() + s) { server.unpublish(pub); server.stop(); exit(0) }
  }
}
dispatchMain()
