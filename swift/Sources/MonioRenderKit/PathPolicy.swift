// Turns a caller's path string into a real file URL. With a root, the result is guaranteed to be inside it after
// every symlink and `..` is resolved. Without a root (the command line, run by a person or a trusted script) paths are
// resolved the same way but not confined.
import Foundation

public struct PathPolicy: Sendable {
  /// Resolved absolute path of the root, or nil for no confinement.
  public let root: String?
  /// Where relative paths start.
  public let base: String

  public static func unrestricted(base: String = FileManager.default.currentDirectoryPath) -> PathPolicy {
    PathPolicy(root: nil, base: base)
  }

  /// `dir` must be an absolute path to an existing directory.
  public static func confined(to dir: String) throws -> PathPolicy {
    guard dir.hasPrefix("/") else { throw Failure(.badArgument, "--root must be an absolute path") }
    let real = try realPath(dir, base: "/")
    var isDir: ObjCBool = false
    guard FileManager.default.fileExists(atPath: real, isDirectory: &isDir), isDir.boolValue else {
      throw Failure(.notFound, "--root is not a directory")
    }
    return PathPolicy(root: real, base: real)
  }

  public func resolve(_ path: String) throws -> URL {
    guard !path.isEmpty, !path.contains("\0") else { throw Failure(.badArgument, "empty or invalid path") }
    let real = try Self.realPath(path, base: base)
    if !contains(real) { throw Failure(.pathOutsideRoot, "the path is outside the root: \(path)") }
    return URL(fileURLWithPath: real)
  }

  func contains(_ resolved: String) -> Bool {
    guard let root else { return true }
    return resolved == root || resolved.hasPrefix(root.hasSuffix("/") ? root : root + "/")
  }

  /// POSIX path resolution that also works when the tail does not exist yet: components are taken left to right,
  /// a symlink (dangling or not) is followed before the next component, so `..` applies to the link's target.
  static func realPath(_ path: String, base: String) throws -> String {
    var pending = (path.hasPrefix("/") ? path : base + "/" + path).split(separator: "/").map(String.init)
    var done: [String] = []
    var links = 0
    while !pending.isEmpty {
      let c = pending.removeFirst()
      if c == "." { continue }
      if c == ".." { if !done.isEmpty { done.removeLast() }; continue }
      let candidate = "/" + (done + [c]).joined(separator: "/")
      if let target = try? FileManager.default.destinationOfSymbolicLink(atPath: candidate) {
        links += 1
        if links > 32 { throw Failure(.badArgument, "too many symbolic links") }
        if target.hasPrefix("/") { done = [] }
        pending = target.split(separator: "/").map(String.init) + pending
      } else {
        done.append(c)
      }
    }
    return "/" + done.joined(separator: "/")
  }
}

/// True when any component of `url` is a `.rec` folder (the recording itself is never written).
func isInsideRecording(_ url: URL) -> Bool {
  url.pathComponents.contains { $0.lowercased().hasSuffix(".rec") }
}
