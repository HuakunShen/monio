// Sources, live preview, Browser Source publishing and OBS scene control.
//
// Factored from MonioSampleApp's `Model` (App.swift, which stays as it was): same hub, bridge and OBS client calls,
// but permission state comes from MonioPermissionKit instead of MonioConsent, and nothing is requested here except
// from an explicit button (`PermissionsModel.requestAccess`). The OBS password is never stored.

import AppKit
import MonioCamera
import MonioCapture
import MonioHostClient
import MonioHostSource
import MonioMediaCore
import MonioMic
import MonioOBSBridge
import MonioOBSControl
import MonioScreenTrack
import MonioSystemAudio

final class LevelBox: @unchecked Sendable {
  private let lock = NSLock()
  private var value: Float = 0
  func update(_ peak: Float) { lock.lock(); value = max(value, peak); lock.unlock() }
  func takeDecayed() -> Float { lock.lock(); defer { lock.unlock() }; let r = value; value *= 0.5; return r }
}

@MainActor
final class MediaModel: ObservableObject {
  let hub = MediaHub()
  let server: BridgeServer
  @Published var videoTracks: [TrackInfo] = []
  @Published var audioTracks: [TrackInfo] = []
  @Published var video: String? { didSet { rewire() } }
  @Published var audio: String? { didSet { rewire() } }
  @Published var preview: NSImage?
  @Published var level: Float = 0
  @Published var publication: Publication?
  @Published var viewers = 0
  @Published var status = ""
  @Published var obsScene = "Scene"
  /// MONIO_OBS_PASSWORD pre-fills the field for headless runs; the password is still never stored.
  @Published var obsPassword = ProcessInfo.processInfo.environment["MONIO_OBS_PASSWORD"] ?? ""
  @Published var obsNote = ""

  /// Runtime dir of a running host whose windows and system audio become tracks. Set by the app from the host model.
  var hostDir = ""
  /// Whether Screen Recording is allowed, so this build may list and capture windows itself.
  var screenAllowed = false

  private var obsInput: String?
  private var obsClient: OBSClient?
  private var videoSub: Subscription?, audioSub: Subscription?
  private var timer: Timer?
  private let lastPeak = LevelBox()
  private var started = false

  init() {
    server = BridgeServer(hub: hub)
    hub.register(TestPatternVideo())
    hub.register(TestToneAudio())
    hub.register(SystemAudioSource())
  }

  /// Start the meter timer once. Nothing captures until a source is chosen.
  func start() {
    guard !started else { return }
    started = true
    timer = Timer.scheduledTimer(withTimeInterval: 0.1, repeats: true) { [weak self] _ in
      Task { @MainActor in
        guard let self else { return }
        self.level = self.lastPeak.takeDecayed()
        self.viewers = self.server.viewerCount
      }
    }
    Task { await refreshSources() }
  }

  func refreshSources() async {
    for d in CameraSource.devices() { hub.register(CameraSource(deviceID: d.id, label: d.name)) }
    for d in MicSource.devices() { hub.register(MicSource(deviceUID: d.id, label: d.name)) }
    if screenAllowed, let windows = try? await MonioCapture.listWindows() {
      for w in windows where !w.title.isEmpty && w.frame.width > 200 { hub.register(WindowSource(window: w)) }
    }
    let dir = hostDir.trimmingCharacters(in: .whitespacesAndNewlines)
    if !dir.isEmpty {
      do {
        let client = try MonioHostClient.connect(runtimeDir: dir, name: "studio-list")
        defer { client.close() }
        _ = try client.openSession()
        for t in try client.targets() {
          hub.register(HostWindowSource(
            id: "host:\(t.app)|\(t.title ?? "")", label: "Host: \(t.app)", runtimeDir: dir, match: (t.app, t.title)))
        }
        hub.register(HostAudioSource(runtimeDir: dir))
        status = ""
      } catch { status = "host: \(error)" }
    }
    let all = hub.tracks()
    videoTracks = all.filter { $0.kind == .video }
    audioTracks = all.filter { $0.kind == .audio }
  }

  /// (Re)subscribe to the selected tracks. Dropping a subscription stops a capture nobody uses any more.
  func rewire() {
    videoSub = nil; audioSub = nil; preview = nil; status = ""
    let box = lastPeak
    do {
      if let v = video {
        videoSub = try hub.subscribe(v, video: { [weak self] frame in
          guard let image = NSImage(data: frame.data) else { return }
          Task { @MainActor in self?.preview = image }
        })
      }
      if let a = audio { audioSub = try hub.subscribe(a, audio: { chunk in box.update(chunk.levels().peak) }) }
    } catch { status = "\(error)" }
    if let p = publication { server.unpublish(p); publication = nil }
    if server.isListening { server.stop() }
  }

  func togglePublish() {
    if let p = publication { server.unpublish(p); publication = nil; server.stop(); return }
    guard video != nil || audio != nil else { status = "Pick a source first"; return }
    do {
      if !server.isListening { try server.start() }
      publication = server.publish(PublicationSpec(video: video, audio: audio))
    } catch { status = "\(error)" }
  }

  /// Create (or retarget) a Browser Source in OBS through obs-websocket. The user enabled the server and typed the
  /// password here; nothing is read from OBS's config, and recording or streaming is never started.
  func addToOBS() {
    guard let p = publication else { obsNote = "Publish first"; return }
    let scene = obsScene, password = obsPassword, url = p.url
    obsNote = "Connecting…"
    Task {
      do {
        let client: OBSClient
        if let existing = obsClient { client = existing } else {
          client = try OBSClient(password: password); try await client.connect(); obsClient = client
        }
        if let id = obsInput {
          try await client.updateURL(inputUuid: id, url: url); obsNote = "Updated Browser Source in OBS"
        } else {
          obsInput = try await client.addBrowserSource(scene: scene, name: "Monio", url: url)
          obsNote = "Added Browser Source “Monio” to \(scene)"
        }
      } catch { obsClient = nil; obsNote = "OBS: \(error)" }
    }
  }

  func copyURL() {
    guard let url = publication?.url else { return }
    NSPasteboard.general.clearContents()
    NSPasteboard.general.setString(url, forType: .string)
  }
}
