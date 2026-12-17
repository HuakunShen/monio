// monio-obs-demo: publish the synthetic test pattern + tone to a loopback URL for an OBS Browser Source.
//   monio-obs-demo [--seconds N]      prints the URL, runs until N seconds pass (default: until Ctrl-C)
import Foundation
import MonioMediaCore
import MonioOBSBridge

let hub = MediaHub()
hub.register(TestPatternVideo()); hub.register(TestToneAudio())
let server = BridgeServer(hub: hub)
try server.start()
let pub = server.publish(PublicationSpec(video: "test-video", audio: "test-audio"))
print(pub.url); fflush(stdout)
let args = CommandLine.arguments
if let i = args.firstIndex(of: "--seconds"), i + 1 < args.count, let s = Double(args[i + 1]) {
  DispatchQueue.main.asyncAfter(deadline: .now() + s) { server.unpublish(pub); server.stop(); exit(0) }
}
dispatchMain()
