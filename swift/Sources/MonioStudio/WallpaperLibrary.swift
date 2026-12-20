// The desktop pictures installed on this Mac, offered as backdrops. Nothing is shipped with the app.

import CoreGraphics
import Foundation
import ImageIO

struct Wallpaper: Identifiable, Equatable, Sendable {
  let url: URL
  var id: String { url.path }
  var name: String { url.deletingPathExtension().lastPathComponent }
}

enum WallpaperLibrary {
  static let folders = [
    URL(fileURLWithPath: "/System/Library/Desktop Pictures"), URL(fileURLWithPath: "/Library/Desktop Pictures"),
  ]
  private static let extensions: Set<String> = ["heic", "jpg", "jpeg", "png", "tif", "tiff"]
  /// Longest side of the copy kept beside a project.
  static let maxPixels = 3840

  struct Unreadable: Error {}

  /// Image files in `folders` and their subfolders (hidden ones skipped), sorted by name.
  static func list(in folders: [URL] = folders) -> [Wallpaper] {
    var out: [Wallpaper] = []
    for folder in folders {
      let walk = FileManager.default.enumerator(
        at: folder, includingPropertiesForKeys: [.isRegularFileKey], options: [.skipsHiddenFiles, .skipsPackageDescendants])
      while let url = walk?.nextObject() as? URL {
        guard extensions.contains(url.pathExtension.lowercased()),
          (try? url.resolvingSymlinksInPath().resourceValues(forKeys: [.isRegularFileKey]))?.isRegularFile == true
        else { continue }
        out.append(Wallpaper(url: url))
      }
    }
    return out.sorted {
      let order = $0.name.localizedStandardCompare($1.name)
      return order == .orderedSame ? $0.id < $1.id : order == .orderedAscending
    }
  }

  /// The first picture of the file, scaled down (never up) to `maxPixels`.
  static func thumbnail(of url: URL, maxPixels: Int) -> CGImage? {
    guard let source = CGImageSourceCreateWithURL(url.resolvingSymlinksInPath() as CFURL, nil) else { return nil }
    let options: [CFString: Any] = [
      kCGImageSourceCreateThumbnailFromImageAlways: true,
      kCGImageSourceCreateThumbnailWithTransform: true,
      kCGImageSourceThumbnailMaxPixelSize: maxPixels,
    ]
    return CGImageSourceCreateThumbnailAtIndex(source, 0, options as CFDictionary)
  }

  static func writeJPEG(of source: URL, to destination: URL) throws {
    guard let image = thumbnail(of: source, maxPixels: maxPixels),
      let out = CGImageDestinationCreateWithURL(destination as CFURL, "public.jpeg" as CFString, 1, nil)
    else { throw Unreadable() }
    CGImageDestinationAddImage(out, image, [kCGImageDestinationLossyCompressionQuality: 0.9] as CFDictionary)
    guard CGImageDestinationFinalize(out) else { throw Unreadable() }
  }
}
