// Monio Sample App: pick a video and an audio source, see them live, hand them to OBS as a Browser Source URL.
// Phase 1: no virtual driver. Sources are only started while something consumes them (preview or OBS).
import AppKit
import AVFoundation
import MonioCamera
import MonioCapture
import MonioConsent
import MonioMediaCore
import MonioHostClient
import MonioHostSource
import MonioMic
import MonioOBSControl
import Security
import MonioScreenTrack
import MonioSystemAudio
import SwiftUI

@MainActor
final class Model: ObservableObject {
  let hub = MediaHub()
  @Published var videoTracks: [TrackInfo] = []
  @Published var audioTracks: [TrackInfo] = []
  @Published var video: String? { didSet { rewire() } }
  @Published var audio: String? { didSet { rewire() } }
  @Published var preview: NSImage?
  @Published var level: Float = 0
  @Published var publication: HostObsPublication?
  @Published var viewers = 0
  @Published var status = ""
  @Published var obsScene = "Scene"
  /// MONIO_OBS_PASSWORD pre-fills the field (headless/automated runs); the password is still never stored.
  /// Runtime dir of a running `monio-host --enable-obs --helper-jpeg` (env MONIO_HOST_DIR pre-fills it).
  @Published var hostDir = ProcessInfo.processInfo.environment["MONIO_HOST_DIR"] ?? ""
  @Published var obsPassword = ProcessInfo.processInfo.environment["MONIO_OBS_PASSWORD"] ?? ""
  @Published var obsNote = ""
  private var obsInput: String?
  private var obsClient: OBSClient?
  private var obsHostClient: MonioHostClient?
  private let obsQueue = DispatchQueue(label: "monio.sample.obspush")
  private var vSub: Subscription?, aSub: Subscription?
  private var pushVideoSub: Subscription?, pushAudioSub: Subscription?
  private var timer: Timer?
  private let lastPeak = LevelBox()
  @Published var screenGranted = false
  @Published var camAuth = ""
  @Published var micAuth = ""

