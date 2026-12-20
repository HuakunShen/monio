// The Record page: window picker, in-window indicator HUD (no menu bar item), Start / Pause / Resume / Stop, elapsed time,
// limits, refusal reasons in plain words, and the finished `.rec` with its manifest summary.

import AppKit
import MonioDesignKit
import MonioPermissionKit
import SwiftUI

struct RecordPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var host: HostStatusModel
  @ObservedObject var record: RecordController

  private var plan: RecordSourcePlan { record.sourcePlan(screenGranted: state.screenAllowed) }
  private var launchSynthetic: Bool { StudioLaunch.options.synthetic || host.synthetic }

  var body: some View {
    PageScaffold {
      PageHeader(page: .record) {
        MonioPill(
          record.simulated || plan.isSimulated ? "SIMULATED source" : "REAL source",
          systemImage: record.simulated || plan.isSimulated ? "wand.and.stars" : "checkmark.seal",
          tint: record.simulated || plan.isSimulated ? .orange : .green)
      }
      RecordHUD(record: record)
      if let note = record.droppedNote { noteCard(note) }
      if let refusal = record.refusal { refusalCard(refusal) }
      setupCard
      stateCard
      if let summary = record.summary { resultCard(summary) }
    }
    .onAppear { record.onAppear() }
    .task(id: record.phase) {
      // Poll the host only while a recording the user started is live.
      while record.phase.isLive, !Task.isCancelled {
        try? await Task.sleep(nanoseconds: 1_000_000_000)
        if Task.isCancelled { break }
        await record.poll()
      }
    }
  }

  private var hostReady: Bool { host.ownsHost && host.state.isRunning }

  private var setupCard: some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        Text("Recording").font(.headline)
        if !hostReady {
          Label("The host is not running. Turn on Record a window under Grants on Overview, then press Start host.", systemImage: "bolt.slash")
            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          Button("Go to Overview") { state.go(.overview) }.buttonStyle(.soft)
          Divider()
          sourceSelector
        } else {
          HStack(spacing: MonioTheme.Spacing.xs) {
            Picker("Window", selection: $record.selectedTarget) {
              Text("Choose a window").tag(String?.none)
              ForEach(record.targets) { Text($0.label).tag(String?.some($0.id)) }
            }
            .frame(maxWidth: 360)
            .disabled(record.phase.isLive)
            Button("List windows") { Task { await record.refreshTargets() } }
              .buttonStyle(.soft).disabled(record.phase.isLive)
          }
          HStack(spacing: MonioTheme.Spacing.md) {
            Toggle("System audio", isOn: $record.includeSystemAudio)
              .disabled(record.phase.isLive || !host.grants.isOn("audio.system"))
            Toggle("Microphone", isOn: $record.includeMic)
              .disabled(record.phase.isLive || !host.grants.isOn("audio.mic"))
            Toggle("Editable cursor and auto zoom", isOn: $record.editableCursor)
              .disabled(record.phase.isLive)
          }
          Text("Records the pointer separately so the cursor and zooms can be edited afterwards. The raw video file then has no cursor.")
            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          Divider()
          sourceSelector
          Button {
            Task { await record.start() }
          } label: { Label("Start recording", systemImage: "record.circle") }
            .buttonStyle(.brand)
            .disabled(!record.canStart)
        }
        Text("Nothing records until you press Start. The recording goes to Studio's own recordings folder; limits can only be lowered, never raised.")
          .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      }
    }
  }

  private var sourceSelector: some View {
    VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
      HStack(spacing: MonioTheme.Spacing.sm) {
        Text("Source").font(.callout.weight(.semibold))
        Picker("Source", selection: $record.wantsRealSource) {
          Text("Simulated source").tag(false)
          Text("Real ScreenCaptureKit window").tag(true)
        }
        .pickerStyle(.segmented)
        .labelsHidden()
        .frame(maxWidth: 420)
        .disabled(record.phase.isLive)
      }
      KeyValueRow(
        label: "Launch flag",
        value: launchSynthetic
          ? "--synthetic (StudioLaunch.options.synthetic enabled; host providers stay simulated)"
          : "Live host launch (no --synthetic flag; governed by live toggle above)")
      KeyValueRow(
        label: "Live toggle",
        value: record.wantsRealSource ? "Real ScreenCaptureKit window" : "Simulated source")
      if !state.screenAllowed {
        HStack(alignment: .center, spacing: MonioTheme.Spacing.xs) {
          Label(
            record.sourceUnavailableReason(screenGranted: false, launchSynthetic: launchSynthetic) ?? "",
            systemImage: "exclamationmark.triangle.fill"
          )
          .font(.caption)
          .foregroundStyle(.orange)
          .fixedSize(horizontal: false, vertical: true)
          Spacer(minLength: MonioTheme.Spacing.xs)
          Button("Permissions") { state.go(.permissions) }.buttonStyle(.soft)
          Button("Open Settings") { NSWorkspace.shared.open(MonioPermission.screenRecording.settingsURL) }.buttonStyle(.soft)
        }
      } else if let why = record.sourceUnavailableReason(screenGranted: true, launchSynthetic: launchSynthetic) {
        Text(why)
          .font(.caption)
          .foregroundStyle(launchSynthetic ? .orange : .secondary)
          .fixedSize(horizontal: false, vertical: true)
      }
      if case .synthetic(let why) = plan {
        Text("Effective source: SIMULATED — \(why).")
          .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      }
    }
  }

  private var stateCard: some View {
    MonioSection("Host state", systemImage: "gauge") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "State", value: record.hostState)
          KeyValueRow(label: "Recording id", value: record.recordingId ?? "none", monospaced: true, lineLimit: 1)
          if let limits = record.limits {
            KeyValueRow(label: "Max duration", value: limits.maxDurationS.map { "\($0) s" } ?? "none")
            KeyValueRow(label: "Max size", value: limits.maxBytes.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) } ?? "none")
            KeyValueRow(label: "Free space floor", value: limits.minFreeBytes.map { ByteCountFormatter.string(fromByteCount: Int64($0), countStyle: .file) } ?? "none")
          } else {
            KeyValueRow(label: "Limits", value: "shown once a recording starts")
          }
          if let end = record.endNote { KeyValueRow(label: "Ended", value: end) }
        }
      }
    }
  }

  private func noteCard(_ text: String) -> some View {
    MonioCard {
      Label(text, systemImage: "arrow.triangle.2.circlepath").font(.callout).fixedSize(horizontal: false, vertical: true)
    }
  }

  private func refusalCard(_ refusal: RecordRefusal) -> some View {
    MonioCard(highlighted: true) {
      VStack(alignment: .leading, spacing: 4) {
        Label(refusal.text, systemImage: "exclamationmark.octagon.fill")
          .font(.callout.weight(.semibold)).foregroundStyle(.red).fixedSize(horizontal: false, vertical: true)
        Text([refusal.code, refusal.reason].compactMap { $0 }.joined(separator: " / "))
          .font(.system(.caption, design: .monospaced)).foregroundStyle(.secondary)
      }
    }
  }

  private func resultCard(_ summary: RecordedSummary) -> some View {
    MonioSection("Finished recording", systemImage: "film") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Path", value: summary.path, monospaced: true)
          KeyValueRow(label: "Duration", value: summary.durationText)
          KeyValueRow(label: "Complete", value: summary.complete ? "yes" : "no")
          KeyValueRow(label: "State", value: summary.state + (summary.reason.map { " (\($0))" } ?? ""))
          ForEach(summary.trackLines, id: \.self) { KeyValueRow(label: "Track", value: $0) }
          if let pointer = summary.pointer {
            KeyValueRow(label: "Pointer track", value: pointer.countsText)
            if let why = pointer.zoomNote {
              Text(why).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            }
          }
          if let pointerNote = summary.pointerNote { Text(pointerNote).font(.caption).foregroundStyle(.red) }
          if let note = summary.note { Text(note).font(.caption).foregroundStyle(.red) }
          Button("Open in Edit") {
            state.edit.open(recFolder: URL(fileURLWithPath: summary.path))
            state.go(.edit)
          }
          .buttonStyle(.soft)
        }
      }
    }
  }
}

/// The in-window recording indicator and controls: a pulsing dot while recording, elapsed time, Pause, Resume, Stop.
struct RecordHUD: View {
  @ObservedObject var record: RecordController

  var body: some View {
    MonioBarChrome {
      if record.phase == .recording {
        MonioPulsingDot()
      } else {
        Circle().fill(record.phase == .paused ? Color.orange : Color.secondary.opacity(0.5)).frame(width: 10, height: 10)
      }
      Text(record.indicatorText ?? "Not recording")
        .font(.callout.weight(.semibold))
        .foregroundStyle(record.phase == .recording ? Color.red : Color.primary)
      TimelineView(.periodic(from: .now, by: 0.5)) { context in
        Text(RecordClock.format(record.elapsed(at: context.date)))
          .font(.system(.title3, design: .monospaced))
      }
      Spacer(minLength: MonioTheme.Spacing.md)
      if record.canResume {
        Button("Resume") { Task { await record.resume() } }.buttonStyle(.soft)
      } else {
        Button("Pause") { Task { await record.pause() } }.buttonStyle(.soft).disabled(!record.canPause)
      }
      Button("Stop") { Task { await record.stop() } }.buttonStyle(.brand).disabled(!record.canStop)
    }
  }
}
