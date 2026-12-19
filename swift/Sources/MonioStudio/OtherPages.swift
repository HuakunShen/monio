// Capture, Sources, OBS, MCP and About pages.

import AppKit
import MonioDesignKit
import MonioMediaCore
import MonioPermissionKit
import SwiftUI

struct CapturePage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel
  @ObservedObject var capture: CaptureModel
  @State private var showOverlayPlayground = false
  @StateObject private var playgroundModel = AnnotationPlaygroundModel()

  private var plan: CaptureSourcePlan { state.captureSource }
  private var real: Bool { plan.isReal }

  var body: some View {
    PageScaffold {
      PageHeader(page: .capture) {
        MonioPill(plan.badge, systemImage: real ? "checkmark.seal" : "wand.and.stars", tint: real ? .green : .orange)
      }
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          Text(real ? "Region screenshot" : "Region screenshot (SIMULATED)").font(.headline)
          Text(real
            ? "Freezes the screen, lets you drag a region and returns it as a PNG. Screen Recording is allowed for this build."
            : "The picker runs on synthetic frames (a gradient with a coordinate grid), not your screen. Real pixels need Screen Recording allowed for this build, and Synthetic switched off.")
            .font(.callout).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          HStack(spacing: MonioTheme.Spacing.sm) {
            Text("Frames").font(.callout.weight(.medium)).fixedSize()
            Picker("Frames", selection: $capture.forceSynthetic) {
              Text("Real when allowed").tag(false)
              Text("Synthetic (SIMULATED)").tag(true)
            }
            .labelsHidden()
            .pickerStyle(.segmented)
            .frame(maxWidth: 340)
            .disabled(capture.phase == .picking)
          }
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button {
              Task { await capture.pick(realAllowed: real) }
            } label: { Label("Select region", systemImage: "viewfinder") }
              .buttonStyle(.brand)
              .disabled(capture.phase == .picking)
            Button {
              showOverlayPlayground = true
            } label: { Label("Overlay Playground", systemImage: "scribble") }
              .buttonStyle(.soft)
            if !real && !capture.forceSynthetic {
              Button("Open Settings") { NSWorkspace.shared.open(MonioPermission.screenRecording.settingsURL) }
                .buttonStyle(.soft)
            }
            statusText
          }
          .sheet(isPresented: $showOverlayPlayground) {
            VStack(spacing: 0) {
              HStack {
                Text("Screen Annotation Playground").font(.headline)
                Spacer()
                Button("Close") { showOverlayPlayground = false }.buttonStyle(.soft)
              }
              .padding(MonioTheme.Spacing.md)
              Divider()
              AnnotationPlaygroundPage(model: playgroundModel)
            }
            .onDisappear { playgroundModel.setLive(false) }
            .frame(minWidth: 680, minHeight: 540)
          }
        }
      }
      MonioSection("Result", systemImage: "photo") {
        if let shot = capture.latest {
          resultCard(shot)
        } else {
          MonioCard {
            Text("No shot yet. Choose Select region, drag a rectangle and press Return. Esc cancels.")
              .font(.callout).foregroundStyle(.secondary)
          }
        }
      }
    }
  }

  @ViewBuilder
  private var statusText: some View {
    switch capture.phase {
    case .picking: Text("Picking… drag a region, Return to commit, Esc to cancel.").font(.caption).foregroundStyle(.secondary)
    case .cancelled(let reason): Text("Cancelled (\(reason)).").font(.caption).foregroundStyle(.secondary)
    case .failed(let message): Text(message).font(.caption).foregroundStyle(.red)
    case .idle: EmptyView()
    }
  }

  private func resultCard(_ shot: CaptureResult) -> some View {
    MonioCard {
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        if let image = NSImage(data: shot.png) {
          Image(nsImage: image)
            .resizable()
            .aspectRatio(contentMode: .fit)
            .frame(maxHeight: 300)
            .clipShape(RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous))
            .overlay(RoundedRectangle(cornerRadius: MonioTheme.Radius.sm, style: .continuous).strokeBorder(MonioTheme.Surface.hairline))
            .frame(maxWidth: .infinity)
        }
        HStack(spacing: MonioTheme.Spacing.xs) {
          Text(shot.sizeText).font(.system(.callout, design: .monospaced))
          if shot.synthetic { MonioPill("SIMULATED: synthetic frames", tint: .orange) }
          Spacer()
          Button("Copy PNG") { capture.copyPNG() }.buttonStyle(.soft)
          Button("Save PNG…") { capture.savePNG() }.buttonStyle(.brand).disabled(StudioLaunch.options.automated)
        }
        Divider()
        Text("Annotate").font(.headline)
        AnnotateView(result: shot)
      }
    }
  }
}