  init() {
    hub.register(TestPatternVideo()); hub.register(TestToneAudio())
    hub.register(SystemAudioSource())
    refreshPermissions(); Task { await refreshSources() }
    timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
      Task { @MainActor in
        guard let self else { return }
        self.level = self.lastPeak.takeDecayed()
        if let client = self.obsHostClient, self.publication != nil {
          let q = self.obsQueue
          self.viewers = await Task.detached { q.sync { (try? client.obsStatus().viewerCount) ?? 0 } }.value
        }
      }
    }
  }

  func refreshPermissions() {
    screenGranted = MonioConsent.check("screen.read").state == .granted
    camAuth = Self.name(CameraSource.authorization); micAuth = Self.name(MicSource.authorization)
  }
  static func name(_ s: AVAuthorizationStatus) -> String {
    switch s { case .authorized: "granted"; case .denied: "denied"; case .restricted: "restricted"; default: "not asked" }
  }

  func refreshSources() async {
    for d in CameraSource.devices() { hub.register(CameraSource(deviceID: d.id, label: d.name)) }
    for d in MicSource.devices() { hub.register(MicSource(deviceUID: d.id, label: d.name)) }
    if screenGranted, let ws = try? await MonioCapture.listWindows() {
      for w in ws where !w.title.isEmpty && w.frame.width > 200 { hub.register(WindowSource(window: w)) }
    }
    // Optional: when MONIO_HOST_DIR points at a running `monio-host --helper-jpeg`, its window targets become tracks and
    // this app consumes the host's capture instead of opening its own SCStream (one capture shared with CUA agents).
    if !hostDir.isEmpty {
      let dir = hostDir.trimmingCharacters(in: .whitespacesAndNewlines)
      do {
        let c = try MonioHostClient.connect(runtimeDir: dir, name: "sample-list")
        defer { c.close() }
        _ = try c.openSession()
        for t in try c.targets() {
          hub.register(HostWindowSource(id: "host:\(t.app)|\(t.title ?? "")", label: "Host: \(t.app)", runtimeDir: dir, match: (t.app, t.title)))
        }
        hub.register(HostAudioSource(runtimeDir: dir))  // appears in the audio picker as "Host system audio"
        status = ""
      } catch { status = "host: \(error)" }
    }
    let all = hub.tracks()
    videoTracks = all.filter { $0.kind == .video }; audioTracks = all.filter { $0.kind == .audio }
  }

  func askCamera() { Task { _ = await CameraSource.requestAccess(); refreshPermissions() } }
  func askMic() { Task { _ = await MicSource.requestAccess(); refreshPermissions() } }

  /// (Re)subscribe to the selected tracks. Dropping a subscription stops a capture nobody uses any more.
  func rewire() {
    vSub = nil; aSub = nil; preview = nil; status = ""
    let box = lastPeak
    do {
      if let v = video {
        vSub = try hub.subscribe(v, video: { [weak self] f in
          guard let img = NSImage(data: f.data) else { return }
          Task { @MainActor in self?.preview = img }
        })
      }
      if let a = audio { aSub = try hub.subscribe(a, audio: { c in box.update(c.levels().peak) }) }
    } catch { status = "\(error)"; refreshPermissions() }
    if publication != nil { stopPublishing() }
  }

  func togglePublish() {
    if publication != nil { stopPublishing(); return }
    guard video != nil || audio != nil else { status = "Pick a source first"; return }
    let dir = hostDir.trimmingCharacters(in: .whitespacesAndNewlines)
    guard !dir.isEmpty else { status = "Set monio-host runtime dir to publish via native/obs"; return }
    let selectedVideo = video, selectedAudio = audio
    Task {
      do {
        let (client, pub) = try await Task.detached { () -> (MonioHostClient, HostObsPublication) in
          let c = try MonioHostClient.connect(runtimeDir: dir, name: "sample-obs")
          let (_, granted) = try c.openSessionGranted(request: ["obs.publish"])
          guard granted.contains("obs.publish") else {
            c.close()
            throw MonioHostError(code: "notAuthorized", stage: "session.open", message: "obs.publish not granted", retryable: false, reason: "notGranted")
          }
          return (c, try c.obsPublish(video: selectedVideo, audio: selectedAudio))
        }.value
        obsHostClient = client
        publication = pub
        let q = obsQueue
        if let v = selectedVideo {
          pushVideoSub = try? hub.subscribe(v, video: { f in
            guard f.format == "image/jpeg", f.data.count <= 170_000 else { return }
            q.async { _ = try? client.obsPushFrame(id: pub.id, jpeg: f.data, width: f.width, height: f.height, ptsNs: f.ptsNs) }
          })
        }
        if let a = selectedAudio {
          pushAudioSub = try? hub.subscribe(a, audio: { c in
            q.async { _ = try? client.obsPushAudio(id: pub.id, pcmF32: c.data, sampleRate: c.sampleRate, channels: c.channels, frames: c.frames, ptsNs: c.ptsNs) }
          })
        }
      } catch { status = "\(error)" }
    }
  }

  private func stopPublishing() {
    pushVideoSub = nil; pushAudioSub = nil
    let prev = publication; publication = nil; viewers = 0
    if let client = obsHostClient {
      obsHostClient = nil
      obsQueue.async {
        if let prev { try? client.obsUnpublish(id: prev.id) }
        try? client.obsStop()
        client.close()
      }
    }
  }
  /// Optional: create (or retarget) a Browser Source in OBS through obs-websocket. The user enabled the server and
  /// typed the password here; nothing is read from OBS's config, and recording/streaming is never started.
  func addToOBS() {
    guard let p = publication else { obsNote = "Publish first"; return }
    let scene = obsScene, pw = obsPassword, url = p.url
    obsNote = "Connecting…"
    Task {
      do {
        let c: OBSClient
        if let existing = obsClient { c = existing } else {
          c = try OBSClient(password: pw); try await c.connect(); obsClient = c
        }
        if let id = obsInput { try await c.updateURL(inputUuid: id, url: url); obsNote = "Updated Browser Source in OBS" }
        else { obsInput = try await c.addBrowserSource(scene: scene, name: "Monio", url: url); obsNote = "Added Browser Source “Monio” to \(scene)" }
      } catch { obsClient = nil; obsNote = "OBS: \(error)" }
    }
  }
  func copyURL() {
    guard let u = publication?.url else { return }
    NSPasteboard.general.clearContents(); NSPasteboard.general.setString(u, forType: .string)
  }
}

