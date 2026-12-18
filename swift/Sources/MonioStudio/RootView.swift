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
          .padding(.leading, MonioTheme.Spacing.xs)
          .padding(.vertical, MonioTheme.Spacing.xs)
        pageView
          .frame(maxWidth: .infinity, maxHeight: .infinity)
      }
    }
    .monioWindowChrome()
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
      HStack(spacing: MonioTheme.Spacing.xs) {
        Image(systemName: "cursorarrow.motionlines")
          .font(.system(size: 15, weight: .bold))
          .foregroundStyle(.white)
          .frame(width: 28, height: 28)
          .background(MonioTheme.Brand.gradient, in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        Text("Monio Studio").font(.headline)
      }
      .padding(.top, 34)  // below the traffic lights
      .padding(.bottom, MonioTheme.Spacing.sm)
      .padding(.horizontal, MonioTheme.Spacing.xs)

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
