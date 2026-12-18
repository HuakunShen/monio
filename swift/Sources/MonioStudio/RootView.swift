// Window content: a floating glass sidebar and the current page over MonioAppBackground.

import MonioDesignKit
import MonioPermissionKit
import SwiftUI

struct RootView: View {
  @ObservedObject var state: StudioState

  var body: some View {
    ZStack {
      MonioAppBackground(accent: .blue)
      HStack(spacing: 0) {
        SidebarView(state: state, permissions: state.permissions)
          .frame(width: 224)
          .padding(.leading, 10)
          .padding(.vertical, 10)
        VStack(spacing: 0) {
          StudioTopDragBar(state: state, host: state.host)
          pageView
            .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
      .ignoresSafeArea(.container, edges: .top)
    }
    .monioWindowChrome(hideStandardButtons: true)
    .frame(minWidth: 900, minHeight: 600)
  }

  @ViewBuilder
  private var pageView: some View {
    switch state.page {
    case .overview: OverviewPage(state: state, permissions: state.permissions, host: state.host)
    case .permissions: PermissionsPage(state: state, permissions: state.permissions)
    case .capture: CapturePage(state: state, permissions: state.permissions, capture: state.capture)
    case .record: RecordPage(state: state, host: state.host, record: state.record)
    case .edit: EditPage(state: state, edit: state.edit, record: state.record)
    case .trajectory: TrajectoryPage(state: state, host: state.host, trajectory: state.trajectory)
    case .sources: SourcesPage(state: state, permissions: state.permissions, media: state.media)
    case .obs: OBSPage(media: state.media)
    case .mcp: MCPPage(host: state.host)
    case .about: AboutPage(state: state, permissions: state.permissions, host: state.host, media: state.media)
    }
  }
}

struct SidebarView: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel

  var body: some View {
    VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
      VStack(alignment: .leading, spacing: 10) {
        HStack(spacing: 8) {
          MonioWindowControls()
          MonioWindowDragArea()
            .frame(maxWidth: .infinity, minHeight: 20, maxHeight: 20)
        }
        .padding(.horizontal, 4)

        HStack(spacing: MonioTheme.Spacing.xs) {
          Image(systemName: "cursorarrow.motionlines")
            .font(.system(size: 15, weight: .bold))
            .foregroundStyle(.white)
            .frame(width: 28, height: 28)
            .background(MonioTheme.Brand.gradient, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
          Text("Monio Studio").font(.headline)
          Spacer(minLength: 0)
        }
        .padding(.horizontal, MonioTheme.Spacing.xs)
        .background(MonioWindowDragArea())
      }
      .padding(.top, 2)
      .padding(.bottom, MonioTheme.Spacing.sm)

      ForEach(StudioPage.allCases) { page in
        SidebarRow(page: page, selected: state.page == page) { state.go(page) }
      }
      Spacer(minLength: MonioTheme.Spacing.sm)
      PermissionSummaryChip(permissions: permissions)
        .padding(.horizontal, MonioTheme.Spacing.xs)
        .help("Open Permissions (Command-2)")
        .onTapGesture { state.go(.permissions) }
    }
    .padding(MonioTheme.Spacing.sm)
    .frame(maxHeight: .infinity, alignment: .top)
    .monioSurface(role: .pane, cornerRadius: MonioTheme.Radius.xl)
  }
}

struct SidebarRow: View {
  let page: StudioPage
  let selected: Bool
  let action: () -> Void

  var body: some View {
    Button(action: action) {
      HStack(spacing: MonioTheme.Spacing.xs) {
        Image(systemName: page.symbol)
          .font(.system(size: 13, weight: .semibold))
          .frame(width: 20)
          .foregroundStyle(selected ? MonioTheme.Brand.blue : Color.secondary)
        Text(page.title)
          .font(.callout.weight(selected ? .semibold : .regular))
          .lineLimit(1)
        Spacer(minLength: 0)
        Text("⌘\(String(page.shortcutCharacter))").font(.caption2).foregroundStyle(.tertiary)
      }
      .padding(.vertical, 7)
      .padding(.horizontal, MonioTheme.Spacing.xs)
      .background {
        if selected {
          RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous)
            .fill(MonioTheme.Brand.blue.opacity(0.16))
        }
      }
      .contentShape(Rectangle())
    }
    .buttonStyle(.plain)
  }
}

/// Sleek frameless top drag bar replacing the system titlebar in the detail pane.
private struct StudioTopDragBar: View {
  @ObservedObject var state: StudioState
  @ObservedObject var host: HostStatusModel
  @State private var hovering = false

  private var isLive: Bool {
    if case .running = host.state { return true }
    return false
  }

  private var isBusy: Bool {
    switch host.state {
    case .starting, .checking: true
    default: false
    }
  }

  private var chipTint: Color {
    if isLive { return .green }
    if isBusy { return .orange }
    return .secondary
  }

  private var chipTitle: String {
    if isLive { return "Host live" }
    if isBusy { return "Host starting" }
    return "Host idle"
  }

  var body: some View {
    ZStack {
      MonioWindowDragArea()
      MonioDragHandlePill(hovering: hovering)
      HStack {
        Spacer(minLength: 0)
        Button {
          state.go(.overview)
        } label: {
          HStack(spacing: 6) {
            Circle()
              .fill(chipTint)
              .frame(width: 6, height: 6)
            Text(chipTitle)
              .font(.caption2.weight(.medium))
              .foregroundStyle(.secondary)
          }
          .padding(.horizontal, 9)
          .padding(.vertical, 4)
          .background(.ultraThinMaterial, in: Capsule(style: .continuous))
          .overlay(
            Capsule(style: .continuous)
              .strokeBorder(Color.primary.opacity(0.08), lineWidth: 0.5)
          )
        }
        .buttonStyle(.plain)
        .help("Open Overview (Command-1)")
      }
      .padding(.trailing, MonioTheme.Spacing.md)
    }
    .frame(height: 34)
    .contentShape(Rectangle())
    .onHover { hovering = $0 }
  }
}
