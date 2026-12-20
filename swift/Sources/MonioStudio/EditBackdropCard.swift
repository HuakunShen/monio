// The Edit page's Backdrop card: padding, corners, shadow and what is behind the picture. Every control calls one
// EditModel method, so every change can be undone.

import AppKit
import MonioDesignKit
import MonioEditorCore
import SwiftUI
import UniformTypeIdentifiers

/// Built-in gradients. Only numbers: no image assets.
struct BackdropPreset: Identifiable {
  let id: String
  let gradient: BackdropGradient

  private init(_ id: String, _ angle: Double, _ colors: [(Double, Double, Double)]) {
    self.id = id
    gradient = BackdropGradient(colors: colors.map { RGBA(r: $0.0, g: $0.1, b: $0.2) }, angle: angle)
  }

  static let all = [
    BackdropPreset("Dusk", 45, [(0.36, 0.22, 0.75), (0.93, 0.42, 0.55)]),
    BackdropPreset("Ocean", 90, [(0.10, 0.42, 0.80), (0.16, 0.76, 0.72)]),
    BackdropPreset("Sunrise", 45, [(0.95, 0.36, 0.30), (0.98, 0.72, 0.32)]),
    BackdropPreset("Meadow", 60, [(0.08, 0.45, 0.36), (0.62, 0.82, 0.36)]),
    BackdropPreset("Graphite", 90, [(0.26, 0.28, 0.33), (0.08, 0.09, 0.11)]),
  ]
}

struct EditBackdropCard: View {
  @ObservedObject var edit: EditModel
  /// Slider values while dragged; one edit (and one undo step) is made on release.
  @State private var draft: [String: Double] = [:]
  /// The colour well reports every movement; the edit waits until it rests.
  @State private var draftColor: RGBA?
  @State private var showingWallpapers = false

  var body: some View {
    MonioSection("Backdrop", systemImage: "photo.on.rectangle") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          Button("Demo look") { edit.applyDemoLook() }.buttonStyle(.brand)
          slider("Padding", edit.render.padding, 0...400) { edit.setPadding($0) }
          slider("Corner radius", edit.render.cornerRadius, 0...100) { edit.setCornerRadius($0) }
          slider("Shadow", edit.render.shadow.radius, 0...150) { edit.setShadowRadius($0) }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Text("Background").frame(width: 100, alignment: .leading)
            ColorPicker("Colour", selection: color, supportsOpacity: false).labelsHidden()
            Button("Colour") { edit.setBackgroundColor(draftColor ?? edit.render.background) }.buttonStyle(.soft)
            ForEach(BackdropPreset.all) { swatch($0) }
            Button("Image…") { chooseImage() }.buttonStyle(.soft).disabled(StudioLaunch.options.automated)
            Button("Wallpaper…") { showingWallpapers = true }.buttonStyle(.soft)
              .popover(isPresented: $showingWallpapers) {
                WallpaperPicker { url in
                  showingWallpapers = false
                  edit.setWallpaper(from: url)
                }
              }
          }
          Text(current).font(.caption).foregroundStyle(.secondary)
          if !edit.backdropNote.isEmpty {
            Text(edit.backdropNote).font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
    .task(id: draftColor.map { [$0.r, $0.g, $0.b] }) {
      guard let color = draftColor, (try? await Task.sleep(for: .milliseconds(400))) != nil else { return }
      edit.setBackgroundColor(color)
      draftColor = nil
    }
  }

  private var current: String {
    let render = edit.render
    var text = "Showing: "
    if let image = render.backgroundImage { text += "picture \(image)" }
    else if let gradient = render.gradient {
      text += BackdropPreset.all.first { $0.gradient == gradient }.map { "gradient \($0.id)" } ?? "a custom gradient"
    } else { text += "solid colour" }
    if render.padding == 0 { text += ". Add padding to see it." }
    return text
  }

