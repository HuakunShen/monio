// monio-cursor: show the agent cursor on your screen.
//   monio-cursor demo                      glide around the screen and click a few times
//   monio-cursor move X Y [--style arc|spring|straight] [--ms N]
//   monio-cursor click X Y
// X,Y are global points from the top-left of the primary display. The real pointer never moves.
import AppKit
import MonioAgentCursor

@MainActor func run() {
  let args = Array(CommandLine.arguments.dropFirst())
  guard let cmd = args.first else {
    print("usage: monio-cursor demo | states | show [--color RRGGBB --label T --glyph G --anim A --click] | move X Y [--style arc|spring|straight] [--ms N] | click X Y"); exit(2)
  }
  let app = NSApplication.shared
  app.setActivationPolicy(.accessory)  // no Dock icon, never steals focus
  let cursor = AgentCursor()
  cursor.style.idleHideSeconds = nil
  func flag(_ n: String) -> String? { args.firstIndex(of: n).flatMap { args.indices.contains($0 + 1) ? args[$0 + 1] : nil } }
  if let s = flag("--style") { cursor.motion.style = s.hasPrefix("spring") ? .springSettle : (s == "straight" ? .straight : .arc) }
  if let ms = flag("--ms").flatMap(Double.init) { cursor.motion.fixedMs = ms }
  let scr = NSScreen.screens.first?.frame ?? NSRect(x: 0, y: 0, width: 1440, height: 900)
  func done() { DispatchQueue.main.asyncAfter(deadline: .now() + 0.8) { cursor.hide(animated: false); exit(0) } }
  switch cmd {
  case "demo":
    let w = Double(scr.width), h = Double(scr.height)
    let stops = [Pt(w * 0.2, h * 0.3), Pt(w * 0.75, h * 0.25), Pt(w * 0.6, h * 0.7), Pt(w * 0.25, h * 0.65), Pt(w * 0.5, h * 0.45)]
    cursor.show(at: Pt(w * 0.5, h * 0.9))
    func step(_ i: Int) {
      if i >= stops.count { done(); return }
      cursor.click(at: stops[i]) { DispatchQueue.main.asyncAfter(deadline: .now() + 0.25) { step(i + 1) } }
    }
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.4) { step(0) }
  case "show":
    // monio-cursor show [--x X --y Y] [--color RRGGBB] [--label TEXT] [--glyph none|pause|exclamation|check|cross|question|dot]
    //                   [--anim none|pulse|shake|rings] [--hold SECONDS] [--click]
    let x = flag("--x").flatMap(Double.init) ?? 1200, y = flag("--y").flatMap(Double.init) ?? 700
    let col = flag("--color").flatMap { UInt32($0, radix: 16) } ?? 0xFF7246
    let ap = CursorAppearance(color: CursorAppearance.hex(col), label: flag("--label"),
      glyph: flag("--glyph").flatMap(CursorGlyph.init(rawValue:)) ?? .none,
      animation: flag("--anim").flatMap(CursorAnimation.init(rawValue:)) ?? .none)
    cursor.show(at: Pt(x, y)); cursor.apply(ap)
    if args.contains("--click") { DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { cursor.pulse() } }
    DispatchQueue.main.asyncAfter(deadline: .now() + (flag("--hold").flatMap(Double.init) ?? 3)) { done() }
  case "states":
    cursor.show(at: Pt(Double(flag("--x").flatMap(Double.init) ?? Double(scr.width) / 2), Double(flag("--y").flatMap(Double.init) ?? Double(scr.height) / 2)))
    let all = CursorState.allCases
    func go(_ i: Int) {
      if i >= all.count { done(); return }
      cursor.set(state: all[i]); print(all[i].rawValue)
      if all[i] == .clicking { cursor.pulse() }
      DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { go(i + 1) }
    }
    go(0)
  case "move", "click":
    guard args.count >= 3, let x = Double(args[1]), let y = Double(args[2]) else { print("need X Y"); exit(2) }
    cursor.show(at: Pt(Double(scr.width) / 2, Double(scr.height) / 2))
    DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
      if cmd == "move" { cursor.move(to: Pt(x, y)) { done() } } else { cursor.click(at: Pt(x, y)) { done() } }
    }
  default: print("unknown command"); exit(2)
  }
  app.run()
}
MainActor.assumeIsolated { run() }
