// App shell (not a copy-me file): wires the five glue files together and runs the scripted flow.
import AppKit
import Foundation
import MonioPicker

@MainActor
final class AppModel: ObservableObject {
  let options: LaunchOptions
  let host = HostBootstrap()
  let gate = PermissionGate()
  let store = ShotStore()
  private let flow = CaptureFlow()

  @Published private(set) var picking = false
  @Published private(set) var message: String?
  @Published private(set) var digest: ShotDigest?
  @Published private(set) var lastSource: FrameSource?

  init(options: LaunchOptions) { self.options = options }

  /// MONIO_RUNTIME_ROOT lets a script choose a short private place; the default is the per-user temp dir.
  var runtimeRoot: URL {
    if let root = ProcessInfo.processInfo.environment["MONIO_RUNTIME_ROOT"], !root.isEmpty {
      return URL(fileURLWithPath: root)
    }
    return URL(fileURLWithPath: NSTemporaryDirectory()).appendingPathComponent("shot-\(getuid())")
  }

  func launch() async {
    gate.refresh()
    await host.start(synthetic: options.synthetic, runtimeRoot: runtimeRoot)
    if options.autoPick { await runAutomated() }
  }

  /// Interactive: the "Capture region" button.
  func captureInteractively() async {
    gate.refresh()
    _ = await pickOnce(autoSelect: nil)
  }

  @discardableResult
  private func pickOnce(autoSelect: CGRect?) async -> (code: Int32, report: [String: Any]) {
    picking = true
    defer { picking = false }
    let outcome = await flow.pick(forceSynthetic: options.synthetic, permissionGranted: gate.isGranted,
                                  autoSelect: autoSelect, timeout: options.timeout)
    switch outcome {
    case .shot(let shot, let source):
      let kept = store.keep(shot, synthetic: source.isSynthetic)
      lastSource = source
      digest = Digest.compute(bgra: kept.bgra, width: kept.pixelWidth, height: kept.pixelHeight)
      message = nil
      return (0, ["outcome": "shot", "source": source.isSynthetic ? "synthetic" : "screenCaptureKit",
                  "sourceDetail": source.label])
    case .cancelled(let reason):
      message = "Cancelled (\(reason))"
      return (3, ["outcome": "cancelled", "reason": reason])
    case .permissionMissing:
      message = "Screen Recording is not granted. Use Open Settings, or run with --synthetic."
      return (5, ["outcome": "failed", "reason": "permissionMissing"])
    case .failed(let reason):
      message = "Failed: \(reason)"
      return (4, ["outcome": "failed", "reason": reason])
    }
  }

  /// Scripted run: pick, write the files, print one JSON line, stop the host, exit (with --quit-after-pick).
  private func runAutomated() async {
    var (code, report) = await pickOnce(autoSelect: options.autoSelect)
    if case .running(let summary) = host.state {
      report["hostVersion"] = summary.version
      report["hostGroups"] = summary.availableGroups
    } else if options.quitAfterPick, code == 0 {
      code = 6
      report["outcome"] = "failed"
      report["reason"] = "host not running: \(host.state)"
    }
    report["hostPid"] = Int(host.pid)
    report["hostGeneration"] = Int(host.generation)
    if code == 0, let shot = store.latest {
      report["width"] = shot.pixelWidth
      report["height"] = shot.pixelHeight
      report["selectionPoints"] = rectJSON(shot.selectionInPoints)
      report["selectionPixels"] = rectJSON(shot.selectionInPixels)
      do {
        if let out = options.out {
          let url = URL(fileURLWithPath: out)
          try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
          guard let png = shot.pngData() else { throw CocoaError(.fileWriteUnknown) }
          try png.write(to: url)
          report["png"] = out
        }
        if let digestOut = options.digestOut, let digest {
          try Digest.json(digest).write(to: URL(fileURLWithPath: digestOut))
          report["digest"] = digestOut
          report["sha256"] = digest.sha256
        }
      } catch {
        code = 4
        report["outcome"] = "failed"
        report["reason"] = "write: \(error)"
      }
    }
    if code == 0, let ocrOut = options.ocrOut, let shot = store.latest {
      do {
        let result = try OCRConsumer.recognize(shot: shot)
        try OCRConsumer.json(result).write(to: URL(fileURLWithPath: ocrOut))
        report["ocr"] = ocrOut
        report["ocrLines"] = result.lines.count
      } catch {
        code = 4
        report["outcome"] = "failed"
        report["reason"] = "ocr: \(error)"
      }
    }
    if options.quitAfterPick {
      host.stop()  // exit() does not run deinit, so stop the child explicitly
      let data = (try? JSONSerialization.data(withJSONObject: report, options: [.sortedKeys])) ?? Data()
      print(String(decoding: data, as: UTF8.self))
      fflush(stdout)
      exit(code)
    }
  }

  private func rectJSON(_ r: CGRect) -> [String: Double] {
    ["x": r.minX, "y": r.minY, "width": r.width, "height": r.height]
  }
}