struct SourcesPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel
  @ObservedObject var media: MediaModel

  var body: some View {
    PageScaffold {
      PageHeader(page: .sources) {
        Button { refresh() } label: { Label("Refresh sources", systemImage: "arrow.clockwise") }
          .buttonStyle(.soft)
      }
      HStack(alignment: .top, spacing: MonioTheme.Spacing.md) {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            Text("Video source").font(.headline)
            Picker("Video source", selection: $media.video) {
              Text("None").tag(String?.none)
              ForEach(media.videoTracks, id: \.id) { Text($0.label).tag(String?.some($0.id)) }
            }.labelsHidden()
            Text("Audio source").font(.headline)
            Picker("Audio source", selection: $media.audio) {
              Text("None").tag(String?.none)
              ForEach(media.audioTracks, id: \.id) { Text($0.label).tag(String?.some($0.id)) }
            }.labelsHidden()
            ProgressView(value: Double(min(1, media.level))).tint(MonioTheme.Brand.blue)
            askRow(.camera)
            askRow(.microphone)
            if !state.screenAllowed {
              Text("Window sources need Screen Recording. Allow it on the Permissions page.")
                .font(.caption).foregroundStyle(.secondary)
            }
            if !media.status.isEmpty { Text(media.status).font(.caption).foregroundStyle(.red) }
          }
        }
        .frame(width: 300)
        MonioCard(padding: 0) {
          ZStack {
            Color.black
            if let image = media.preview {
              Image(nsImage: image).resizable().aspectRatio(contentMode: .fit)
            } else {
              VStack(spacing: 6) {
                Image(systemName: "video.slash").font(.title2)
                Text("No video").font(.callout)
              }.foregroundStyle(.white.opacity(0.7))
            }
          }
          .aspectRatio(16.0 / 9.0, contentMode: .fit)
          .clipShape(RoundedRectangle(cornerRadius: MonioTheme.Radius.lg, style: .continuous))
        }
      }
    }
    .task { refresh() }
  }

  private func refresh() {
    media.screenAllowed = state.screenAllowed
    media.hostDir = state.host.runtimeDir
    media.start()
    Task { await media.refreshSources() }
  }

  /// "Ask" only when the permission has never been asked: the explicit user action.
  @ViewBuilder
  private func askRow(_ permission: MonioPermission) -> some View {
    let row = PermissionRowUI.make(permission: permission, state: permissions.snapshot[permission])
    HStack {
      Text("\(row.title): \(row.status)").font(.caption).foregroundStyle(.secondary)
      if row.showsAsk {
        Button("Ask") { Task { await permissions.requestAccess(permission) } }.buttonStyle(.soft)
      }
    }
  }
}

struct OBSPage: View {
  @ObservedObject var media: MediaModel

