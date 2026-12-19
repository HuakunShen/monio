// monio-picker-demo: one region pick, the Shot written as PNG, one JSON line on stdout (S06).
// Accessory app: no Dock icon, and the only windows are the picker overlays.
//
// Exit codes: 0 shot, 3 cancelled, 4 failed, 5 permissionMissing, 2 usage.
import AppKit
import Foundation
import MonioPicker
import MonioPickerUI

struct Options {
    var real = false
    var synthetic = false
    var out: String?
    var autoSelect: CGRect?
    var timeout: TimeInterval = 60
}

func fail(_ message: String, code: Int32 = 2) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(code)
}

func usage() -> Never {
    fail("""
    usage: monio-picker-demo (--synthetic | --real) --out <path.png> \
    [--auto-select x,y,w,h] [--timeout-seconds N]
      --synthetic   deterministic synthetic frames (no screen recording needed)
      --real        ScreenCaptureKit frames (needs screen recording granted; never prompts)
      neither flag  --real when screen recording is already granted, else --synthetic
      --out         PNG output path (required)
      --auto-select scripts a region in global points through the picker session (tests)
    """)
}

func parseOptions(_ args: [String]) -> Options {
    var options = Options()
    var index = 1
    func value(_ name: String) -> String {
        index += 1
        guard index < args.count else { usage() }
        return args[index]
    }
    while index < args.count {
        switch args[index] {
        case "--real": options.real = true
        case "--synthetic": options.synthetic = true
        case "--out": options.out = value("--out")
        case "--auto-select":
            let parts = value("--auto-select").split(separator: ",").compactMap { Double($0) }
            guard parts.count == 4 else { usage() }
            options.autoSelect = CGRect(x: parts[0], y: parts[1], width: parts[2], height: parts[3])
        case "--timeout-seconds":
            guard let seconds = Double(value("--timeout-seconds")), seconds > 0 else { usage() }
            options.timeout = seconds
        case "--help", "-h": usage()
        default: usage()
        }
        index += 1
    }
    if options.real && options.synthetic { usage() }
    guard options.out != nil else { usage() }
    return options
}

func jsonLine(_ object: [String: Any]) -> String {
    guard let data = try? JSONSerialization.data(withJSONObject: object, options: [.sortedKeys]),
          let text = String(data: data, encoding: .utf8) else {
        return "{\"outcome\":\"failed\",\"reason\":\"json\"}"
    }
    return text
}

func rectObject(_ rect: CGRect) -> [String: Any] {
    ["x": Double(rect.minX), "y": Double(rect.minY), "width": Double(rect.width), "height": Double(rect.height)]
}

func selectionObject(_ selection: Selection) -> [String: Any] {
    var object: [String: Any] = [
        "displayID": Int(selection.displayID),
        "rectInPoints": rectObject(selection.rectInPoints),
        "rectInPixels": rectObject(selection.rectInPixels),
        "frameID": selection.frameID,
    ]
    switch selection.kind {
    case .region: object["kind"] = "region"
    case .window(let windowID):
        object["kind"] = "window"
        object["windowID"] = Int(windowID)
    }
    return object
}

/// Writes the outcome and returns the exit code.
func report(_ outcome: MonioPickerUI.PickerOutcome, out: String) -> Int32 {
    switch outcome {
    case .shot(let shot):
        let url = URL(fileURLWithPath: out)
        do {
            try FileManager.default.createDirectory(at: url.deletingLastPathComponent(), withIntermediateDirectories: true)
            try PickerImage.writePNG(bgra: shot.bytes, width: shot.pixelWidth, height: shot.pixelHeight, to: url)
        } catch {
            print(jsonLine(["outcome": "failed", "reason": "png: \(error)"]))
            return 4
        }
        print(jsonLine([
            "outcome": "shot",
            "selection": selectionObject(shot.selection),
            "width": shot.pixelWidth,
            "height": shot.pixelHeight,
            "frameId": shot.selection.frameID,
            "png": out,
        ]))
        return 0
    case .cancelled(let reason):
        print(jsonLine(["outcome": "cancelled", "reason": "\(reason)"]))
        return 3
    case .failed(.permissionMissing):
        print(jsonLine(["outcome": "failed", "reason": "permissionMissing"]))
        return 5
    case .failed(let error):
        print(jsonLine(["outcome": "failed", "reason": "\(error)"]))
        return 4
    }
}

let options = parseOptions(CommandLine.arguments)
let app = NSApplication.shared
app.setActivationPolicy(.accessory)

let permitted = CGPreflightScreenCaptureAccess()
let useReal = options.real || (!options.synthetic && permitted)

let provider: any FrameProvider
if useReal {
    guard #available(macOS 14.0, *) else {
        print(jsonLine(["outcome": "failed", "reason": "real capture needs macOS 14"]))
        exit(4)
    }
    provider = ScreenCaptureKitFrameProvider()
    FileHandle.standardError.write(Data("mode: real (ScreenCaptureKit)\n".utf8))
} else {
    provider = SyntheticFrameProvider()
    let why = permitted ? "--synthetic" : "screen recording not granted, using synthetic frames"
    FileHandle.standardError.write(Data("mode: synthetic (\(why))\n".utf8))
}

let controller = PickerOverlayController(frames: provider, timeout: options.timeout)
if let rect = options.autoSelect {
    controller.onOverlayShown = { picker in
        picker.send(.pointerDown(CGPoint(x: rect.minX, y: rect.minY)))
        picker.send(.pointerMoved(CGPoint(x: rect.maxX, y: rect.maxY)))
        picker.send(.pointerUp(CGPoint(x: rect.maxX, y: rect.maxY)))
        picker.send(.key(36))
    }
}

let outPath = options.out ?? ""
Task { @MainActor in
    let outcome = await controller.pick()
    let code = report(outcome, out: outPath)
    exit(code)
}
app.run()
