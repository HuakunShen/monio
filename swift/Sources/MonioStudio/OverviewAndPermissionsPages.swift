// Overview and Permissions pages.

import AppKit
import MonioDesignKit
import MonioPermissionGuide
import MonioPermissionKit
import SwiftUI

struct OverviewPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel
  @ObservedObject var host: HostStatusModel

  var body: some View {
    PageScaffold {
      PageHeader(page: .overview)
      HStack(alignment: .top, spacing: MonioTheme.Spacing.md) {
        hostCard
        permissionCard
      }
      HStack(alignment: .top, spacing: MonioTheme.Spacing.md) {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            Text("Capture").font(.headline)
            MonioPill(state.screenAllowed ? "ScreenCaptureKit" : "synthetic frames",
                      systemImage: state.screenAllowed ? "checkmark.seal" : "wand.and.stars",
                      tint: state.screenAllowed ? .green : .orange)
            Text(state.screenAllowed
              ? "Screen Recording is allowed, so region pick uses real pixels."
              : "Screen Recording is not allowed for this build; region pick runs on synthetic frames.")
              .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            Text("This build").font(.headline)
            KeyValueRow(label: "Bundle id", value: state.identity.bundleIdentifier ?? "none")
            KeyValueRow(label: "Signing", value: state.identity.signingIdentifier ?? "unsigned", lineLimit: 1)
          }
        }
      }
      MonioSection("Quick actions", systemImage: "bolt") {
        HStack(spacing: MonioTheme.Spacing.sm) {
          Button { state.go(.capture) } label: { Label("Select region", systemImage: "viewfinder") }
            .buttonStyle(.brand)
          Button { state.go(.sources) } label: { Label("Pick sources", systemImage: "play.rectangle") }
            .buttonStyle(.soft)
          Button { state.go(.obs) } label: { Label("Publish to OBS", systemImage: "dot.radiowaves.left.and.right") }
            .buttonStyle(.soft)
          Button { state.go(.mcp) } label: { Label("MCP config", systemImage: "terminal") }
            .buttonStyle(.soft)
        }
      }
    }
  }

  private var hostCard: some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        HStack(spacing: MonioTheme.Spacing.xs) {
          MonioStatusDot(color: hostColor, pulsing: host.state.isRunning)
          Text(host.state.headline).font(.headline)
        }
        Text(hostDetail).font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        TextField("monio-host runtime directory", text: $host.runtimeDir)
          .textFieldStyle(.roundedBorder)
          .onSubmit { host.check() }
        HStack(spacing: MonioTheme.Spacing.xs) {
          Button("Check host") { host.check() }.buttonStyle(.brand)
          Button("Choose…") { host.chooseDirectory() }.buttonStyle(.soft)
        }
      }
    }
  }

  private var hostColor: Color {
    switch host.state {
    case .running: .green
    case .stopped: .red
    case .checking: .orange
    case .notChecked: .gray
    }
  }

  private var hostDetail: String {
    switch host.state {
    case .notChecked: "Studio connects to a running monio-host. Set MONIO_HOST_DIR or choose its runtime directory."
    case .checking: "Connecting and calling host.describe."
    case .stopped(let reason): reason
    case .running(let summary): "monio-host \(summary.version), \(summary.available.count) groups available, \(summary.notCompiledIn.count) not compiled in."
    }
  }

  private var permissionCard: some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        Text("Permissions").font(.headline)
        PermissionSummaryChip(permissions: permissions)
        let s = permissions.summary
        Text("\(s.grantedCount) of \(s.totalCount) allowed for this build. Reading status never asks macOS for anything.")
          .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        Button("Open Permissions") { state.go(.permissions) }.buttonStyle(.soft)
      }
    }
  }
}

