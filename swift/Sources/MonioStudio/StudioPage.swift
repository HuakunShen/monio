// The ten pages of Monio Studio, their order, symbols and keyboard shortcuts. Pure: no UI types.

import Foundation

enum StudioPage: String, CaseIterable, Identifiable, Sendable {
  case overview, permissions, capture, record, edit, trajectory, sources, obs, mcp, about

  var id: String { rawValue }

  var title: String {
    switch self {
    case .overview: "Overview"
    case .permissions: "Permissions"
    case .capture: "Capture"
    case .record: "Record"
    case .edit: "Edit"
    case .trajectory: "Trajectory"
    case .sources: "Sources"
    case .obs: "OBS"
    case .mcp: "MCP / Embedding"
    case .about: "About / Evidence"
    }
  }

  var subtitle: String {
    switch self {
    case .overview: "Host, permissions and quick actions"
    case .permissions: "What macOS has allowed this build to do"
    case .capture: "Pick a region of the screen, annotate and keep the shot"
    case .record: "Record one window through the host, with a visible indicator"
    case .edit: "Open a recording, trim, cut and change speed, then export"
    case .trajectory: "Audit trail of host actions, trees and screenshots"
    case .sources: "Video and audio sources with a live preview"
    case .obs: "Publish a Browser Source URL and control a scene"
    case .mcp: "Connect an AI client to a running monio host"
    case .about: "Version, build and what is real or simulated"
    }
  }

  var symbol: String {
    switch self {
    case .overview: "square.grid.2x2"
    case .permissions: "lock.shield"
    case .capture: "viewfinder"
    case .record: "record.circle"
    case .edit: "scissors"
    case .trajectory: "point.topleft.down.curvedto.point.bottomright.up"
    case .sources: "play.rectangle"
    case .obs: "dot.radiowaves.left.and.right"
    case .mcp: "terminal"
    case .about: "info.circle"
    }
  }

  /// 1...9 for the first nine pages, 0 for the tenth page: the digit used with Command.
  var shortcutDigit: Int { ((Self.allCases.firstIndex(of: self) ?? 0) + 1) % 10 }

  var shortcutCharacter: Character { Character(String(shortcutDigit)) }

  /// The page for a Command-digit shortcut (`1`...`9`, then `0` for the 10th). Nil outside those digits.
  static func page(forShortcut character: Character) -> StudioPage? {
    guard let digit = Int(String(character)) else { return nil }
    let index = digit == 0 ? 9 : digit - 1
    guard index >= 0, index < allCases.count else { return nil }
    return allCases[index]
  }

  /// Parses the `--page` flag value. The MCP page also answers to `mcp`; case does not matter.
  static func parse(_ name: String) -> StudioPage? {
    allCases.first { $0.rawValue == name.lowercased() }
  }
}