final class LevelBox: @unchecked Sendable {
  private let l = NSLock(); private var v: Float = 0
  func update(_ p: Float) { l.lock(); v = max(v, p); l.unlock() }
  func takeDecayed() -> Float { l.lock(); defer { l.unlock() }; let r = v; v *= 0.5; return r }
}

struct ContentView: View {
  @StateObject var m = Model()
  var body: some View {
    VStack(alignment: .leading, spacing: 12) {
      HStack(alignment: .top, spacing: 16) {
        VStack(alignment: .leading, spacing: 8) {
          Text("Video source").font(.headline)
          Picker("", selection: $m.video) {
            Text("None").tag(String?.none)
            ForEach(m.videoTracks, id: \.id) { Text($0.label).tag(String?.some($0.id)) }
          }.labelsHidden()
          Text("Audio source").font(.headline)
          Picker("", selection: $m.audio) {
            Text("None").tag(String?.none)
            ForEach(m.audioTracks, id: \.id) { Text($0.label).tag(String?.some($0.id)) }
          }.labelsHidden()
          ProgressView(value: Double(min(1, m.level))).frame(width: 220)
          Button("Refresh sources") { Task { await m.refreshSources() } }
          HStack {
            TextField("monio-host runtime dir (optional)", text: $m.hostDir).frame(width: 190)
            Button("Use host") { Task { await m.refreshSources() } }
          }
          Divider()
          Text("Permissions").font(.headline)
          HStack { Text("Screen / system audio: \(m.screenGranted ? "granted" : "not granted")") }
          HStack { Text("Camera: \(m.camAuth)"); if m.camAuth == "not asked" { Button("Ask") { m.askCamera() } } }
          HStack { Text("Microphone: \(m.micAuth)"); if m.micAuth == "not asked" { Button("Ask") { m.askMic() } } }
        }.frame(width: 260, alignment: .leading)
        ZStack {
          Color.black
          if let img = m.preview { Image(nsImage: img).resizable().aspectRatio(contentMode: .fit) }
          else { Text("No video").foregroundStyle(.secondary) }
        }.frame(width: 480, height: 270).cornerRadius(6)
      }
      Divider()
      HStack {
        Button(m.publication == nil ? "Publish to OBS" : "Stop publishing") { m.togglePublish() }
          .keyboardShortcut(.defaultAction)
        if let p = m.publication {
          Text(p.url).font(.system(.caption, design: .monospaced)).textSelection(.enabled).lineLimit(1)
          Button("Copy URL") { m.copyURL() }
          Text("viewers: \(m.viewers)")
        }
      }
      if m.publication != nil {
        HStack {
          TextField("OBS scene", text: $m.obsScene).frame(width: 140)
          SecureField("OBS WebSocket password", text: $m.obsPassword).frame(width: 190)
          Button("Add to OBS") { m.addToOBS() }
          Text(m.obsNote).font(.caption).foregroundStyle(.secondary)
        }
      }
      Text(m.publication == nil
           ? "OBS: add a Browser Source and paste the URL shown after publishing. No plugin or driver needed."
           : "In OBS: Sources + → Browser → paste this URL, tick “Control audio via OBS”, 1280×720.")
        .font(.caption).foregroundStyle(.secondary)
      if !m.status.isEmpty { Text(m.status).foregroundStyle(.red).font(.caption) }
    }.padding(16).frame(minWidth: 780)
  }
}

@main
struct SampleApp: App {
  var body: some Scene { WindowGroup("Monio Sample") { ContentView() } }
}
