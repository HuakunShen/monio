// Sources, live preview, Browser Source publishing (via Rust `monio-host` `obs.*` RPC) and OBS scene control.
//
// Nothing connects or publishes automatically: user explicitly clicks "Publish to OBS" (requires `obs.publish`).
// Audio/video frames selected on `MediaHub` are pushed over `obs.pushFrame` / `obs.pushAudio` to `monio-native-obs`.

import AppKit
import MonioCamera
import MonioCapture
import MonioHostClient
import MonioHostSource
import MonioMediaCore
import MonioMic
import MonioOBSControl
import MonioScreenTrack
import MonioSystemAudio

struct OBSPublication: Sendable, Equatable {
  let id: String
  let url: String
}

private struct UncheckedSend<T>: @unchecked Sendable { let value: T }

final class LevelBox: @unchecked Sendable {
  private let lock = NSLock()
  private var value: Float = 0
  func update(_ peak: Float) { lock.lock(); value = max(value, peak); lock.unlock() }
  func takeDecayed() -> Float { lock.lock(); defer { lock.unlock() }; let r = value; value *= 0.5; return r }
}

private final class ActiveObsPushState: @unchecked Sendable {
  private let lock = NSLock()
  private var active = false
  private var publicationId = ""
  private var client: StudioHostClient?

  func set(client: StudioHostClient, publicationId: String) {
    lock.lock()
    self.client = client
    self.publicationId = publicationId
    self.active = true
    lock.unlock()
  }

  func clear() -> (client: StudioHostClient?, publicationId: String) {
    lock.lock()
    defer { lock.unlock() }
    let prev = (client, publicationId)
    active = false
    publicationId = ""
    client = nil
    return prev
  }

  func current() -> (client: StudioHostClient, publicationId: String)? {
    lock.lock()
    defer { lock.unlock() }
    guard active, let c = client, !publicationId.isEmpty else { return nil }
    return (c, publicationId)
  }
}

@MainActor
final class MediaModel: ObservableObject {
  let hub = MediaHub()
  @Published var videoTracks: [TrackInfo] = []
  @Published var audioTracks: [TrackInfo] = []
  @Published var video: String? { didSet { rewire() } }
  @Published var audio: String? { didSet { rewire() } }
  @Published var preview: NSImage?
  @Published var level: Float = 0
  @Published var publication: OBSPublication?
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
  /// Dedicated client provider for host-owned OBS bridge RPCs (falls back to `hostDir` if unset).
  var clientProvider: (() -> StudioHostClient?)?

  private var obsInput: String?
  private var obsClient: OBSClient?
  private var videoSub: Subscription?, audioSub: Subscription?
  private var pushVideoSub: Subscription?, pushAudioSub: Subscription?
  private var timer: Timer?
  private let lastPeak = LevelBox()
  private var started = false
  private let pushState = ActiveObsPushState()
  private let pushQueue = DispatchQueue(label: "monio.studio.obspush")
  private var statusPollInFlight = false
  /// Stay comfortably inside the 256 KiB RPC control frame cap after base64 + JSON envelope overhead.
  private let maxJpegPushBytes = 170_000

  init() {
    hub.register(TestPatternVideo())
    hub.register(TestToneAudio())
    hub.register(SystemAudioSource())
  }

  /// Start the meter timer once. Nothing captures until a source is chosen.
  func start() {
    guard !started else { return }
    started = true
    timer = Timer.scheduledTimer(withTimeInterval: 0.25, repeats: true) { [weak self] _ in
      Task { @MainActor in
        guard let self else { return }
        self.level = self.lastPeak.takeDecayed()
        self.pollOBSViewersIfActive()
      }
    }
    Task { await refreshSources() }
  }

  func hostDropped() {
    stopPublishingStateOnly()
    viewers = 0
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
    if publication != nil { unpublishFromHost() }
  }