  private var color: Binding<Color> {
    Binding(
      get: {
        let c = draftColor ?? edit.render.background
        return Color(.sRGB, red: c.r, green: c.g, blue: c.b)
      },
      set: {
        guard let c = NSColor($0).usingColorSpace(.sRGB) else { return }
        draftColor = RGBA(r: c.redComponent, g: c.greenComponent, b: c.blueComponent)
      })
  }

  private func slider(_ title: String, _ value: Double, _ range: ClosedRange<Double>, commit: @escaping (Double) -> Void) -> some View {
    let shown = draft[title] ?? value
    return HStack(spacing: MonioTheme.Spacing.xs) {
      Text(title).frame(width: 100, alignment: .leading)
      // A project may hold more than the slider offers; the range grows rather than clamping the value.
      Slider(value: Binding(get: { shown }, set: { draft[title] = $0 }), in: range.lowerBound...max(range.upperBound, value)) { editing in
        if !editing, let value = draft[title] {
          commit(value)
          draft[title] = nil
        }
      }
      .frame(maxWidth: 280)
      Text("\(Int(shown.rounded())) px").font(.system(.caption, design: .monospaced))
    }
  }

  private func swatch(_ preset: BackdropPreset) -> some View {
    // The same angle convention as the renderer: 0 left to right, 90 top to bottom.
    let a = preset.gradient.angle * .pi / 180
    let dx = cos(a) / 2, dy = sin(a) / 2
    let fill = LinearGradient(
      colors: preset.gradient.colors.map { Color(.sRGB, red: $0.r, green: $0.g, blue: $0.b) },
      startPoint: UnitPoint(x: 0.5 - dx, y: 0.5 - dy), endPoint: UnitPoint(x: 0.5 + dx, y: 0.5 + dy))
    return Button { edit.setGradient(preset.gradient) } label: {
      RoundedRectangle(cornerRadius: 6, style: .continuous).fill(fill).frame(width: 28, height: 22)
    }
    .buttonStyle(.plain).help(preset.id).accessibilityLabel("Gradient \(preset.id)")
  }

  private func chooseImage() {
    guard !StudioLaunch.options.automated else { return }
    let panel = NSOpenPanel()
    panel.allowedContentTypes = [.image]
    panel.prompt = "Use as background"
    if panel.runModal() == .OK, let url = panel.url { edit.setBackgroundImage(from: url) }
  }
}

private struct WallpaperPicker: View {
  let choose: (URL) -> Void
  @State private var wallpapers: [Wallpaper]?

  var body: some View {
    ScrollView {
      if let wallpapers {
        if wallpapers.isEmpty { Text("No desktop pictures were found on this Mac.").foregroundStyle(.secondary).padding() }
        LazyVGrid(columns: [GridItem(.adaptive(minimum: 128), spacing: MonioTheme.Spacing.xs)], spacing: MonioTheme.Spacing.xs) {
          ForEach(wallpapers) { item in
            Button { choose(item.url) } label: { WallpaperThumbnail(item: item) }
              .buttonStyle(.plain).help(item.name).accessibilityLabel("Wallpaper \(item.name)")
          }
        }
        .padding(MonioTheme.Spacing.sm)
      } else {
        ProgressView().padding()
      }
    }
    .frame(width: 440, height: 360)
    .task { wallpapers = await Task.detached { WallpaperLibrary.list() }.value }
  }
}

private struct WallpaperThumbnail: View {
  let item: Wallpaper
  @State private var image: CGImage?

  var body: some View {
    VStack(spacing: 4) {
      ZStack {
        Color.secondary.opacity(0.15)
        if let image { Image(decorative: image, scale: 1).resizable().scaledToFill() }
      }
      .frame(width: 128, height: 80).clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
      Text(item.name).font(.caption).lineLimit(1).frame(width: 128)
    }
    .task {
      let url = item.url
      image = await Task.detached { WallpaperLibrary.thumbnail(of: url, maxPixels: 256) }.value
    }
  }
}
