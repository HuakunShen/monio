// Overview's host card (start, stop, restart, generation, hostId, groups with reasons) and the Grants section.

import MonioDesignKit
import SwiftUI

enum HostCardText {
  static func detail(_ state: HostState, synthetic: Bool) -> String {
    switch state {
    case .notChecked:
      return "Studio owns one monio-host child process. Press Start host; nothing runs until you do."
    case .checking: return "Connecting and calling host.describe."
    case .starting: return "Starting the host and calling host.describe."
    case .binaryNotFound:
      return "Host binary not found. Set MONIO_HOST_BIN to a monio-host build, or bundle it at <App>.app/Contents/Helpers/monio-host."
    case .stopped(let reason): return reason
    case .dropped(let reason): return reason
    case .running(let summary):
      return "monio-host \(summary.version), \(summary.available.count) groups available, \(summary.backendUnavailable.count) backend unavailable, \(summary.notCompiledIn.count) not compiled in."
    }
  }

  /// One line for a group that is not available: the host's reason when it gave one.
  static func groupLine(_ group: HostDescribeSummary.Group) -> String {
    let why = [group.reason.flatMap { RefusalText.reasons[$0] ?? $0 }, group.detail].compactMap { $0 }.joined(separator: " ")
    return why.isEmpty ? group.id : "\(group.id): \(why)"
  }
}

struct HostCard: View {
  @ObservedObject var host: HostStatusModel

  var body: some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        HStack(spacing: MonioTheme.Spacing.xs) {
          MonioStatusDot(color: color, pulsing: host.state.isRunning)
          Text(host.state.headline).font(.headline)
          Spacer()
          if host.synthetic { MonioPill("SIMULATED host data", systemImage: "wand.and.stars", tint: .orange) }
        }
        if let banner = host.banner {
          HStack(alignment: .top, spacing: MonioTheme.Spacing.xs) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            Text(banner).font(.callout).fixedSize(horizontal: false, vertical: true)
            Spacer(minLength: 0)
            Button("Dismiss") { host.dismissBanner() }.buttonStyle(.soft).fixedSize()
          }
          .padding(MonioTheme.Spacing.xs)
          .background(Color.orange.opacity(0.12), in: RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous))
        }
        Text(HostCardText.detail(host.state, synthetic: host.synthetic))
          .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        if host.ownsHost {
          KeyValueRow(label: "Generation", value: String(host.generation))
          KeyValueRow(label: "Host id", value: host.hostId.isEmpty ? "unknown" : host.hostId, monospaced: true, lineLimit: 1)
          KeyValueRow(label: "Protocol", value: host.hostVersion.isEmpty ? "unknown" : host.hostVersion)
          KeyValueRow(label: "Process", value: String(host.pid))
        }
        if case .running(let summary) = host.state {
          groupLists(summary)
        }
        HStack(spacing: MonioTheme.Spacing.xs) {
          Button("Start host") { Task { await host.start() } }
            .buttonStyle(.brand).disabled(!host.canStart)
          Button("Restart") { Task { await host.restartHost() } }
            .buttonStyle(.soft).disabled(!host.ownsHost)
          Button("Stop") { host.stop() }
            .buttonStyle(.soft).disabled(!host.ownsHost)
        }
        DisclosureGroup("Use a host started elsewhere") {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
            TextField("monio-host runtime directory", text: $host.runtimeDir)
              .textFieldStyle(.roundedBorder)
              .onSubmit { host.check() }
            HStack(spacing: MonioTheme.Spacing.xs) {
              Button("Check host") { host.check() }.buttonStyle(.soft).disabled(host.ownsHost)
              Button("Choose…") { host.chooseDirectory() }.buttonStyle(.soft).disabled(host.ownsHost)
            }
          }
          .padding(.top, MonioTheme.Spacing.xs)
        }
        .font(.callout)
      }
    }
  }

  private var color: Color {
    switch host.state {
    case .running: .green
    case .stopped, .binaryNotFound: .red
    case .checking, .starting, .dropped: .orange
    case .notChecked: .gray
    }
  }

  @ViewBuilder
  private func groupLists(_ summary: HostDescribeSummary) -> some View {
    VStack(alignment: .leading, spacing: 4) {
      groupRow("available", summary.groups.filter { $0.state == "available" }.map { $0.simulated ? "\($0.id) (SIMULATED)" : $0.id }, .green)
      groupRow("backendUnavailable", summary.groups.filter { $0.state == "backendUnavailable" }.map(HostCardText.groupLine), .orange)
      groupRow("notCompiledIn", summary.notCompiledIn, .gray)
    }
  }

  private func groupRow(_ title: String, _ items: [String], _ tint: Color) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: MonioTheme.Spacing.xs) {
      Text(title).font(.caption).foregroundStyle(.secondary).frame(width: 120, alignment: .leading)
      Text(items.isEmpty ? "none" : items.joined(separator: ", "))
        .font(.system(.caption, design: .monospaced))
        .foregroundStyle(items.isEmpty ? Color.secondary : tint)
        .fixedSize(horizontal: false, vertical: true)
    }
  }
}

/// The capabilities the host is started with. Every switch is OFF by default; the host gets no `--grant` unless one is on.
struct GrantsSection: View {
  @ObservedObject var host: HostStatusModel

  var body: some View {
    MonioSection("Grants", systemImage: "key") {
      MonioCard(padding: 0) {
        VStack(spacing: 0) {
          ForEach(Array(StudioCapabilities.all.enumerated()), id: \.element.id) { index, capability in
            HStack(alignment: .top, spacing: MonioTheme.Spacing.sm) {
              Toggle(
                "", isOn: Binding(
                  get: { host.grants.isOn(capability.id) },
                  set: { host.grants.set(capability.id, on: $0) })
              )
              .labelsHidden().toggleStyle(.switch)
              VStack(alignment: .leading, spacing: 2) {
                HStack(spacing: MonioTheme.Spacing.xs) {
                  Text(capability.title).font(.callout.weight(.semibold))
                  MonioPill(capability.level.rawValue.uppercased(), tint: tint(capability.level))
                  Text(capability.id).font(.system(.caption2, design: .monospaced)).foregroundStyle(.tertiary)
                }
                Text(capability.risk).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
              }
              Spacer(minLength: 0)
            }
            .padding(.horizontal, MonioTheme.Spacing.md)
            .padding(.vertical, MonioTheme.Spacing.xs)
            if index < StudioCapabilities.all.count - 1 { Divider() }
          }
        }
      }
      Text(host.grants.isEmpty
        ? "Nothing is granted: the host is started without --grant. Changes apply the next time the host starts or restarts."
        : "Host will be started with --grant \(host.grants.grantArgument ?? ""). Changes apply the next time the host starts or restarts.")
        .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
    }
  }

  private func tint(_ level: RiskLevel) -> Color {
    switch level {
    case .read: .blue
    case .observe: .orange
    case .act: .red
    case .export: .purple
    }
  }
}
