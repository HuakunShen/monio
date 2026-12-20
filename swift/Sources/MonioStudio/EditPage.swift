// The Edit page: open a `.rec`, preview it, set the cursor and zooms, trim / cut / change speed, export to a file you choose.
// Opening and exporting go through panels, which never appear in automated runs.

import AppKit
import MonioDesignKit
import SwiftUI
import UniformTypeIdentifiers

struct EditPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var edit: EditModel
  @ObservedObject var record: RecordController

  var body: some View {
    PageScaffold {
      PageHeader(page: .edit) {
        Button { chooseRecording() } label: { Label("Open recording…", systemImage: "folder") }
          .buttonStyle(.soft).disabled(StudioLaunch.options.automated)
      }
      if let summary = edit.summary {
        if edit.session != nil {
          EditPreviewCard(preview: edit.preview)
          EditBackdropCard(edit: edit)
          EditCursorCard(edit: edit)
          EditZoomCard(edit: edit)
        }
        summaryCard(summary)
        if edit.session != nil {
          operationCards
          operationList
          exportCard
        }
      } else {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
            Text("No recording open").font(.headline)
            Text("Open a .rec folder, or finish a recording on the Record page and choose Open in Edit. The recording itself is never changed: export writes a new file.")
              .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if !edit.status.isEmpty { Text(edit.status).font(.caption).foregroundStyle(.red) }
          }
        }
      }
    }
  }

  private func summaryCard(_ summary: RecordedSummary) -> some View {
    MonioSection("Recording", systemImage: "film") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Path", value: summary.path, monospaced: true)
          KeyValueRow(label: "Id", value: summary.recordingId, monospaced: true, lineLimit: 1)
          KeyValueRow(label: "Duration", value: summary.durationText)
          KeyValueRow(label: "Complete", value: summary.complete ? "yes" : "no")
          ForEach(summary.trackLines, id: \.self) { KeyValueRow(label: "Track", value: $0) }
          if !edit.status.isEmpty { Text(edit.status).font(.caption).foregroundStyle(.orange) }
        }
      }
    }
  }

  private var operationCards: some View {
    MonioSection("Edits", systemImage: "scissors") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          opRow("Trim", "keep only", $edit.trimIn, $edit.trimOut, "Add trim") { edit.addTrim() }
          opRow("Cut", "remove", $edit.cutStart, $edit.cutEnd, "Add cut") { edit.addCut() }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Text("Speed").frame(width: 50, alignment: .leading)
            field($edit.speedStart)
            Text("to").foregroundStyle(.secondary)
            field($edit.speedEnd)
            Text("at").foregroundStyle(.secondary)
            field($edit.speedFactor)
            Text("x").foregroundStyle(.secondary)
            Button("Add speed") { edit.addSpeed() }.buttonStyle(.soft)
          }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button("Undo") { edit.undo() }.buttonStyle(.soft).disabled(!edit.canUndo)
            Button("Redo") { edit.redo() }.buttonStyle(.soft).disabled(!edit.canRedo)
            Spacer()
            Text("Times are source seconds. Speed is 0.25x to 8x.").font(.caption).foregroundStyle(.secondary)
          }
        }
      }
    }
  }

  private func opRow(_ title: String, _ verb: String, _ a: Binding<Double>, _ b: Binding<Double>, _ button: String, action: @escaping () -> Void) -> some View {
    HStack(spacing: MonioTheme.Spacing.xs) {
      Text(title).frame(width: 50, alignment: .leading)
      field(a)
      Text("to").foregroundStyle(.secondary)
      field(b)
      Text("s").foregroundStyle(.secondary)
      Button(button, action: action).buttonStyle(.soft)
    }
  }

  private func field(_ value: Binding<Double>) -> some View {
    TextField("", value: value, format: .number.precision(.fractionLength(0...2)))
      .textFieldStyle(.roundedBorder).frame(width: 70)
  }

  private var operationList: some View {
    MonioSection("Result", systemImage: "list.bullet") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Source", value: RecordClock.format(edit.sourceDuration))
          KeyValueRow(label: "After edits", value: RecordClock.format(edit.outputDuration))
          if edit.ops.isEmpty {
            Text("No edits yet.").font(.callout).foregroundStyle(.secondary)
          }
          ForEach(Array(edit.ops.enumerated()), id: \.offset) { index, op in
            HStack {
              Text(EditModel.describe(op)).font(.callout)
              Spacer()
              Button("Remove") { edit.remove(at: index) }.buttonStyle(.soft)
            }
          }
          ForEach(Array(edit.problems.enumerated()), id: \.offset) { _, problem in
            Label(problem.message, systemImage: "exclamationmark.triangle").font(.caption).foregroundStyle(.orange)
          }
        }
      }
    }
  }

  private var exportCard: some View {
    MonioSection("Export", systemImage: "square.and.arrow.up") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button("Export…") { chooseDestinationAndExport() }
              .buttonStyle(.brand).disabled(!edit.canExport || StudioLaunch.options.automated)
            switch edit.exportPhase {
            case .idle: EmptyView()
            case .exporting(let p): ProgressView(value: p).frame(width: 160)
            case .done(let path): Text("Saved \(path)").font(.caption).textSelection(.enabled)
            case .failed(let why): Text(why).font(.caption).foregroundStyle(.red)
            }
          }
          Text("Export writes a new mp4 where you choose. An existing file is never overwritten.")
            .font(.caption).foregroundStyle(.secondary)
        }
      }
    }
  }

  private func chooseRecording() {
    guard !StudioLaunch.options.automated else { return }
    let panel = NSOpenPanel()
    panel.canChooseFiles = false
    panel.canChooseDirectories = true
    panel.prompt = "Open recording"
    if panel.runModal() == .OK, let url = panel.url { edit.open(recFolder: url) }
  }

  private func chooseDestinationAndExport() {
    guard !StudioLaunch.options.automated else { return }
    let panel = NSSavePanel()
    panel.allowedContentTypes = [.mpeg4Movie]
    panel.nameFieldStringValue = "edited.mp4"
    if panel.runModal() == .OK, let url = panel.url {
      Task { await edit.export(to: url) }
    }
  }
}

/// The rendered frame at the playhead with a scrubber. Silent.
private struct EditPreviewCard: View {
  @ObservedObject var preview: EditPreviewModel

  var body: some View {
    MonioSection("Preview", systemImage: "play.rectangle") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          ZStack {
            Color.black
            if let image = preview.image {
              Image(decorative: image, scale: 1).resizable().aspectRatio(contentMode: .fit)
            } else {
              Text(preview.status.isEmpty ? "Preparing preview" : preview.status)
                .font(.callout).foregroundStyle(.white.opacity(0.7)).padding()
            }
          }
          .frame(maxWidth: .infinity)
          .frame(height: 340)
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button(preview.isPlaying ? "Pause" : "Play") { preview.togglePlay() }
              .buttonStyle(.soft).disabled(preview.duration <= 0)
            Slider(
              value: Binding(get: { min(preview.time, preview.duration) }, set: { preview.seek($0) }),
              in: 0...max(preview.duration, 0.001))
              .disabled(preview.duration <= 0)
            Text("\(RecordClock.format(preview.time)) / \(RecordClock.format(preview.duration))")
              .font(.system(.caption, design: .monospaced))
          }
          if preview.image != nil, !preview.status.isEmpty {
            Text(preview.status).font(.caption).foregroundStyle(.orange)
          }
        }
      }
    }
    .onDisappear { preview.stop() }
  }
}
