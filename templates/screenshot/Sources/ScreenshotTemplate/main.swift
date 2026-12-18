// App shell (not a copy-me file): flag parsing, headless digest and OCR, window, and the app delegate.
import AppKit
import SwiftUI

func stderrLine(_ text: String) { FileHandle.standardError.write(Data((text + "\n").utf8)) }

let launch: LaunchOptions
do {
  launch = try LaunchOptions.parse(CommandLine.arguments)
} catch let error as LaunchOptions.UsageError {
  stderrLine("usage error: \(error.message)")
  exit(2)
}

// Consumer 2 without any UI: no NSApplication, no host.
if let path = launch.headlessDigest {
  do {
    let digest = try Digest.compute(pngAt: URL(fileURLWithPath: path))
    print(String(decoding: try Digest.json(digest), as: UTF8.self))
    exit(0)
  } catch {
    stderrLine("digest failed: \(error)")
    exit(4)
  }
}

// Consumer 3 without any UI: no NSApplication, no host. Writes --ocr-out, or prints to stdout.
if let path = launch.headlessOCR {
  do {
    let result = try OCRConsumer.recognize(pngAt: URL(fileURLWithPath: path))
    let data = try OCRConsumer.json(result)
    if let out = launch.ocrOut {
      try data.write(to: URL(fileURLWithPath: out))
    } else {
      print(String(decoding: data, as: UTF8.self))
    }
    exit(0)
  } catch {
    stderrLine("ocr failed: \(error)")
    exit(4)
  }
}

final class AppDelegate: NSObject, NSApplicationDelegate {
  let model: AppModel
  let showsWindow: Bool
  init(model: AppModel, showsWindow: Bool) {
    self.model = model
    self.showsWindow = showsWindow
  }
  func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { showsWindow }
  func applicationWillTerminate(_ notification: Notification) { model.host.stop() }
}

let app = NSApplication.shared
let model = MainActor.assumeIsolated { AppModel(options: launch) }
let delegate = AppDelegate(model: model, showsWindow: !launch.quitAfterPick)
app.delegate = delegate
// Accessory (no Dock icon, no window) for scripted runs; a normal app otherwise.
app.setActivationPolicy(launch.quitAfterPick ? .accessory : .regular)

var window: NSWindow?
if !launch.quitAfterPick {
  MainActor.assumeIsolated {
    let w = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 900, height: 640),
                     styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
                     backing: .buffered, defer: false)
    w.title = "Screenshot Template"
    w.contentView = NSHostingView(rootView: RootView(model: model))
    w.center()
    w.makeKeyAndOrderFront(nil)
    window = w
    app.activate(ignoringOtherApps: true)
  }
}

Task { @MainActor in await model.launch() }
app.run()
