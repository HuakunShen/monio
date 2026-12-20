// The Edit page's Cursor and Zoom cards. Every control calls one EditModel method.

import MonioDesignKit
import MonioEditorCore
import SwiftUI

struct EditCursorCard: View {
  @ObservedObject var edit: EditModel
  /// The size while the slider is dragged; one edit (and one undo step) is made on release.
  @State private var draftScale: Double?
  @State private var draftSmoothing: Double?

  private static let styles = [("auto", "Auto"), ("arrow", "Arrow"), ("hand", "Hand"), ("dot", "Dot")]

  var body: some View {
    MonioSection("Cursor", systemImage: "cursorarrow") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          controls.disabled(edit.cursorDisabledReason != nil)
          if let note = edit.cursorDisabledReason ?? edit.pointerNote {
            Text(note).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
  }

  private var controls: some View {
    let look = edit.cursorLook
    let scale = draftScale ?? look.scale
    return VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
      Toggle("Show cursor", isOn: Binding(get: { look.visible }, set: { change { $0.visible = $1 }($0) }))
      Group {
        Picker("Shape", selection: Binding(get: { look.style }, set: { change { $0.style = $1 }($0) })) {
          ForEach(Self.styles, id: \.0) { Text($0.1).tag($0.0) }
        }
        .pickerStyle(.segmented).frame(maxWidth: 360)
        HStack(spacing: MonioTheme.Spacing.xs) {
          Text("Size")
          Slider(value: Binding(get: { scale }, set: { draftScale = $0 }), in: 0.5...4) { editing in
            if !editing, let value = draftScale {
              change { $0.scale = $1 }(value)
              draftScale = nil
            }
          }
          .frame(maxWidth: 280)
          Text(String(format: "%.1fx", scale)).font(.system(.caption, design: .monospaced))
        }
      }
      .disabled(!look.visible)
      Toggle("Click ripple", isOn: Binding(get: { look.clickEffect }, set: { change { $0.clickEffect = $1 }($0) }))
      HStack(spacing: MonioTheme.Spacing.xs) {
        Text("Smoothing")
        Slider(value: Binding(get: { draftSmoothing ?? look.smoothing }, set: { draftSmoothing = $0 }), in: 0...1) { editing in
          if !editing, let value = draftSmoothing {
            change { $0.smoothing = $1 }(value)
            draftSmoothing = nil
          }
        }
        .frame(maxWidth: 280)
        Text((draftSmoothing ?? look.smoothing) > 0 ? "\(Int(((draftSmoothing ?? look.smoothing) * 100).rounded()))%" : "Off")
          .font(.system(.caption, design: .monospaced))
      }
      .disabled(!look.visible)
    }
  }

  private func change<Value>(_ update: @escaping (inout CursorLook, Value) -> Void) -> (Value) -> Void {
    { value in
      var next = edit.cursorLook
      update(&next, value)
      edit.setCursor(next)
    }
  }
}

struct EditZoomCard: View {
  @ObservedObject var edit: EditModel

  var body: some View {
    MonioSection("Zoom", systemImage: "plus.magnifyingglass") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button("Generate from clicks") { edit.generateAutoZoom() }.buttonStyle(.brand)
            Button("Add at playhead") { edit.addZoomRegionAtPlayhead() }.buttonStyle(.soft)
            Button("Remove automatic zooms") { edit.removeZoomRegions(autoOnly: true) }
              .buttonStyle(.soft).disabled(!edit.zoomRegions.contains { $0.source == "auto" })
            Button("Remove all") { edit.removeZoomRegions(autoOnly: false) }
              .buttonStyle(.soft).disabled(edit.zoomRegions.isEmpty)
          }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Text("Zoom level")
            Slider(value: $edit.autoZoomScale, in: 1.2...4).frame(maxWidth: 240)
            Text(String(format: "%.1fx", edit.autoZoomScale)).font(.system(.caption, design: .monospaced))
            Button("Set all") { edit.setAllZoomScales() }.buttonStyle(.soft).disabled(edit.zoomRegions.isEmpty)
          }
          if !edit.zoomNote.isEmpty {
            Text(edit.zoomNote).font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
          }
          if let note = edit.pointerNote {
            Text(note).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
          ForEach(edit.zoomRegions, id: \.id) { row($0) }
        }
      }
    }
  }

  private func row(_ region: ZoomRegion) -> some View {
    HStack(spacing: MonioTheme.Spacing.sm) {
      stepper("Start", String(format: "%.1f s", region.start), region, \.start, step: 0.1, in: 0...max(0, region.end - 0.1))
      stepper("End", String(format: "%.1f s", region.end), region, \.end, step: 0.1,
        in: (region.start + 0.1)...max(region.start + 0.1, edit.sourceDuration))
      stepper("Scale", String(format: "%.1fx", region.scale), region, \.scale, step: 0.1, in: 1...16)
      Toggle("Follow", isOn: Binding(
        get: { region.follow },
        set: {
          var next = region
          next.follow = $0
          edit.updateZoomRegion(next)
        }))
        .disabled(!edit.hasPointerTrack)
      MonioPill(region.source == "auto" ? "Auto" : "Manual", tint: region.source == "auto" ? .blue : .orange)
      Spacer()
      Button("Jump to") { edit.jump(to: region) }.buttonStyle(.soft)
      Button("Delete") { edit.removeZoomRegion(id: region.id) }.buttonStyle(.soft)
    }
  }

  private func stepper(
    _ title: String, _ text: String, _ region: ZoomRegion, _ key: WritableKeyPath<ZoomRegion, Double>, step: Double,
    in range: ClosedRange<Double>
  ) -> some View {
    let value = Binding(
      get: { region[keyPath: key] },
      set: {
        var next = region
        next[keyPath: key] = $0
        edit.updateZoomRegion(next)
      })
    return Stepper(value: value, in: range, step: step) {
      Text("\(title) \(text)").font(.callout).monospacedDigit()
    }
    .fixedSize()
  }
}
