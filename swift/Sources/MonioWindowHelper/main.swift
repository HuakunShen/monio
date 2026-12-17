// monio-window-helper: group `window` provider process for monio-host on macOS (`--window-helper PATH`).
// Line JSON over stdio, matched by "id" (see native/host/src/line_helper.rs):
//   {"id":1,"cmd":"windows"} -> {"id":1,"windows":[{"id","pid","app","title","onScreen","x","y","w","h"}]}
// CGWindowListCopyWindowInfo needs no permission and never prompts; without Screen Recording the OS leaves window
// titles empty. The host strips titles of windows not approved for a session either way.
// Kept out of monio-capture-helper on purpose: a build without the `window` group must not contain CGWindowList.
import CoreGraphics
import Foundation

func emit(_ o: [String: Any]) {
  guard let d = try? JSONSerialization.data(withJSONObject: o) else { return }
  FileHandle.standardOutput.write(d + Data([10]))
}

func windows() -> [[String: Any]] {
  let opts: CGWindowListOption = [.optionAll, .excludeDesktopElements]
  guard let list = CGWindowListCopyWindowInfo(opts, kCGNullWindowID) as? [[String: Any]] else { return [] }
  return list.compactMap { w in
    // Normal app windows only (layer 0); menu bar, dock and overlays are not windows an agent targets.
    guard (w[kCGWindowLayer as String] as? Int) == 0,
      let num = w[kCGWindowNumber as String] as? Int,
      let pid = w[kCGWindowOwnerPID as String] as? Int,
      let b = w[kCGWindowBounds as String] as? [String: Any],
      let r = CGRect(dictionaryRepresentation: b as CFDictionary)
    else { return nil }
    return [
      "id": String(num), "pid": pid,
      "app": (w[kCGWindowOwnerName as String] as? String) ?? "",
      "title": (w[kCGWindowName as String] as? String) ?? "",
      "onScreen": (w[kCGWindowIsOnscreen as String] as? Bool) ?? false,
      "x": r.origin.x, "y": r.origin.y, "w": r.size.width, "h": r.size.height,
    ]
  }
}

while let line = readLine() {
  guard let d = line.data(using: .utf8),
    let cmd = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
    let id = cmd["id"] as? Int
  else { continue }
  switch cmd["cmd"] as? String {
  case "windows": emit(["id": id, "windows": windows()])
  default: emit(["id": id, "error": "unsupported", "msg": "unknown command"])
  }
}
