// New in Monio (PERM-1). Xross shows only bundle id and path for the process holding a grant.
// This adds the code-signing identity (identifier, team, CDHash) so a UI can tell a stale
// build from the live one, and flags when that identity changed since the last recorded launch.

import Foundation
import Security

public struct RunningBundleIdentity: Equatable, Sendable {
  public var bundleIdentifier: String?
  /// The `.app` bundle path, or the executable path for a bare command-line tool.
  public var path: String
  public var signingIdentifier: String?
  public var teamIdentifier: String?
  /// Lower-case hex of the code directory hash. Changes on every rebuild.
  public var cdHashHex: String?

  public init(
    bundleIdentifier: String?,
    path: String,
    signingIdentifier: String?,
    teamIdentifier: String?,
    cdHashHex: String?
  ) {
    self.bundleIdentifier = bundleIdentifier
    self.path = path
    self.signingIdentifier = signingIdentifier
    self.teamIdentifier = teamIdentifier
    self.cdHashHex = cdHashHex
  }

  /// A single string that changes when any identity part changes.
  public var fingerprint: String {
    [
      bundleIdentifier ?? "-",
      signingIdentifier ?? "-",
      teamIdentifier ?? "-",
      cdHashHex ?? "-",
      path,
    ].joined(separator: "|")
  }

  /// The identity of the running process.
  public static func current(bundle: Bundle = .main) -> RunningBundleIdentity {
    let bundlePath = bundle.bundlePath
    let path: String
    if bundlePath.hasSuffix(".app") {
      path = bundlePath
    } else {
      path = bundle.executablePath ?? CommandLine.arguments.first ?? ""
    }

    var signingIdentifier: String?
    var teamIdentifier: String?
    var cdHashHex: String?

    var code: SecCode?
    var staticCode: SecStaticCode?
    if SecCodeCopySelf(SecCSFlags(rawValue: 0), &code) == errSecSuccess, let code,
      SecCodeCopyStaticCode(code, SecCSFlags(rawValue: 0), &staticCode) == errSecSuccess,
      let staticCode
    {
      var raw: CFDictionary?
      // kSecCSSigningInformation is 1 << 1.
      let flags = SecCSFlags(rawValue: 2)
      if SecCodeCopySigningInformation(staticCode, flags, &raw) == errSecSuccess,
        let info = raw as? [String: Any]
      {
        // Literal keys: these are the values of kSecCodeInfoIdentifier, kSecCodeInfoTeamIdentifier
        // and kSecCodeInfoUnique, spelled out to avoid the Swift 6 global-variable warning.
        signingIdentifier = info["identifier"] as? String
        teamIdentifier = info["teamid"] as? String
        if let unique = info["unique"] as? Data {
          cdHashHex = unique.map { String(format: "%02x", $0) }.joined()
        }
      }
    }

    return RunningBundleIdentity(
      bundleIdentifier: bundle.bundleIdentifier,
      path: path,
      signingIdentifier: signingIdentifier,
      teamIdentifier: teamIdentifier,
      cdHashHex: cdHashHex)
  }
}

/// Remembers the identity seen at the last recorded launch, so a UI can say the grant may
/// belong to a different build. Stored in an injectable `UserDefaults`.
public struct IdentityLaunchRecord {
  /// `monio.permissions.identity.lastLaunch`
  public static let key = "monio.permissions.identity.lastLaunch"

  public let defaults: UserDefaults

  public init(defaults: UserDefaults = .standard) {
    self.defaults = defaults
  }

  /// True when a previous launch was recorded and its fingerprint differs from `current`.
  /// With no previous record there is nothing to compare, so the answer is false.
  public func identityChangedSinceLastLaunch(_ current: RunningBundleIdentity) -> Bool {
    guard let stored = defaults.string(forKey: Self.key) else { return false }
    return stored != current.fingerprint
  }

  /// Record `current` as the identity of this launch.
  public func recordLaunch(_ current: RunningBundleIdentity) {
    defaults.set(current.fingerprint, forKey: Self.key)
  }
}
