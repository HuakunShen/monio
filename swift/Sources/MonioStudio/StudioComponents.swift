// Small shared views for the Studio pages. Everything visual comes from MonioDesignKit.

import AppKit
import MonioDesignKit
import MonioPermissionKit
import SwiftUI

extension PermissionTone {
  var color: Color {
    switch self {
    case .granted: .green
    case .blocked: .red
    case .pending: .orange
    case .unreadable: .gray
    }
  }
}

extension PermissionIndicator {
  var color: Color {
    switch self {
    case .ready: .green
    case .attention: .red
    case .checking, .neutral: .orange
    }
  }
}

struct PageHeader<Trailing: View>: View {
  let page: StudioPage
  @ViewBuilder var trailing: Trailing

  var body: some View {
    HStack(alignment: .center, spacing: MonioTheme.Spacing.sm) {
      Image(systemName: page.symbol)
        .font(.system(size: 20, weight: .semibold))
        .foregroundStyle(.white)
        .frame(width: 40, height: 40)
        .background(MonioTheme.Brand.gradient, in: RoundedRectangle(cornerRadius: MonioTheme.Radius.md, style: .continuous))
      VStack(alignment: .leading, spacing: 2) {
        Text(page.title).font(.title2.weight(.bold))
        Text(page.subtitle).font(.callout).foregroundStyle(.secondary)
      }
      Spacer(minLength: MonioTheme.Spacing.md)
      trailing
    }
  }
}

extension PageHeader where Trailing == EmptyView {
  init(page: StudioPage) {
    self.page = page
    self.trailing = EmptyView()
  }
}

/// A page body: scrolling column with the kit's spacing and a reading width.
struct PageScaffold<Content: View>: View {
  @ViewBuilder var content: Content

  var body: some View {
    ScrollView {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.lg) {
        content
      }
      .frame(maxWidth: MonioTheme.contentMaxWidth, alignment: .leading)
      .padding(.horizontal, MonioTheme.Spacing.lg)
      .padding(.top, MonioTheme.Spacing.xs)  // sits cleanly beneath the custom drag strip
      .padding(.bottom, MonioTheme.Spacing.lg)
      .frame(maxWidth: .infinity, alignment: .leading)
    }
  }
}

/// `label  value` on one line; the value is selectable and wraps rather than clips.
struct KeyValueRow: View {
  let label: String
  let value: String
  var monospaced = false
  var lineLimit: Int?

  var body: some View {
    HStack(alignment: .firstTextBaseline, spacing: MonioTheme.Spacing.sm) {
      Text(label)
        .font(.callout)
        .foregroundStyle(.secondary)
        .frame(width: 120, alignment: .leading)
      Text(value)
        .font(monospaced ? .system(.callout, design: .monospaced) : .callout)
        .textSelection(.enabled)
        .lineLimit(lineLimit)
        .truncationMode(.middle)
        .fixedSize(horizontal: false, vertical: lineLimit == nil)
        .frame(maxWidth: .infinity, alignment: .leading)
    }
  }
}

/// Monospaced command or JSON with a Copy button.
struct CodeBlock: View {
  let title: String
  let text: String
  @State private var copied = false

  var body: some View {
    VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
      HStack {
        Text(title).font(.subheadline.weight(.semibold))
        Spacer()
        Button(copied ? "Copied" : "Copy") {
          NSPasteboard.general.clearContents()
          NSPasteboard.general.setString(text, forType: .string)
          copied = true
          DispatchQueue.main.asyncAfter(deadline: .now() + 1.5) { copied = false }
        }
        .buttonStyle(.soft)
        .fixedSize()
      }
      Text(text)
        .font(.system(.caption, design: .monospaced))
        .textSelection(.enabled)
        .fixedSize(horizontal: false, vertical: true)
        .frame(maxWidth: .infinity, alignment: .leading)
        .padding(MonioTheme.Spacing.sm)
        .background(Color.primary.opacity(0.06), in: RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous))
    }
  }
}

/// The permission summary as a chip (sidebar footer, Overview).
struct PermissionSummaryChip: View {
  @ObservedObject var permissions: PermissionsModel

  var body: some View {
    let summary = permissions.summary
    MonioPill(
      summary.title, systemImage: summary.indicator.symbolName, tint: summary.indicator.color)
  }
}
