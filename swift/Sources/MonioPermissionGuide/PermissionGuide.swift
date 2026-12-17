// Permission guide window: one row per permission with its live status; "Open Settings" opens the
// matching Privacy pane and shows the drag-to-authorize panel. Status is polled read-only
// (`MonioConsent.check` never prompts).
import AppKit
import MonioConsent

public struct GuideItem: Sendable {
  public let capability: String  // a MonioConsent capability
  public let title: String
  public let detail: String
  public init(capability: String, title: String, detail: String) {
    self.capability = capability
    self.title = title
    self.detail = detail
  }
}

public enum GuideText {
  static let zh = Locale.preferredLanguages.first?.hasPrefix("zh") ?? false
  public static func t(_ en: String, _ zh: String) -> String { Self.zh ? zh : en }
}

@MainActor
public final class PermissionGuideController: NSObject {
  public let window: NSWindow
  private let items: [GuideItem]
  private let appName: String
  private var statusLabels: [String: NSTextField] = [:]
  private var buttons: [String: NSButton] = [:]
  private let panel = DragToAuthorizePanel()
  private var timer: Timer?
  private var shown: String?
  private let note = NSTextField(wrappingLabelWithString: "")

  public init(appName: String, items: [GuideItem]) {
    self.appName = appName
    self.items = items
    let rowH: CGFloat = 86, w: CGFloat = 640
    let h = 150 + rowH * CGFloat(items.count)
    window = NSWindow(
      contentRect: NSRect(x: 0, y: 0, width: w, height: h),
      styleMask: [.titled, .closable], backing: .buffered, defer: false)
    super.init()
    window.title = GuideText.t("System permissions", "系统权限配置")
    window.isReleasedWhenClosed = false
    let root = NSView(frame: window.contentView!.bounds)
    window.contentView = root
    let head = NSTextField(wrappingLabelWithString:
      GuideText.t(
        "Open System Settings → Privacy & Security and enable the permissions below to use \(appName).",
        "请前往系统设置-“隐私与安全性”开启以下权限，以使用 \(appName) 完整功能。"))
    head.font = .systemFont(ofSize: 15)
    head.frame = NSRect(x: 28, y: h - 84, width: w - 56, height: 48)
    root.addSubview(head)
    var y = h - 96 - rowH
    for it in items {
      let row = NSView(frame: NSRect(x: 28, y: y, width: w - 56, height: rowH - 8))
      row.wantsLayer = true
      row.layer?.backgroundColor = NSColor.controlBackgroundColor.cgColor
      row.layer?.cornerRadius = 10
      let title = NSTextField(labelWithString: it.title)
      title.font = .systemFont(ofSize: 15, weight: .semibold)
      title.frame = NSRect(x: 16, y: rowH - 40, width: w - 240, height: 20)
      let detail = NSTextField(wrappingLabelWithString: it.detail)
      detail.font = .systemFont(ofSize: 12)
      detail.textColor = .secondaryLabelColor
      detail.frame = NSRect(x: 16, y: 8, width: w - 250, height: 36)
      let status = NSTextField(labelWithString: "")
      status.alignment = .right
      status.frame = NSRect(x: w - 56 - 150, y: rowH - 40, width: 134, height: 20)
      let b = NSButton(title: GuideText.t("Open Settings", "去开启"), target: self, action: #selector(openClicked(_:)))
      b.identifier = NSUserInterfaceItemIdentifier(it.capability)
      b.frame = NSRect(x: w - 56 - 130, y: 14, width: 114, height: 28)
      for v in [title, detail, status, b] { row.addSubview(v) }
      root.addSubview(row)
      statusLabels[it.capability] = status
      buttons[it.capability] = b
      y -= rowH
    }
    note.font = .systemFont(ofSize: 12)
    note.textColor = .secondaryLabelColor
    note.frame = NSRect(x: 28, y: 20, width: w - 56, height: 40)
    root.addSubview(note)
    refresh()
    window.center()
  }

  public func show() {
    window.makeKeyAndOrderFront(nil)
    timer = Timer.scheduledTimer(withTimeInterval: 1, repeats: true) { [weak self] _ in
      MainActor.assumeIsolated { self?.refresh() }
    }
  }

  /// Open the Privacy pane for `capability` and show the drag panel (also callable from tests/automation).
  public func openSettings(for capability: String) {
    MonioConsent.openSettings(capability)
    shown = capability
    panel.show(
      title: GuideText.t("Drag “\(appName)” into the list above to authorize", "将“\(appName)”拖到上面的列表中以完成授权"),
      appName: appName)
    if capability.hasPrefix("screen") {
      note.stringValue = GuideText.t(
        "After enabling Screen Recording, quit and reopen \(appName) so the change takes effect.",
        "授权“录屏与系统录音”后，请重启 \(appName)，权限才会生效。")
    }
  }

  @objc private func openClicked(_ sender: NSButton) {
    if let cap = sender.identifier?.rawValue { openSettings(for: cap) }
  }

  func refresh() {
    for it in items {
      let st = MonioConsent.check(it.capability)
      let ok = st.state == .granted
      statusLabels[it.capability]?.stringValue = ok ? "✓ " + GuideText.t("Granted", "已授权") : GuideText.t("Not granted", "未授权")
      statusLabels[it.capability]?.textColor = ok ? .systemGreen : .secondaryLabelColor
      buttons[it.capability]?.isHidden = ok
      if ok, shown == it.capability {
        panel.close()
        shown = nil
      }
    }
  }

  public func stop() {
    timer?.invalidate()
    panel.close()
  }
}
