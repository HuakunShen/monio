// monio-cursor-helper: group `cursor` overlay provider for monio-host (G8).
// Line JSON over stdio (see CursorCore.swift), backed by AppKit click-through AgentCursor.
import AppKit
import Foundation
import MonioAgentCursor

final class AppKitCursorBackend: CursorBackend, @unchecked Sendable {
  @MainActor private let cursor: AgentCursor
  @MainActor private var x: Double = 0
  @MainActor private var y: Double = 0
  @MainActor private var styleName = "arc"
  @MainActor private var appearancePayload = CursorAppearancePayload(color: "FF7246")
  @MainActor private var clickCount: UInt64 = 0

  @MainActor
  init(cursor: AgentCursor) {
    self.cursor = cursor
  }

  func show(x: Double, y: Double, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  {
    onMain {
      self.applyMotion(style: style, durationMs: nil)
      if let appearance { self.applyAppearance(appearance) }
      self.x = x
      self.y = y
      self.cursor.show(at: Pt(x, y))
      return self.currentPayload()
    }
  }

  func move(
    x: Double,
    y: Double,
    durationMs: UInt64?,
    style: String?,
    appearance: CursorAppearancePayload?
  ) -> CursorStatePayload {
    onMain {
      self.applyMotion(style: style, durationMs: durationMs)
      if let appearance { self.applyAppearance(appearance) }
      if !self.cursor.isVisible {
        self.cursor.show(at: Pt(x - 36, y + 36))
      }
      self.x = x
      self.y = y
      self.cursor.move(to: Pt(x, y))
      return self.currentPayload()
    }
  }

  func click(x: Double?, y: Double?, style: String?, appearance: CursorAppearancePayload?)
    -> CursorStatePayload
  {
    onMain {
      self.applyMotion(style: style, durationMs: nil)
      if let appearance { self.applyAppearance(appearance) }
      self.clickCount += 1
      if let x, let y {
        if !self.cursor.isVisible {
          self.cursor.show(at: Pt(x - 36, y + 36))
        }
        self.x = x
        self.y = y
        self.cursor.click(at: Pt(x, y))
      } else {
        self.cursor.show(at: Pt(self.x, self.y))
        self.cursor.pulse()
      }
      return self.currentPayload()
    }
  }

  func setAppearance(_ appearance: CursorAppearancePayload) -> CursorStatePayload {
    onMain {
      self.applyAppearance(appearance)
      return self.currentPayload()
    }
  }

  func hide() -> CursorStatePayload {
    onMain {
      self.cursor.hide(animated: true)
      return self.currentPayload(visibleOverride: false)
    }
  }

  func state() -> CursorStatePayload {
    onMain {
      self.currentPayload()
    }
  }

  @MainActor
  func shutdownImmediately() {
    cursor.hide(animated: false)
  }

  private func onMain<T>(_ block: @MainActor () -> T) -> T {
    if Thread.isMainThread {
      return MainActor.assumeIsolated(block)
    }
    var result: T?
    DispatchQueue.main.sync {
      result = MainActor.assumeIsolated(block)
    }
    return result!
  }

  @MainActor
  private func applyMotion(style: String?, durationMs: UInt64?) {
    if let style {
      styleName = style
      switch style {
      case "spring":
        cursor.motion.style = .springSettle
      case "straight":
        cursor.motion.style = .straight
      default:
        cursor.motion.style = .arc
      }
    }
    cursor.motion.fixedMs = durationMs.map(Double.init)
  }

  @MainActor
  private func applyAppearance(_ next: CursorAppearancePayload) {
    let hex = next.color ?? appearancePayload.color ?? "FF7246"
    appearancePayload = CursorAppearancePayload(
      color: hex,
      label: next.label,
      glyph: next.glyph,
      animation: next.animation
    )
    let colorVal = UInt32(hex, radix: 16) ?? 0xFF7246
    let glyph = next.glyph.flatMap(CursorGlyph.init(rawValue:)) ?? .none
    let anim = next.animation.flatMap(CursorAnimation.init(rawValue:)) ?? .none
    cursor.apply(
      CursorAppearance(
        color: CursorAppearance.hex(colorVal),
        label: next.label,
        glyph: glyph,
        animation: anim
      )
    )
  }

  @MainActor
  private func currentPayload(visibleOverride: Bool? = nil) -> CursorStatePayload {
    CursorStatePayload(
      visible: visibleOverride ?? cursor.isVisible,
      x: x,
      y: y,
      style: styleName,
      appearance: appearancePayload,
      clickCount: clickCount
    )
  }
}

final class HelperDelegate: NSObject, NSApplicationDelegate {
  @MainActor private var backend: AppKitCursorBackend?

  func applicationDidFinishLaunching(_ notification: Notification) {
    MainActor.assumeIsolated {
      let cursor = AgentCursor()
      cursor.style.idleHideSeconds = 4
      let backend = AppKitCursorBackend(cursor: cursor)
      self.backend = backend

      let outLock = NSLock()
      let router = CursorRouter(
        backend: backend,
        send: { data in
          outLock.lock()
          defer { outLock.unlock() }
          data.withUnsafeBytes { ptr in
            guard let base = ptr.baseAddress else { return }
            var offset = 0
            while offset < ptr.count {
              let written = write(STDOUT_FILENO, base.advanced(by: offset), ptr.count - offset)
              if written <= 0 {
                if written < 0 && errno == EINTR { continue }
                return
              }
              offset += written
            }
          }
        }
      )

      let reader = Thread {
        var splitter = LineSplitter()
        var buf = [UInt8](repeating: 0, count: 16 * 1024)
        while true {
          let n = read(STDIN_FILENO, &buf, buf.count)
          if n < 0 && errno == EINTR { continue }
          if n <= 0 { break }
          for item in splitter.feed(Data(buf[0..<n])) {
            switch item {
            case .line(let line): router.handle(line: line)
            case .tooLong: router.lineTooLong()
            }
          }
        }
        DispatchQueue.main.async {
          MainActor.assumeIsolated {
            backend.shutdownImmediately()
            NSApp.terminate(nil)
          }
        }
      }
      reader.name = "monio-cursor-helper-stdin"
      reader.start()
    }
  }
}

signal(SIGPIPE, SIG_IGN)
@MainActor func runHelper() {
  let app = NSApplication.shared
  app.setActivationPolicy(.accessory)
  let delegate = HelperDelegate()
  app.delegate = delegate
  app.run()
}
MainActor.assumeIsolated { runHelper() }
