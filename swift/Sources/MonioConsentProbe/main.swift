// monio-consent-probe: prints the read-only permission state as JSON and, when Screen
// Recording is already granted, captures three frames of one window.
//   monio-consent-probe                 # never prompts
//   monio-consent-probe --list          # list windows (refuses if not granted)
//   monio-consent-probe --window <id>   # capture 3 frames of that window
import Foundation
import MonioCapture
import AppKit
import CoreImage
import CoreVideo
import MonioConsent

// ScreenCaptureKit from a CLI aborts (CGS_REQUIRE_INIT) unless a WindowServer connection exists.
_ = NSApplication.shared
let args = CommandLine.arguments
let enc = JSONEncoder()
enc.outputFormatting = [.sortedKeys, .prettyPrinted]
let caps = ["screen.read", "input.observe", "input.control", "ui.read"]
let statuses = caps.map { MonioConsent.check($0) }
print(String(data: try enc.encode(statuses), encoding: .utf8)!)
print("pid=\(getpid()) bundle=\(Bundle.main.bundleIdentifier ?? "none") exe=\(args[0])")

do {
    if args.contains("--list") {
      for w in try await MonioCapture.listWindows() { print("\(w.windowID)\t\(w.app)\t\(w.frame)") }
    }
    if let i = args.firstIndex(of: "--window"), i + 1 < args.count, let id = UInt32(args[i + 1]) {
      let got = LockedCounter()
      var expect: (Int, Int, Int)?
      if let j = args.firstIndex(of: "--expect-rgb"), j + 1 < args.count {
        let p = args[j + 1].split(separator: ",").compactMap { Int($0) }
        if p.count == 3 { expect = (p[0], p[1], p[2]) }
      }
      let stream = MonioWindowStream()
      try await stream.start(windowID: id, maxFps: 15) { f in
        if got.items.isEmpty, let j = args.firstIndex(of: "--dump"), j + 1 < args.count {
          // Fixture windows only: lets a human see what the stream actually delivered.
          let ci = CIImage(cvPixelBuffer: f.buffer)
          try? CIContext().writePNGRepresentation(of: ci, to: URL(fileURLWithPath: args[j + 1]), format: .RGBA8, colorSpace: CGColorSpace(name: CGColorSpace.sRGB)!)
        }
        got.add("\(f.seq) \(f.pixelSize.width)x\(f.pixelSize.height) \(centerRGB(f.buffer))")
      }
      try await Task.sleep(nanoseconds: 1_500_000_000)
      await stream.stop()
      print("frames:", got.items.count, got.items.prefix(3))
      if got.items.isEmpty {
        print("RESULT FAIL (no frames)")
      } else if let e = expect {
        // Fail closed: every frame must parse and be near the expected colour (display colour
        // spaces shift exact values, so the tolerance is per channel).
        let bad = got.items.filter { item in
          guard let rgb = item.split(separator: " ").last?.split(separator: ",").compactMap({ Int($0) }), rgb.count == 3
          else { return true }
          return zip(rgb, [e.0, e.1, e.2]).contains(where: { abs($0 - $1) > 60 })
        }
        if let first = bad.first {
          print("RESULT FAIL (\(bad.count) of \(got.items.count) frames off expected \(e), e.g. \(first))")
        } else {
          print("RESULT PASS")
        }
      } else {
        print("RESULT PASS")
      }
    }
  } catch MonioCaptureError.consentNeeded {
    print("RESULT BLOCKED: Screen Recording is not granted to this process (no prompt shown).")
  } catch {
    print("RESULT FAIL: \(error)")
}

final class LockedCounter: @unchecked Sendable {
  private let l = NSLock()
  private var a: [String] = []
  func add(_ s: String) { l.lock(); a.append(s); l.unlock() }
  var items: [String] { l.lock(); defer { l.unlock() }; return a }
}

/// Center pixel as "r,g,b" (BGRA buffer). Used only against our own fixture windows.
func centerRGB(_ b: CVPixelBuffer) -> String {
  CVPixelBufferLockBaseAddress(b, .readOnly)
  defer { CVPixelBufferUnlockBaseAddress(b, .readOnly) }
  guard let base = CVPixelBufferGetBaseAddress(b) else { return "?" }
  let w = CVPixelBufferGetWidth(b), h = CVPixelBufferGetHeight(b), bpr = CVPixelBufferGetBytesPerRow(b)
  let p = base.advanced(by: (h / 2) * bpr + (w / 2) * 4).assumingMemoryBound(to: UInt8.self)
  return "\(p[2]),\(p[1]),\(p[0])"
}