struct PermissionsPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel
  @State private var dragPanel = DragToAuthorizePanel()

  var body: some View {
    PageScaffold {
      PageHeader(page: .permissions) {
        Button { permissions.refresh() } label: { Label("Refresh", systemImage: "arrow.clockwise") }
          .buttonStyle(.soft)
      }
      MonioCard(padding: 0) {
        VStack(spacing: 0) {
          let rows = PermissionRowUI.rows(for: permissions.snapshot)
          ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
            PermissionRowView(row: row, ask: { Task { await permissions.requestAccess(row.permission) } },
                              openSettings: { NSWorkspace.shared.open(row.permission.settingsURL) })
            if index < rows.count - 1 { Divider().padding(.leading, 64) }
          }
        }
      }
      Text("Status refreshes when Studio becomes active. “Ask” appears only for a permission macOS has not been asked about yet.")
        .font(.caption).foregroundStyle(.secondary)
      identityCard
      dragCard
    }
  }

  private var identityCard: some View {
    MonioSection("Running build", systemImage: "signature") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Bundle id", value: state.identity.bundleIdentifier ?? "none (bare executable)")
          KeyValueRow(label: "Path", value: state.identity.path, monospaced: true)
          KeyValueRow(label: "Signing id", value: state.identity.signingIdentifier ?? "unsigned")
          KeyValueRow(label: "Team", value: state.identity.teamIdentifier ?? "none")
          KeyValueRow(label: "CDHash", value: state.identity.cdHashHex.map { String($0.prefix(40)) } ?? "none", monospaced: true)
          if let warning = DragTarget.staleGrantWarning(identity: state.identity, changedSinceLastLaunch: state.identityChanged) {
            Label(warning, systemImage: "exclamationmark.triangle.fill")
              .font(.callout)
              .foregroundStyle(.orange)
              .fixedSize(horizontal: false, vertical: true)
              .padding(.top, MonioTheme.Spacing.xxs)
          }
        }
      }
    }
  }

  private var dragCard: some View {
    MonioSection("Add this app by hand", systemImage: "hand.draw") {
      MonioCard {
        HStack(spacing: MonioTheme.Spacing.md) {
          Text("Some panes (Screen Recording, Accessibility, Input Monitoring, Full Disk Access) list apps you add yourself. Open the pane, then drag the icon from the helper into the list.")
            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          Button("Show drag helper") {
            let url = DragTarget.url(bundlePath: Bundle.main.bundlePath, executablePath: Bundle.main.executablePath)
            dragPanel.show(title: "Drag this into the list in System Settings", appName: url.lastPathComponent, bundleURL: url)
          }
          .buttonStyle(.soft)
        }
      }
    }
  }
}

struct PermissionRowView: View {
  let row: PermissionRowUI
  let ask: () -> Void
  let openSettings: () -> Void

  var body: some View {
    HStack(spacing: MonioTheme.Spacing.sm) {
      Image(systemName: row.symbol)
        .font(.system(size: 15, weight: .semibold))
        .foregroundStyle(row.tone.color)
        .frame(width: 36, height: 36)
        .background(row.tone.color.opacity(0.14), in: RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous))
      VStack(alignment: .leading, spacing: 2) {
        HStack(spacing: MonioTheme.Spacing.xs) {
          Text(row.title).font(.callout.weight(.semibold))
          MonioPill(row.status, tint: row.tone.color)
        }
        Text(row.detail)
          .font(.caption).foregroundStyle(.secondary)
          .lineLimit(2).fixedSize(horizontal: false, vertical: true)
      }
      Spacer(minLength: MonioTheme.Spacing.xs)
      if row.showsAsk {
        Button(row.askTitle, action: ask).buttonStyle(.brand).fixedSize()
      }
      if row.showsOpenSettings {
        Button("Open Settings", action: openSettings).buttonStyle(.soft).fixedSize()
      }
    }
    .padding(.horizontal, MonioTheme.Spacing.md)
    .padding(.vertical, MonioTheme.Spacing.sm)
  }
}