  func togglePublish() {
    if publication != nil {
      unpublishFromHost()
      return
    }
    guard video != nil || audio != nil else { status = "Pick a source first"; return }
    let selectedVideo = video
    let selectedAudio = audio
    let externalDir = hostDir.trimmingCharacters(in: .whitespacesAndNewlines)
    let provided = UncheckedSend(value: clientProvider?())

    status = ""
    Task {
      do {
        let result: (client: UncheckedSend<StudioHostClient>, id: String, url: String) = try await Task.detached {
          let client: StudioHostClient
          if let providedClient = provided.value {
            client = providedClient
          } else if !externalDir.isEmpty {
            client = try MonioHostClient.connect(runtimeDir: externalDir, name: "studio-obs")
          } else {
            throw MonioHostError(
              code: "notAuthorized", stage: "obs.publish",
              message: "Start the Host with “Publish OBS browser source” enabled (or set runtime dir).",
              retryable: false, reason: "notGranted")
          }
          let openReply = try client.call("session.open", [
            "purpose": "obs", "request": ["obs.publish"],
            "hostId": client.hostId, "protocolVersion": monioProtocolVersion,
          ]) as? [String: Any]
          let granted = openReply?["granted"] as? [String] ?? []
          let reasons = openReply?["deniedReasons"] as? [String: String] ?? [:]
          guard granted.contains("obs.publish") else {
            client.close()
            throw MonioHostError(
              code: "notAuthorized", stage: "session.open",
              message: reasons["obs.publish"] ?? "obs.publish denied (enable “Publish OBS browser source” grant and restart Host).",
              retryable: false, reason: reasons["obs.publish"] ?? "notGranted")
          }
          var params: [String: Any] = [:]
          if let selectedVideo { params["video"] = selectedVideo }
          if let selectedAudio { params["audio"] = selectedAudio }
          guard let pub = try client.call("obs.publish", params) as? [String: Any],
                let id = pub["id"] as? String,
                let url = pub["url"] as? String else {
            client.close()
            throw MonioHostClientError.protocolViolation("bad obs.publish reply")
          }
          return (UncheckedSend(value: client), id, url)
        }.value

        pushState.set(client: result.client.value, publicationId: result.id)
        publication = OBSPublication(id: result.id, url: result.url)
        viewers = 0
        attachHubPushers(videoId: selectedVideo, audioId: selectedAudio, publicationId: result.id)
      } catch {
        status = "\(error)"
      }
    }
  }

  private func attachHubPushers(videoId: String?, audioId: String?, publicationId: String) {
    pushVideoSub = nil
    pushAudioSub = nil
    let stateBox = pushState
    let q = pushQueue
    let maxBytes = maxJpegPushBytes
    do {
      if let v = videoId {
        pushVideoSub = try hub.subscribe(v, video: { frame in
          guard frame.format == "image/jpeg", frame.data.count <= maxBytes else { return }
          q.async {
            guard let cur = stateBox.current(), cur.publicationId == publicationId else { return }
            _ = try? cur.client.call("obs.pushFrame", [
              "id": publicationId,
              "width": frame.width,
              "height": frame.height,
              "ptsNs": frame.ptsNs,
              "dataB64": frame.data.base64EncodedString(),
            ])
          }
        })
      }
      if let a = audioId {
        pushAudioSub = try hub.subscribe(a, audio: { chunk in
          q.async {
            guard let cur = stateBox.current(), cur.publicationId == publicationId else { return }
            _ = try? cur.client.call("obs.pushAudio", [
              "id": publicationId,
              "sampleRate": chunk.sampleRate,
              "channels": chunk.channels,
              "frames": chunk.frames,
              "ptsNs": chunk.ptsNs,
              "dataB64": chunk.data.base64EncodedString(),
            ])
          }
        })
      }
    } catch {
      status = "\(error)"
    }
  }

  private func unpublishFromHost() {
    let prev = stopPublishingStateOnly()
    viewers = 0
    if let client = prev.client {
      let wrapped = UncheckedSend(value: client)
      let pubId = prev.publicationId
      pushQueue.async {
        if !pubId.isEmpty { _ = try? wrapped.value.call("obs.unpublish", ["id": pubId]) }
        _ = try? wrapped.value.call("obs.stop", [:])
        wrapped.value.close()
      }
    }
  }

  @discardableResult
  private func stopPublishingStateOnly() -> (client: StudioHostClient?, publicationId: String) {
    pushVideoSub = nil
    pushAudioSub = nil
    publication = nil
    return pushState.clear()
  }

  private func pollOBSViewersIfActive() {
    guard publication != nil, !statusPollInFlight, let cur = pushState.current() else { return }
    statusPollInFlight = true
    let boxed = UncheckedSend(value: cur)
    let q = pushQueue
    Task {
      let count: Int? = await Task.detached {
        q.sync {
          let cur = boxed.value
          guard let reply = try? cur.client.call("obs.status", [:]) as? [String: Any],
                let pubs = reply["publications"] as? [[String: Any]] else { return nil }
          if let mine = pubs.first(where: { ($0["id"] as? String) == cur.publicationId }) {
            return (mine["viewerCount"] as? NSNumber)?.intValue ?? 0
          }
          return (reply["viewerCount"] as? NSNumber)?.intValue ?? 0
        }
      }.value
      statusPollInFlight = false
      if let count, publication != nil { viewers = count }
    }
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
