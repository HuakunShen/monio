// App shell (not a copy-me file): command line flags so the whole flow runs without a mouse.
//   --synthetic                 use synthetic frames (and a synthetic host)
//   --auto-select x,y,w,h       script the region (AppKit global points, bottom-left origin) and press Return
//   --out <png>                 write the cropped shot
//   --digest-out <json>         write the digest of the shot
//   --quit-after-pick           accessory app, no window, print one JSON line, stop the host, exit
//   --headless-digest <png>     no UI at all: print the digest JSON of a PNG and exit
//   --ocr-out <json>            after the pick, run OCR on the shot and write the OCRResult JSON
//   --headless-ocr <png>        no UI at all: OCR a PNG; writes to --ocr-out, or prints to stdout
//   --timeout-seconds N         picker timeout (default 60)
// Exit codes: 0 shot, 2 usage, 3 cancelled, 4 failed, 5 Screen Recording missing, 6 host failed to start.
import CoreGraphics
import Foundation

struct LaunchOptions: Equatable {
  var synthetic = false
  var autoSelect: CGRect?
  var out: String?
  var digestOut: String?
  var quitAfterPick = false
  var headlessDigest: String?
  var ocrOut: String?
  var headlessOCR: String?
  var timeout: TimeInterval = 60

  /// Pick on launch without a click on "Capture".
  var autoPick: Bool { autoSelect != nil || quitAfterPick }

  struct UsageError: Error, Equatable { let message: String }

  static func parse(_ args: [String]) throws -> LaunchOptions {
    var o = LaunchOptions()
    var i = 1
    func value(_ flag: String) throws -> String {
      i += 1
      guard i < args.count else { throw UsageError(message: "\(flag) needs a value") }
      return args[i]
    }
    while i < args.count {
      switch args[i] {
      case "--synthetic": o.synthetic = true
      case "--quit-after-pick": o.quitAfterPick = true
      case "--out": o.out = try value("--out")
      case "--digest-out": o.digestOut = try value("--digest-out")
      case "--headless-digest": o.headlessDigest = try value("--headless-digest")
      case "--ocr-out": o.ocrOut = try value("--ocr-out")
      case "--headless-ocr": o.headlessOCR = try value("--headless-ocr")
      case "--auto-select":
        guard let rect = SelectionConvention.parse(try value("--auto-select")) else {
          throw UsageError(message: "--auto-select needs x,y,w,h with positive w and h")
        }
        o.autoSelect = rect
      case "--timeout-seconds":
        guard let s = Double(try value("--timeout-seconds")), s > 0 else { throw UsageError(message: "bad timeout") }
        o.timeout = s
      default: throw UsageError(message: "unknown argument \(args[i])")
      }
      i += 1
    }
    return o
  }
}