  var body: some View {
    PageScaffold {
      PageHeader(page: .obs)
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
          HStack(spacing: MonioTheme.Spacing.xs) {
            Button(media.publication == nil ? "Publish to OBS" : "Stop publishing") { media.togglePublish() }
              .buttonStyle(.brand)
            if media.publication != nil {
              MonioPill("viewers: \(media.viewers)", systemImage: "eye", tint: .green)
            }
          }
          if let p = media.publication {
            HStack {
              Text(p.url).font(.system(.caption, design: .monospaced)).textSelection(.enabled).lineLimit(2)
              Spacer()
              Button("Copy URL") { media.copyURL() }.buttonStyle(.soft)
            }
          }
          Text(media.publication == nil
            ? "Pick a source on the Sources page, then publish. In OBS add a Browser Source and paste the URL. No plugin or driver needed."
            : "In OBS: Sources + → Browser → paste this URL, tick “Control audio via OBS”, 1280×720.")
            .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          if !media.status.isEmpty { Text(media.status).font(.caption).foregroundStyle(.red) }
        }
      }
      MonioSection("Scene control (obs-websocket)", systemImage: "slider.horizontal.3") {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
            HStack(spacing: MonioTheme.Spacing.sm) {
              TextField("OBS scene", text: $media.obsScene).textFieldStyle(.roundedBorder).frame(width: 160)
              SecureField("OBS WebSocket password", text: $media.obsPassword).textFieldStyle(.roundedBorder).frame(width: 220)
              Button("Add to OBS") { media.addToOBS() }.buttonStyle(.brand).disabled(media.publication == nil)
            }
            Text(media.obsNote.isEmpty ? "Enable the WebSocket server in OBS and type its password here. The password is never stored; recording and streaming are never started." : media.obsNote)
              .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
  }
}

struct MCPPage: View {
  @ObservedObject var host: HostStatusModel
  @State private var port = 8765
  @State private var selectedTools: Set<String> = []

  var body: some View {
    let tools = MCPToolCatalog.all.map(\.name).filter { selectedTools.contains($0) }
    let config = MCPConfig(runtimeDir: host.mcpRuntimeDir, httpPort: port, tools: tools)
    PageScaffold {
      PageHeader(page: .mcp)
      MonioSection("Host", systemImage: "server.rack") {
        MonioCard { hostDescribe }
      }
      MonioSection("monio mcp", systemImage: "chevron.left.forwardslash.chevron.right") {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.md) {
            CodeBlock(title: tools.isEmpty ? "Command (default tool set)" : "Command (narrowed with --tools)", text: config.stdioCommandLine)
            Text("--tools only narrows: name the tools a client may use. Tools that record, trace or act are off until named. \(MCPToolCatalog.hookAndInjectNote)")
              .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
            if host.ownsHost {
              Text("This host keeps its token in memory, so a separate `monio mcp` process cannot connect to it. Start a host with a token file for an external MCP client.")
                .font(.caption).foregroundStyle(.orange).fixedSize(horizontal: false, vertical: true)
            }
            LazyVGrid(columns: [GridItem(.adaptive(minimum: 210), alignment: .leading)], alignment: .leading, spacing: 6) {
              ForEach(MCPToolCatalog.all) { tool in
                Toggle(
                  isOn: Binding(
                    get: { selectedTools.contains(tool.name) },
                    set: { on in if on { selectedTools.insert(tool.name) } else { selectedTools.remove(tool.name) } })
                ) {
                  Text(tool.name).font(.system(.caption, design: .monospaced))
                }
                .toggleStyle(.checkbox)
                .help("\(tool.group): \(tool.note)")
              }
            }
          }
        }
      }
      MonioSection("Claude Code", systemImage: "terminal") {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.md) {
            CodeBlock(title: "stdio", text: config.claudeCodeStdio)
            CodeBlock(title: "http (loopback, bearer token)", text: config.claudeCodeHTTP)
          }
        }
      }
      MonioSection("Cursor and other clients (mcp.json)", systemImage: "curlybraces") {
        MonioCard {
          VStack(alignment: .leading, spacing: MonioTheme.Spacing.md) {
            CodeBlock(title: "stdio", text: config.stdioJSON)
            CodeBlock(title: "http", text: config.httpJSON)
            HStack {
              Text("HTTP port").font(.callout).foregroundStyle(.secondary)
              TextField("Port", value: $port, format: .number.grouping(.never)).textFieldStyle(.roundedBorder).frame(width: 90)
              Spacer()
            }
            Text("Start the HTTP server with: \(config.httpCommandLine). It prints the bearer token once on stderr; paste it where the placeholder is.")
              .font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
          }
        }
      }
    }
  }

  @ViewBuilder
  private var hostDescribe: some View {
    switch host.state {
    case .running(let summary):
      VStack(alignment: .leading, spacing: MonioTheme.Spacing.sm) {
        Text("host.describe: monio-host \(summary.version), protocol \(summary.protocolMajor)").font(.headline)
        groupRow("available", summary.available, .green)
        groupRow("backendUnavailable", summary.backendUnavailable, .orange)
        groupRow("notCompiledIn", summary.notCompiledIn, .gray)
      }
    case .stopped(let reason), .dropped(let reason):
      Label("Not connected: \(reason). Start the host on Overview.", systemImage: "bolt.slash").font(.callout).foregroundStyle(.secondary)
    case .binaryNotFound:
      Label(HostCardText.detail(.binaryNotFound, synthetic: false), systemImage: "bolt.slash").font(.callout).foregroundStyle(.secondary)
    case .notChecked, .checking, .starting:
      HStack {
        Text("Not connected yet. Start the host on Overview.").font(.callout).foregroundStyle(.secondary)
      }
    }
  }

  private func groupRow(_ title: String, _ ids: [String], _ tint: Color) -> some View {
    HStack(alignment: .firstTextBaseline, spacing: MonioTheme.Spacing.xs) {
      Text(title).font(.caption).foregroundStyle(.secondary).frame(width: 130, alignment: .leading)
      if ids.isEmpty {
        Text("none").font(.caption).foregroundStyle(.tertiary)
      } else {
        Text(ids.joined(separator: ", ")).font(.system(.caption, design: .monospaced)).foregroundStyle(tint)
          .fixedSize(horizontal: false, vertical: true)
      }
    }
  }
}

