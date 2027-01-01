// monio-ui-tree-helper: group `ui-tree` provider process for monio-host on macOS (`--ui-tree-helper PATH`).
// Line JSON over stdio, matched by "id" (see native/host/src/line_helper.rs):
//   {"id":1,"cmd":"trusted"} -> {"id":1,"trusted":true|false}
//   {"id":2,"cmd":"snapshot","window":"<CGWindowID>","maxDepth":32,"maxElements":500}
//     -> {"id":2,"elements":[{"depth","role","label","value","frame":[x,y,w,h],"actionable","secure","secureState","subrole"?,"actions"?,"settable"?,"focused"?,"selected"?,"url"?}],"truncated":bool}
//     -> {"id":2,"error":"consentNeeded"|"notFound"|"unsupported","msg":"..."}
// Never prompts: AXIsProcessTrusted() is the read-only check; without the Accessibility grant every snapshot is
// refused with consentNeeded. The host only asks for windows approved for the session and applies the limits again.
// One product per group: a build without `ui-tree` does not ship this binary or its AX symbols. The walk is shared
// with monio-input-helper (MonioAXRead) so element indices match.
import ApplicationServices
import CoreGraphics
import Foundation
import MonioAXPrivateWindow
import MonioAXRead

let budget: TimeInterval = 3.0

func snapshot(_ wid: CGWindowID, maxDepth: Int, maxElements: Int) -> [String: Any] {
  guard let root = axWindow(wid, windowIDLookup: privateAXWindowID) else {
    return ["error": "notFound", "msg": "window has no accessibility element"]
  }
  var out: [[String: Any]] = []
  let r = walk(root, maxDepth: maxDepth, deadline: Date().addingTimeInterval(budget)) { e, d, _ in
    if out.count >= maxElements { return false }
    let acts = actionNames(e)
    let live = readElementLive(e)
    let protected = live.secure.isProtected
    var el: [String: Any] = [
      "depth": d,
      "role": role(e),
      "frame": frameResult(e).value ?? [0.0, 0.0, 0.0, 0.0],
      "actionable": !acts.isEmpty,
      "secure": protected,
      "secureState": live.secure.rawValue,
    ]
    if let l = text(attr(e, kAXTitleAttribute)) ?? text(attr(e, kAXDescriptionAttribute)) { el["label"] = l }
    if let sr = subrole(e) { el["subrole"] = sr }
    if !acts.isEmpty { el["actions"] = acts }
    if let f = live.focused { el["focused"] = f }
    if let sel = live.selected { el["selected"] = sel }
    if !protected, let v = live.value, !v.isEmpty { el["value"] = v }
    out.append(el)
    return true
  }
  return ["elements": out, "truncated": r.truncated || r.stopped]
}

while let line = readLine() {
  guard let d = line.data(using: .utf8),
    let cmd = (try? JSONSerialization.jsonObject(with: d)) as? [String: Any],
    let id = cmd["id"] as? Int
  else { continue }
  switch cmd["cmd"] as? String {
  case "trusted":
    emit(["id": id, "trusted": AXIsProcessTrusted()])
  case "snapshot":
    guard AXIsProcessTrusted() else {
      emit(["id": id, "error": "consentNeeded", "msg": "Accessibility is not granted to the process that runs the helper"])
      continue
    }
    guard let s = cmd["window"] as? String, let wid = CGWindowID(s) else {
      emit(["id": id, "error": "unsupported", "msg": "bad window id"])
      continue
    }
    var r = snapshot(
      wid, maxDepth: min(max((cmd["maxDepth"] as? Int) ?? 32, 0), 64),
      maxElements: min(max((cmd["maxElements"] as? Int) ?? 500, 1), 2000))
    r["id"] = id
    emit(r)
  default:
    emit(["id": id, "error": "unsupported", "msg": "unknown command"])
  }
}
