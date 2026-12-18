// App shell (not a copy-me file): the window. Glass and materials come from MonioDesignKit.
import AppKit
import MonioDesignKit
import SwiftUI

struct RootView: View {
  @ObservedObject var model: AppModel
  @ObservedObject var host: HostBootstrap
  @ObservedObject var gate: PermissionGate
  @ObservedObject var store: ShotStore

  init(model: AppModel) {
    self.model = model
    host = model.host
    gate = model.gate
    store = model.store
  }

  var body: some View {
    ZStack {
      MonioAppBackground(accent: .blue)
      VStack(spacing: MonioTheme.Spacing.md) {
        if let banner = host.banner { bannerView(banner) }
        statusRow
        content
      }
      .padding(MonioTheme.Spacing.lg)
    }
    .monioWindowChrome()
    .frame(minWidth: 760, minHeight: 560)
    .onReceive(NotificationCenter.default.publisher(for: NSApplication.didBecomeActiveNotification)) { _ in gate.refresh() }
  }

  private var statusRow: some View {
    MonioCard(padding: 12) {
      HStack(spacing: 10) {
        MonioPill(hostText, systemImage: "server.rack", tint: hostTint)
        MonioPill(gate.statusText, systemImage: "rectangle.dashed.badge.record", tint: gate.isGranted ? .green : .orange)
        if !gate.isGranted { Button("Open Settings") { gate.openSettings() }.buttonStyle(.soft) }
        Spacer()
        Button(model.picking ? "Picking…" : "Capture region") { Task { await model.captureInteractively() } }
          .buttonStyle(.brand).disabled(model.picking)
      }
    }
  }

  @ViewBuilder private var content: some View {
    if let shot = store.latest {
      MonioCard {
        VStack(alignment: .leading, spacing: 8) {
          HStack {
            Text("\(shot.pixelWidth) × \(shot.pixelHeight) px").font(.headline)
            if shot.synthetic { MonioPill("SYNTHETIC frames", systemImage: "wand.and.stars", tint: .purple) }
            Spacer()
            if let d = model.digest {
              Text("sha256 \(d.sha256.prefix(12))…  mean RGB \(Int(d.meanR)),\(Int(d.meanG)),\(Int(d.meanB))")
                .font(.caption.monospaced()).foregroundStyle(.secondary)
            }
          }
          AnnotateView(shot: shot).id(shot.id)
        }
      }
    } else {
      MonioCard {
        VStack(spacing: 8) {
          Text("No screenshot yet").font(.title3.weight(.semibold))
          Text(model.message ?? "Press Capture region, drag a region, press Return. Esc cancels.")
            .foregroundStyle(.secondary)
        }.frame(maxWidth: .infinity, minHeight: 220)
      }
    }
  }

  private func bannerView(_ text: String) -> some View {
    MonioCard(padding: 10, highlighted: true) {
      HStack {
        Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
        Text(text).font(.callout)
        Spacer()
        Button("Reconnect") { Task { await host.reconnect() } }.buttonStyle(.soft)
        Button("Dismiss") { host.banner = nil }.buttonStyle(.soft)
      }
    }
  }

  private var hostText: String {
    switch host.state {
    case .idle: return "Host idle"
    case .starting: return "Host starting"
    case .running(let s): return "Host \(s.version) · gen \(host.generation)"
    case .failed(let why): return "Host failed: \(why)"
    case .dropped(let why): return "Host: \(why)"
    }
  }

  private var hostTint: Color {
    if case .running = host.state { return .green }
    if case .failed = host.state { return .red }
    return .orange
  }
}