struct AboutPage: View {
  @ObservedObject var state: StudioState
  @ObservedObject var permissions: PermissionsModel
  @ObservedObject var host: HostStatusModel
  @ObservedObject var media: MediaModel

  private var version: String {
    Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? "0.1.0 (development)"
  }

  private var buildKind: String {
    #if DEBUG
    "debug"
    #else
    "release"
    #endif
  }

  var body: some View {
    PageScaffold {
      PageHeader(page: .about)
      MonioCard {
        VStack(alignment: .leading, spacing: MonioTheme.Spacing.xs) {
          KeyValueRow(label: "Monio Studio", value: version)
          KeyValueRow(label: "Build", value: buildKind)
          KeyValueRow(label: "macOS", value: ProcessInfo.processInfo.operatingSystemVersionString)
          KeyValueRow(label: "Material", value: MonioGlassSupport.isAvailable ? "Liquid Glass" : "Materials fallback")
        }
      }
      MonioSection("Evidence: REAL, SIMULATED, NOT RUN", systemImage: "checkmark.seal") {
        MonioCard(padding: 0) {
          let rows = EvidenceRow.rows(
            screenAllowed: state.screenAllowed, host: host.state,
            glass: MonioGlassSupport.isAvailable, obsPublishing: media.publication != nil)
          VStack(spacing: 0) {
            ForEach(Array(rows.enumerated()), id: \.element.id) { index, row in
              HStack(alignment: .firstTextBaseline, spacing: MonioTheme.Spacing.sm) {
                Text(row.name).font(.callout.weight(.semibold)).frame(width: 150, alignment: .leading)
                MonioPill(row.status.rawValue, tint: tint(row.status))
                Text(row.note).font(.caption).foregroundStyle(.secondary).fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: 0)
              }
              .padding(MonioTheme.Spacing.sm)
              if index < rows.count - 1 { Divider() }
            }
          }
        }
      }
    }
  }

  private func tint(_ status: EvidenceStatus) -> Color {
    switch status {
    case .real: .green
    case .simulated: .orange
    case .notRun: .gray
    }
  }
}
