// The Trajectory page: explicit Start / Refresh state / Stop / Export / Discard over the host's `trajectory.*` RPCs,
// redaction notice, configurable options and limits, live metrics, exported folder path, recoverable `.partial` list,
// and plain-words refusal reasons. Nothing starts on appear.

import MonioDesignKit
import SwiftUI

struct TrajectoryPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var host: HostStatusModel
  @ObservedObject var trajectory: TrajectoryController

  private var hostReady: Bool { host.ownsHost && host.state.isRunning }

  private var isSimulatedHost: Bool {
    if host.synthetic { return true }
    if case .running(let summary) = host.state { return summary.anySimulated }
    return false
  }

  private var badgeSymbol: String {
    switch trajectory.phase {
    case .idle: "circle.dashed"
    case .recording: "record.circle.fill"
    case .stopped: "pause.circle"
    }
  }

  private var badgeTint: Color {
    switch trajectory.phase {
    case .idle: .secondary
    case .recording: .red
    case .stopped: .orange
    }
  }

  var body: some View {
    PageScaffold {
      PageHeader(page: .trajectory) {
        HStack(spacing: MonioTheme.Spacing.xs) {
          MonioPill(trajectory.badgeText, systemImage: badgeSymbol, tint: badgeTint)
          if isSimulatedHost {
            MonioPill("SIMULATED host", systemImage: "wand.and.stars", tint: .orange)
          }
        }
      }
      if let note = trajectory.droppedNote { noteCard(note) }
      if let refusal = trajectory.refusal { refusalCard(refusal) }
      setupCard
      statusCard
    }
    .onAppear { trajectory.onAppear() }
    .task(id: trajectory.phase) {
      while trajectory.phase == .recording, !Task.isCancelled {
        try? await Task.sleep(nanoseconds: 1_000_000_000)
        if Task.isCancelled { break }
        await trajectory.poll()
      }
    }
  }

  private var setupCard: some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        Text("Trajectory setup").font(.headline)
        if !hostReady {
          Label(
            "The host is not running. Start the host on Overview first (trajectory requires a configured trajectory directory and grants).",
            systemImage: "bolt.slash"
          )
          .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          Button("Go to Overview") { state.go(.overview) }.buttonStyle(.soft)
        }
        HStack(spacing: MonioTheme.Spacing.md) {
          Toggle("Include screenshots (after action)", isOn: $trajectory.includeScreenshots)
            .disabled(!hostReady || trajectory.phase.isLive)
          Toggle("Include UI trees (inline)", isOn: $trajectory.includeTrees)
            .disabled(!hostReady || trajectory.phase.isLive)
        }
        HStack(spacing: MonioTheme.Spacing.md) {
          HStack(spacing: MonioTheme.Spacing.xs) {
            Text("Max turns").font(.callout).foregroundStyle(.secondary)
            TextField("Host ceiling (500)", value: $trajectory.maxTurns, format: .number.grouping(.never))
              .textFieldStyle(.roundedBorder)
              .frame(width: 140)
              .disabled(!hostReady || trajectory.phase.isLive)
          }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Text("Max bytes").font(.callout).foregroundStyle(.secondary)
            TextField("Host ceiling (200 MB)", value: $trajectory.maxBytes, format: .number.grouping(.never))
              .textFieldStyle(.roundedBorder)
              .frame(width: 160)
              .disabled(!hostReady || trajectory.phase.isLive)
          }
        }
        HStack(spacing: MonioTheme.Spacing.xs) {
          Button {
            Task { await trajectory.start() }
          } label: { Label("Start", systemImage: "record.circle") }
            .buttonStyle(.brand)
            .disabled(!hostReady || !trajectory.canStart)
          Button {
            Task { await trajectory.refreshState() }
          } label: { Label("Refresh state", systemImage: "arrow.clockwise") }
            .buttonStyle(.soft)
            .disabled(!hostReady || !trajectory.canRefresh)
          Button("Stop") { Task { await trajectory.stop() } }
            .buttonStyle(.soft)
            .disabled(!hostReady || !trajectory.canStop)
          Button {
            Task { await trajectory.export() }
          } label: { Label("Export", systemImage: "square.and.arrow.up") }
            .buttonStyle(.brand)
            .disabled(!hostReady || !trajectory.canExport)
          Button("Discard") { Task { await trajectory.discard() } }
            .buttonStyle(.soft)
            .disabled(!hostReady || !trajectory.canDiscard)
        }
        if let note = trajectory.statusNote {
          Text(note).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        }
        Text("Nothing records until you press Start. Typed text and secure fields are always redacted by the host (text is stored as character length only; secure fields keep only the refusal).")
          .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
        Text("Export is explicit: unexported .partial folders are deleted when the session or host exits. Pressing Export finalizes the manifest and renames the folder to .traj (only if the host owner's export policy allows it).")
          .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
      }
    }
  }

  private var statusCard: some View {
    MonioSection("Status", systemImage: "gauge") {
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Trajectory id", value: trajectory.trajectoryId ?? "none", monospaced: true, lineLimit: 1)
          KeyValueRow(
            label: "State",
            value: trajectory.hostState + (trajectory.reason.map { " (\($0))" } ?? ""))
          KeyValueRow(label: "Turns", value: turnsValue)
          KeyValueRow(label: "Dropped turns", value: String(trajectory.droppedTurns))
          KeyValueRow(label: "Bytes", value: bytesValue)
          if let droppedFrom = trajectory.screenshotsDroppedFrom {
            KeyValueRow(label: "Screenshots", value: "stopped from turn \(droppedFrom) (80% byte ceiling)")
          }
          if let exportedPath = trajectory.exportedPath {
            KeyValueRow(label: "Exported folder", value: exportedPath, monospaced: true)
          }
          if let manifestPath = trajectory.exportedManifestPath {
            KeyValueRow(label: "Manifest", value: manifestPath, monospaced: true)
          }
          Divider().padding(.vertical, 2)
          if trajectory.recoverablePartials.isEmpty {
            KeyValueRow(label: "Recoverable", value: "none")
          } else {
            ForEach(trajectory.recoverablePartials) { item in
              KeyValueRow(
                label: "Recoverable",
                value: "\(item.trajId).partial (\(item.kind), complete: \(item.complete ? "yes" : "no"))",
                monospaced: true)
            }
            Text("Leftover .partial folders from a crashed host are listed for manual inspection only; adopting them is not supported.")
              .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
  }

  private var turnsValue: String {
    if let limits = trajectory.limits {
      return "\(trajectory.turnCount) / \(limits.maxTurns)"
    }
    return String(trajectory.turnCount)
  }

  private var bytesValue: String {
    let used = ByteCountFormatter.string(fromByteCount: Int64(trajectory.bytesUsed), countStyle: .file)
    if let limits = trajectory.limits {
      let max = ByteCountFormatter.string(fromByteCount: Int64(limits.maxBytes), countStyle: .file)
      return "\(used) / \(max)"
    }
    return used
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
}
