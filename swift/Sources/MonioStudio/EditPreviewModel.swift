// The Edit page's preview: frames from the same RenderPlan as the export. Plan building and frame rendering run off the
// main actor. At most one frame renders at a time: requests made meanwhile collapse into the newest one, and a frame
// from a project that has since changed is thrown away.

import CoreGraphics
import Foundation
import MonioEditorCore
import MonioEditorRender

protocol PreviewFrameRendering: Sendable {
  var durationSec: Double { get }
  func image(atOutputTime t: Double) async throws -> CGImage
}

extension PreviewRenderer: PreviewFrameRendering {}

/// Building a renderer, behind a protocol so tests do not need AVFoundation media.
protocol PreviewBuilding: Sendable {
  func build(recFolder: URL, project: EditProject) async throws -> any PreviewFrameRendering
}

struct RealPreviewBuilder: PreviewBuilding {
  // Nonisolated and async: runs on the global executor, not on the caller's main actor.
  func build(recFolder: URL, project: EditProject) async throws -> any PreviewFrameRendering {
    PreviewRenderer(plan: try await RenderPlan.build(recFolder: recFolder, project: project))
  }
}

@MainActor
final class EditPreviewModel: ObservableObject {
  static let frameStep = 1.0 / 30

  @Published private(set) var image: CGImage?
  /// Output seconds.
  @Published private(set) var time = 0.0
  @Published private(set) var duration = 0.0
  @Published private(set) var isPlaying = false
  @Published private(set) var status = ""

  private let builder: any PreviewBuilding
  private let debounce: Duration
  private var requested: (folder: URL, project: EditProject)?
  private var renderer: (any PreviewFrameRendering)?
  /// Bumped by every change of the project; a renderer or frame of an older generation is stale.
  private var generation = 0
  private var rendererGeneration = -1
  private var wantsFrame = false
  private(set) var isRendering = false
  private var buildTask: Task<Void, Never>?
  private var playTask: Task<Void, Never>?

  init(builder: any PreviewBuilding = RealPreviewBuilder(), debounce: Duration = .milliseconds(150)) {
    self.builder = builder
    self.debounce = debounce
  }

  /// Rebuilds after a quiet period, then renders the current time.
  func projectChanged(recFolder: URL, project: EditProject) {
    if let requested, requested.folder == recFolder, requested.project == project { return }
    if requested?.folder != recFolder { reset() }
    requested = (recFolder, project)
    generation += 1
    let current = generation
    buildTask?.cancel()
    let builder = builder
    let debounce = debounce
    buildTask = Task { [weak self] in
      do { try await Task.sleep(for: debounce) } catch { return }
      do {
        let built = try await builder.build(recFolder: recFolder, project: project)
        self?.install(built, generation: current)
      } catch {
        self?.buildFailed(error, generation: current)
      }
    }
  }

  /// Forgets the recording: nothing shown, nothing running.
  func reset() {
    generation += 1
    buildTask?.cancel()
    buildTask = nil
    stop()
    requested = nil
    renderer = nil
    wantsFrame = false
    image = nil
    time = 0
    duration = 0
    status = ""
  }

  func seek(_ t: Double) {
    // Before the first build the duration is unknown: keep the time, it is clamped when the renderer arrives.
    let upper = duration > 0 ? duration : Double.greatestFiniteMagnitude
    time = t.isFinite ? min(max(0, t), upper) : 0
    requestFrame()
  }

  func togglePlay() {
    if isPlaying { stop(); return }
    guard duration > 0 else { return }
    if time >= duration - Self.frameStep / 2 { seek(0) }
    isPlaying = true
    playTask = Task { [weak self] in
      while !Task.isCancelled {
        do { try await Task.sleep(for: .seconds(Self.frameStep)) } catch { return }
        guard let self, self.isPlaying else { return }
        self.tick()
      }
    }
  }

  func stop() {
    isPlaying = false
    playTask?.cancel()
    playTask = nil
  }

  /// One playback step. Skipped while a frame is still rendering, so a slow render slows playback down.
  func tick() {
    guard isPlaying, !isRendering else { return }
    seek(time + Self.frameStep)
    if time >= duration { stop() }
  }

  private func install(_ built: any PreviewFrameRendering, generation built_: Int) {
    guard built_ == generation else { return }
    renderer = built
    rendererGeneration = built_
    duration = built.durationSec
    time = min(time, duration)
    status = ""
    requestFrame()
  }

  private func buildFailed(_ error: Error, generation failed: Int) {
    guard failed == generation else { return }
    stop()
    renderer = nil
    image = nil
    duration = 0
    status = Self.message(error)
  }

  private func requestFrame() {
    wantsFrame = true
    renderNext()
  }

  private func renderNext() {
    // While a rebuild is pending the old renderer is stale; `install` asks again.
    guard wantsFrame, !isRendering, let renderer, rendererGeneration == generation else { return }
    wantsFrame = false
    isRendering = true
    let at = time
    let current = generation
    Task { [weak self] in
      let result: Result<CGImage, Error>
      do { result = .success(try await renderer.image(atOutputTime: at)) } catch { result = .failure(error) }
      self?.finish(result, generation: current)
    }
  }

  private func finish(_ result: Result<CGImage, Error>, generation rendered: Int) {
    isRendering = false
    if rendered == generation {
      switch result {
      case .success(let frame):
        image = frame
        status = ""
      case .failure(let error):
        status = Self.message(error)
      }
    }
    renderNext()
  }

  private static func message(_ error: Error) -> String {
    "No preview. " + ExportMessage.text(error)
  }
}
