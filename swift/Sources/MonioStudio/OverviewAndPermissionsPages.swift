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
        HostCard(host: host)
        permissionCard
      }
      GrantsSection(host: host)
      HStack(alignment: .top, spacing: MonioTheme.Spacing.md) {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            Text("Capture").font(.headline)
            MonioPill(state.captureSource.badge,
                      systemImage: state.captureSource.isReal ? "checkmark.seal" : "wand.and.stars",
                      tint: state.captureSource.isReal ? .green : .orange)
            Text(state.captureSource.isReal
              ? "Screen Recording is allowed, so region pick uses real pixels."
              : "Region pick runs on synthetic frames (SIMULATED).")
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
          Button { state.go(.record) } label: { Label("Record", systemImage: "record.circle") }
            .buttonStyle(.soft)
          Button { state.go(.edit) } label: { Label("Edit", systemImage: "scissors") }
            .buttonStyle(.soft)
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
    VStack(spacing: 0) {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.md) {
        PageHeader(page: .permissions) {
          Button { permissions.refresh() } label: { Label("Refresh", systemImage: "arrow.clockwise") }
            .buttonStyle(.soft)
        }
        dragCard
      }
      .frame(maxWidth: MonioTheme.contentMaxWidth, alignment: .leading)
      .padding(.horizontal, MonioTheme.Spacing.lg)
      .padding(.top, MonioTheme.Spacing.xs)
      .padding(.bottom, MonioTheme.Spacing.md)
      .frame(maxWidth: .infinity, alignment: .leading)

      Divider().opacity(0.35)

      ScrollView {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.lg) {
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
        }
        .frame(maxWidth: MonioTheme.contentMaxWidth, alignment: .leading)
        .padding(.horizontal, MonioTheme.Spacing.lg)
        .padding(.vertical, MonioTheme.Spacing.lg)
        .frame(maxWidth: .infinity, alignment: .leading)
      }
    }
  }

  private func showDragHelper() {
    let url = DragTarget.url(bundlePath: Bundle.main.bundlePath, executablePath: Bundle.main.executablePath)
    dragPanel.show(title: "Drag this into the list in System Settings", appName: url.lastPathComponent, bundleURL: url)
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
    MonioCard(padding: MonioTheme.Spacing.sm) {
      HStack(spacing: MonioTheme.Spacing.md) {
        Image(systemName: "hand.draw.fill")
          .font(.system(size: 16, weight: .semibold))
          .foregroundStyle(Color.accentColor)
          .frame(width: 30, height: 30)
          .background(Color.accentColor.opacity(0.14), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        VStack(alignment: .leading, spacing: 2) {
          Text("Add app by dragging into System Settings")
            .font(.subheadline.weight(.semibold))
          Text("Screen Recording, Accessibility, Input Monitoring, and Full Disk Access accept the app icon dragged from the floating helper.")
            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
        Spacer(minLength: 0)
        Button {
          showDragHelper()
        } label: {
          Label("Show drag helper", systemImage: "macwindow.and.cursorarrow")
        }
        .buttonStyle(.brand)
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
