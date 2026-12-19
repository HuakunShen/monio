// monio-scroll-helper core (G17): NDJSON router, vertical overlap matching/stitching,
// sticky-chrome detection, and PNG encoding with inline maxBytes ceiling handling.
import CoreGraphics
import Foundation
import ImageIO
import UniformTypeIdentifiers

struct HelperError: Error, Equatable {
  let code: String
  let msg: String
  var reason: String? = nil
}

enum ScrollDirection: String, Equatable {
  case down
  case up
}

struct ScrollCaptureRequest: Equatable {
  let windowId: UInt32
  let direction: ScrollDirection
  let stepPx: Int
  let maxSteps: Int
  let maxHeightPx: Int
  let maxBytes: Int
  let stopOnDuplicate: Int
}

struct RGBAImage: Equatable {
  let width: Int
  let height: Int
  /// Tightly-packed 8-bit RGBA (`width * height * 4` bytes, top-left origin).
  let data: Data
}

struct ScrollCaptureOutput: Equatable {
  let width: Int
  let height: Int
  let stepsTaken: Int
  let overlapsPx: [Int]
  let stopReason: String
  let pngData: Data
}

protocol WindowScrollBackend: AnyObject {
  func canCaptureAndScroll() -> (screen: Bool, input: Bool)
  func captureWindow(windowId: UInt32) throws -> RGBAImage
  func scrollWindow(windowId: UInt32, deltaY: Int) throws
}

enum ScrollLimits {
  static let defaultStepPx = 120
  static let defaultMaxSteps = 20
  static let maxStepsCeiling = 50
  static let maxHeightPxCeiling = 32_768
  static let defaultMaxBytes = 192 * 1024
  static let maxBytesCeiling = 16 * 1024 * 1024
  static let defaultStopOnDuplicate = 2
}

private struct ScrollSuccessResponse: Codable {
  let id: Int64
  let width: Int
  let height: Int
  let stepsTaken: Int
  let overlapsPx: [Int]
  let stopReason: String
  let format: String
  let dataB64: String
  let byteLen: Int
}

private struct ScrollErrorResponse: Codable {
  let id: Int64?
  let error: String
  let reason: String?
  let msg: String
}

enum ScrollStitcher {
  static func captureAndStitch(
    req: ScrollCaptureRequest,
    backend: WindowScrollBackend
  ) throws -> ScrollCaptureOutput {
    let perms = backend.canCaptureAndScroll()
    guard perms.screen else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Screen Recording is not granted; monio never prompts",
        reason: "screenRecordingNotGranted"
      )
    }
    guard perms.input else {
      throw HelperError(
        code: "consentNeeded",
        msg: "Accessibility is not granted; monio never prompts",
        reason: "accessibilityNotGranted"
      )
    }

    let first = try backend.captureWindow(windowId: req.windowId)
    guard first.width > 0, first.height > 0,
      first.data.count == first.width * first.height * 4
    else {
      throw HelperError(code: "internal", msg: "captured frame dimensions are invalid")
    }
    if first.height > req.maxHeightPx {
      throw HelperError(
        code: "resourceLimit",
        msg: "initial viewport height (\(first.height)) exceeds maxHeightPx (\(req.maxHeightPx))",
        reason: "limitAboveCeiling"
      )
    }

    let w = first.width
    let h = first.height
    let rowBytes = w * 4
    let xMargin = h >= 32 && w >= 64 ? min(16, max(4, w / 40)) : 0
    let xEnd = max(xMargin + 1, w - xMargin)

    var capturedFrames: [RGBAImage] = [first]
    var bodies: [Data] = []
    var bodyHeight = h
    var topInset = 0
    var bottomInset = 0
    var compareXStart = xMargin
    var insetsResolved = false
    var overlapsPx: [Int] = []
    var stepsTaken = 0
    var duplicates = 0
    var stopReason = "maxSteps"

    while stepsTaken < req.maxSteps {
      let deltaY = req.direction == .down ? req.stepPx : -req.stepPx
      try backend.scrollWindow(windowId: req.windowId, deltaY: deltaY)
      let next = try backend.captureWindow(windowId: req.windowId)
      guard next.width == w, next.height == h, next.data.count == first.data.count else {
        stopReason = "resized"
        break
      }

      if !insetsResolved {
        if imagesApproximatelyEqual(
          capturedFrames[0].data, next.data, width: w, yStart: 0, yEnd: h, xStart: xMargin, xEnd: xEnd
        ) {
          stepsTaken += 1
          duplicates += 1
          if duplicates >= req.stopOnDuplicate {
            stopReason = "duplicate"
            break
          }
          continue
        }
        let coarseXStart = detectScrollingXStart(
          first: capturedFrames[0].data,
          second: next.data,
          width: w,
          yStart: h / 8,
          yEnd: max(h / 8 + 1, (h * 7) / 8),
          xMargin: xMargin,
          xEnd: xEnd
        )
        (topInset, bottomInset) = detectStaticChrome(
          first: capturedFrames[0].data,
          second: next.data,
          width: w,
          height: h,
          xStart: coarseXStart,
          xEnd: xEnd
        )
        bodyHeight = h - topInset - bottomInset
        if bodyHeight < 16 {
          topInset = 0
          bottomInset = 0
          bodyHeight = h
        }
        let refinedXStart = detectScrollingXStart(
          first: capturedFrames[0].data,
          second: next.data,
          width: w,
          yStart: topInset,
          yEnd: h - bottomInset,
          xMargin: xMargin,
          xEnd: xEnd
        )
        if refinedXStart < xEnd - 32 {
          compareXStart = max(xMargin, refinedXStart)
        }
        bodies.append(sliceRows(capturedFrames[0].data, rowBytes: rowBytes, yStart: topInset, count: bodyHeight))
        insetsResolved = true
      }

      let nextBody = sliceRows(next.data, rowBytes: rowBytes, yStart: topInset, count: bodyHeight)
      let prevBody = bodies[bodies.count - 1]
      if imagesApproximatelyEqual(
        prevBody, nextBody, width: w, yStart: 0, yEnd: bodyHeight, xStart: compareXStart, xEnd: xEnd
      ) {
        stepsTaken += 1
        duplicates += 1
        if duplicates >= req.stopOnDuplicate {
          stopReason = "duplicate"
          break
        }
        continue
      }

      duplicates = 0
      stepsTaken += 1
      let minOverlap = min(max(8, bodyHeight / 12), max(1, bodyHeight - 1))
      let maxOverlap = max(minOverlap, bodyHeight - 4)
      let overlap: Int
      if req.direction == .down {
        overlap = findVerticalOverlap(
          top: prevBody, bottom: nextBody, width: w, minOverlap: minOverlap, maxOverlap: maxOverlap,
          xStart: compareXStart, xEnd: xEnd
        ) ?? 0
      } else {
        overlap = findVerticalOverlap(
          top: nextBody, bottom: prevBody, width: w, minOverlap: minOverlap, maxOverlap: maxOverlap,
          xStart: compareXStart, xEnd: xEnd
        ) ?? 0
      }

      let addRows = bodyHeight - overlap
      let projected = projectedTotalHeight(
        bodiesCount: bodies.count + 1,
        bodyHeight: bodyHeight,
        topInset: topInset,
        bottomInset: bottomInset,
        overlaps: overlapsPx + [overlap]
      )
      if projected > req.maxHeightPx {
        stopReason = "maxHeight"
        break
      }

      overlapsPx.append(overlap)
      capturedFrames.append(next)
      bodies.append(nextBody)
      if addRows == 0 {
        duplicates += 1
        if duplicates >= req.stopOnDuplicate {
          stopReason = "duplicate"
          break
        }
      }
    }

    let (stitchedW, stitchedH, stitchedRGBA): (Int, Int, Data)
    if bodies.isEmpty {
      stitchedW = w
      stitchedH = h
      stitchedRGBA = capturedFrames[0].data
    } else {
      var out = Data()
      var totalH = 0
      if topInset > 0 {
        let topSource = req.direction == .down ? capturedFrames[0].data : capturedFrames[capturedFrames.count - 1].data
        out.append(sliceRows(topSource, rowBytes: rowBytes, yStart: 0, count: topInset))
        totalH += topInset
      }
      if req.direction == .down {
        out.append(bodies[0])
        totalH += bodyHeight
        for i in 1..<bodies.count {
          let ov = overlapsPx[i - 1]
          let keep = bodyHeight - ov
          if keep > 0 {
            out.append(sliceRows(bodies[i], rowBytes: rowBytes, yStart: ov, count: keep))
            totalH += keep
          }
        }
      } else {
        out.append(bodies[bodies.count - 1])
        totalH += bodyHeight
        for idx in stride(from: bodies.count - 2, through: 0, by: -1) {
          let ov = overlapsPx[idx]
          let keep = bodyHeight - ov
          if keep > 0 {
            out.append(sliceRows(bodies[idx], rowBytes: rowBytes, yStart: bodyHeight - keep, count: keep))
            totalH += keep
          }
        }
      }
      if bottomInset > 0 {
        let botSource = req.direction == .down ? capturedFrames[capturedFrames.count - 1].data : capturedFrames[0].data
        out.append(sliceRows(botSource, rowBytes: rowBytes, yStart: h - bottomInset, count: bottomInset))
        totalH += bottomInset
      }
      stitchedW = w
      stitchedH = totalH
      stitchedRGBA = out
    }

    let (finalW, finalH, png) = try encodePNGFittingBudget(
      rgba: stitchedRGBA,
      width: stitchedW,
      height: stitchedH,
      maxBytes: req.maxBytes
    )

    return ScrollCaptureOutput(
      width: finalW,
      height: finalH,
      stepsTaken: stepsTaken,
      overlapsPx: overlapsPx,
      stopReason: stopReason,
      pngData: png
    )
  }

  private static func projectedTotalHeight(
    bodiesCount: Int,
    bodyHeight: Int,
    topInset: Int,
    bottomInset: Int,
    overlaps: [Int]
  ) -> Int {
    guard bodiesCount > 0 else { return topInset + bottomInset }
    var total = topInset + bottomInset + bodyHeight
    for ov in overlaps {
      total += max(0, bodyHeight - ov)
    }
    return total
  }

  private static func sliceRows(_ rgba: Data, rowBytes: Int, yStart: Int, count: Int) -> Data {
    guard count > 0 else { return Data() }
    let start = yStart * rowBytes
    let end = start + count * rowBytes
    return rgba.subdata(in: start..<end)
  }

  private static func detectStaticChrome(
    first: Data,
    second: Data,
    width: Int,
    height: Int,
    xStart: Int,
    xEnd: Int
  ) -> (top: Int, bottom: Int) {
    let topCap = min(height / 3, 300)
    var top = 0
    while top < topCap {
      if rowMeanDiff(first, yA: top, second, yB: top, width: width, xStart: xStart, xEnd: xEnd) > 2.0 {
        break
      }
      top += 1
    }

    let botCap = min((height - top) / 4, 160)
    var bottom = 0
    while bottom < botCap {
      let row = height - 1 - bottom
      if rowMeanDiff(first, yA: row, second, yB: row, width: width, xStart: xStart, xEnd: xEnd) > 2.0 {
        break
      }
      bottom += 1
    }
    return (top, bottom)
  }

  /// Finds the horizontal start of the actively scrolling pane, skipping a static left sidebar
  /// even when small status pills or badges inside the sidebar shimmer slightly.
  private static func detectScrollingXStart(
    first: Data,
    second: Data,
    width: Int,
    yStart: Int,
    yEnd: Int,
    xMargin: Int,
    xEnd: Int
  ) -> Int {
    guard yEnd > yStart + 8, xEnd - xMargin > 48 else { return xMargin }
    let xCap = min(xEnd - 32, (width * 45) / 100)
    let span = xEnd - xMargin
    let bucketCount = min(64, max(8, span / 4))
    let bw = max(1, span / bucketCount)
    let rowBytes = width * 4
    let rowStride = max(1, (yEnd - yStart) / 32)

    let bucketChanged: [Bool] = first.withUnsafeBytes { ar in
      second.withUnsafeBytes { br in
        guard let ap = ar.bindMemory(to: UInt8.self).baseAddress,
          let bp = br.bindMemory(to: UInt8.self).baseAddress
        else { return [] }
        var flags: [Bool] = []
        flags.reserveCapacity(bucketCount)
        for b in 0..<bucketCount {
          let bx0 = xMargin + b * bw
          let bx1 = b == bucketCount - 1 ? xEnd : min(xEnd, bx0 + bw)
          let xStep = max(1, (bx1 - bx0) / 4)
          var diff = 0
          var count = 0
          var y = yStart + rowStride
          while y < yEnd - rowStride {
            var x = bx0
            while x < bx1 {
              let off = y * rowBytes + x * 4
              diff += abs(Int(ap[off]) - Int(bp[off]))
              diff += abs(Int(ap[off + 1]) - Int(bp[off + 1]))
              diff += abs(Int(ap[off + 2]) - Int(bp[off + 2]))
              count += 3
              x += xStep
            }
            y += rowStride
          }
          flags.append(Double(diff) / Double(max(1, count)) > 3.5)
        }
        return flags
      }
    }
    guard bucketChanged.count == bucketCount else { return xMargin }

    let minSidebarWidth = max(24, width / 12)
    var bestSplitX = xMargin
    for splitB in 1..<bucketCount {
      let splitX = xMargin + splitB * bw
      if splitX > xCap { break }
      guard splitX - xMargin >= minSidebarWidth else { continue }
      // Require the end of the static zone to actually be static so we don't absorb scrolling content.
      guard !bucketChanged[splitB - 1] else { continue }
      if splitB >= 2 && bucketChanged[splitB - 2] { continue }

      let leftStatic = bucketChanged[0..<splitB].filter { !$0 }.count
      let leftStaticRatio = Double(leftStatic) / Double(splitB)
      guard leftStaticRatio >= 0.78 else { continue }

      let rightChanged = bucketChanged[splitB..<bucketCount].filter { $0 }.count
      if rightChanged >= min(3, max(1, bucketCount - splitB)) {
        bestSplitX = splitX
      }
    }
    return bestSplitX
  }

  private static func imagesApproximatelyEqual(
    _ a: Data,
    _ b: Data,
    width: Int,
    yStart: Int,
    yEnd: Int,
    xStart: Int,
    xEnd: Int
  ) -> Bool {
    guard yEnd > yStart else { return true }
    let step = max(1, (yEnd - yStart) / 64)
    var y = yStart
    while y < yEnd {
      if rowMeanDiff(a, yA: y, b, yB: y, width: width, xStart: xStart, xEnd: xEnd) > 2.5 {
        return false
      }
      y += step
    }
    return true
  }

  static func findVerticalOverlap(
    top: Data,
    bottom: Data,
    width: Int,
    minOverlap: Int,
    maxOverlap: Int,
    xStart: Int = 0,
    xEnd: Int? = nil
  ) -> Int? {
    let rowBytes = width * 4
    guard rowBytes > 0, top.count % rowBytes == 0, bottom.count % rowBytes == 0 else { return nil }
    let hTop = top.count / rowBytes
    let hBot = bottom.count / rowBytes
    let upper = min(maxOverlap, min(hTop, hBot))
    let lower = max(1, minOverlap)
    guard lower <= upper else { return nil }
    let x1 = xEnd ?? width

    let kStart = hTop - upper
    _ = kStart

    return top.withUnsafeBytes { topRaw -> Int? in
      bottom.withUnsafeBytes { botRaw -> Int? in
        guard let tp = topRaw.bindMemory(to: UInt8.self).baseAddress,
          let bp = botRaw.bindMemory(to: UInt8.self).baseAddress
        else { return nil }
        // Pass 1: exact raw RGB match (highest precision for opaque content).
        for k in stride(from: upper, through: lower, by: -1) {
          let topRowStart = hTop - k
          if bandMatches(
            tp: tp, bp: bp, width: width,
            topRowStart: topRowStart, height: k,
            xStart: xStart, xEnd: x1
          ) {
            return k
          }
        }
        // Pass 2: illumination/vibrancy-invariant horizontal contrast match for translucent glass
        // over ambient gradients (e.g. Liquid Glass / frosted materials over blurred blooms).
        return findTranslucentOverlap(
          tp: tp, bp: bp, width: width,
          hTop: hTop, lower: lower, upper: upper,
          xStart: xStart, xEnd: x1
        )
      }
    }
  }

  private static func bandMatches(
    tp: UnsafePointer<UInt8>,
    bp: UnsafePointer<UInt8>,
    width: Int,
    topRowStart: Int,
    height: Int,
    xStart: Int,
    xEnd: Int
  ) -> Bool {
    let rowBytes = width * 4
    let sampleCols = max(1, (xEnd - xStart) / 32)
    // Skip top/bottom few rows inside the candidate band so translucent window headers/footers do not mask overlap.
    let edgeSkip = height >= 48 ? min(12, height / 10) : 0
    let rStart = edgeSkip
    let rEnd = max(rStart + 1, height - edgeSkip)
    let rowStride = max(1, (rEnd - rStart) / 24)
    let xStep = max(1, (xEnd - xStart) / max(1, sampleCols))

    // Coarse check across sampled rows/columns first for speed.
    var r = rStart
    while r < rEnd {
      let tOff = (topRowStart + r) * rowBytes
      let bOff = r * rowBytes
      var diffSum = 0
      var count = 0
      var x = xStart
      while x < xEnd {
        let p = x * 4
        diffSum += abs(Int(tp[tOff + p]) - Int(bp[bOff + p]))
        diffSum += abs(Int(tp[tOff + p + 1]) - Int(bp[bOff + p + 1]))
        diffSum += abs(Int(tp[tOff + p + 2]) - Int(bp[bOff + p + 2]))
        count += 3
        x += xStep
      }
      if Double(diffSum) / Double(max(1, count)) > 7.5 {
        return false
      }
      r += rowStride
    }

    // Confirm interior rows in the overlap band with mean pixel channel diff <= 6.5.
    let confirmXStep = max(1, (xEnd - xStart) / 64)
    for row in rStart..<rEnd {
      let tOff = (topRowStart + row) * rowBytes
      let bOff = row * rowBytes
      var diffSum = 0
      var count = 0
      for x in stride(from: xStart, to: xEnd, by: confirmXStep) {
        let p = x * 4
        diffSum += abs(Int(tp[tOff + p]) - Int(bp[bOff + p]))
        diffSum += abs(Int(tp[tOff + p + 1]) - Int(bp[bOff + p + 1]))
        diffSum += abs(Int(tp[tOff + p + 2]) - Int(bp[bOff + p + 2]))
        count += 3
      }
      if Double(diffSum) / Double(max(1, count)) > 6.5 {
        return false
      }
    }
    return true
  }

  /// Coarse-to-fine illumination-invariant overlap search selecting the sharp global minimum edge error.
  private static func findTranslucentOverlap(
    tp: UnsafePointer<UInt8>,
    bp: UnsafePointer<UInt8>,
    width: Int,
    hTop: Int,
    lower: Int,
    upper: Int,
    xStart: Int,
    xEnd: Int
  ) -> Int? {
    guard xEnd - xStart > 16 else { return nil }
    let coarseStep = (upper - lower) > 200 ? 4 : 1
    var candidates: [(k: Int, score: Double)] = []

    for k in stride(from: upper, through: lower, by: -coarseStep) {
      if let score = translucentBandScore(
        tp: tp, bp: bp, width: width,
        topRowStart: hTop - k, height: k,
        xStart: xStart, xEnd: xEnd,
        sampledOnly: true
      ) {
        candidates.append((k, score))
      }
    }
    guard !candidates.isEmpty else { return nil }

    // Refine top 8 coarse minima to exact 1px resolution using full interior rows.
    let seeds = candidates.sorted { a, b in
      if abs(a.score - b.score) > 0.25 { return a.score < b.score }
      return a.k > b.k
    }.prefix(8)

    var bestK: Int?
    var bestScore = Double.infinity
    var visited = Set<Int>()
    for seed in seeds {
      let lo = max(lower, seed.k - coarseStep)
      let hi = min(upper, seed.k + coarseStep)
      for k in stride(from: hi, through: lo, by: -1) where visited.insert(k).inserted {
        guard let score = translucentBandScore(
          tp: tp, bp: bp, width: width,
          topRowStart: hTop - k, height: k,
          xStart: xStart, xEnd: xEnd,
          sampledOnly: false
        ) else { continue }
        if score < bestScore - 0.05 || (abs(score - bestScore) <= 0.05 && k > (bestK ?? 0)) {
          bestScore = score
          bestK = k
        }
      }
    }
    return bestK
  }

  private static func translucentBandScore(
    tp: UnsafePointer<UInt8>,
    bp: UnsafePointer<UInt8>,
    width: Int,
    topRowStart: Int,
    height: Int,
    xStart: Int,
    xEnd: Int,
    sampledOnly: Bool
  ) -> Double? {
    let rowBytes = width * 4
    let edgeSkip = height >= 200 ? min(44, height / 10) : (height >= 48 ? min(16, height / 8) : 0)
    let rStart = edgeSkip
    let rEnd = max(rStart + 1, height - edgeSkip)
    let totalRows = rEnd - rStart
    guard totalRows >= 4 else { return nil }

    let rowStride = sampledOnly ? max(1, totalRows / 32) : 1
    let xStep = max(1, (xEnd - xStart) / 64)
    let dx = min(8, max(2, xStep))
    let xLimit = xEnd - dx
    guard xLimit > xStart else { return nil }

    var checked = 0
    var matching = 0
    var rawSum = 0.0
    var edgeSum = 0.0
    var row = rStart
    while row < rEnd {
      let tOff = (topRowStart + row) * rowBytes
      let bOff = row * rowBytes
      var rDiff = 0
      var eDiff = 0
      var cnt = 0
      var x = xStart
      while x < xLimit {
        let p0 = x * 4
        let p1 = (x + dx) * 4
        let tr0 = Int(tp[tOff + p0]), tg0 = Int(tp[tOff + p0 + 1]), tb0 = Int(tp[tOff + p0 + 2])
        let br0 = Int(bp[bOff + p0]), bg0 = Int(bp[bOff + p0 + 1]), bb0 = Int(bp[bOff + p0 + 2])
        rDiff += abs(tr0 - br0) + abs(tg0 - bg0) + abs(tb0 - bb0)
        eDiff += abs((tr0 - Int(tp[tOff + p1])) - (br0 - Int(bp[bOff + p1])))
        eDiff += abs((tg0 - Int(tp[tOff + p1 + 1])) - (bg0 - Int(bp[bOff + p1 + 1])))
        eDiff += abs((tb0 - Int(tp[tOff + p1 + 2])) - (bb0 - Int(bp[bOff + p1 + 2])))
        cnt += 3
        x += xStep
      }
      let rawMean = Double(rDiff) / Double(max(1, cnt))
      let edgeMean = Double(eDiff) / Double(max(1, cnt))
      if rawMean > 42.0 {
        // Early reject when sampled brightness differs beyond even strong glass blooms.
        if sampledOnly && checked > 2 && Double(checked - matching) > Double(totalRows / rowStride) * 0.15 {
          return nil
        }
      }
      checked += 1
      rawSum += rawMean
      edgeSum += edgeMean
      if (rawMean <= 32.0 && edgeMean <= 9.0) || rawMean <= 11.0 {
        matching += 1
      }
      row += rowStride
    }

    guard checked > 0 else { return nil }
    let matchRatio = Double(matching) / Double(checked)
    let avgEdge = edgeSum / Double(checked)
    let avgRaw = rawSum / Double(checked)
    guard matchRatio >= 0.80, avgRaw <= 12.0 || (avgEdge <= 8.5 && avgRaw <= 32.0) else { return nil }
    let edgeBlend = avgEdge * 0.65 + avgRaw * 0.35
    return avgRaw <= 12.0 ? min(avgRaw * 0.75, edgeBlend) : edgeBlend
  }

  private static func rowMeanDiff(
    _ a: Data, yA: Int,
    _ b: Data, yB: Int,
    width: Int,
    xStart: Int,
    xEnd: Int
  ) -> Double {
    let rowBytes = width * 4
    let aBase = yA * rowBytes
    let bBase = yB * rowBytes
    return a.withUnsafeBytes { ar in
      b.withUnsafeBytes { br in
        guard let ap = ar.bindMemory(to: UInt8.self).baseAddress,
          let bp = br.bindMemory(to: UInt8.self).baseAddress
        else { return 255.0 }
        var diff = 0
        var count = 0
        for x in xStart..<xEnd {
          let p = x * 4
          diff += abs(Int(ap[aBase + p]) - Int(bp[bBase + p]))
          diff += abs(Int(ap[aBase + p + 1]) - Int(bp[bBase + p + 1]))
          diff += abs(Int(ap[aBase + p + 2]) - Int(bp[bBase + p + 2]))
          count += 3
        }
        return Double(diff) / Double(max(1, count))
      }
    }
  }

  private static func makeCGImage(rgba: Data, width: Int, height: Int) -> CGImage? {
    let cs = CGColorSpaceCreateDeviceRGB()
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
    guard let provider = CGDataProvider(data: rgba as CFData) else { return nil }
    return CGImage(
      width: width,
      height: height,
      bitsPerComponent: 8,
      bitsPerPixel: 32,
      bytesPerRow: width * 4,
      space: cs,
      bitmapInfo: info,
      provider: provider,
      decode: nil,
      shouldInterpolate: true,
      intent: .defaultIntent
    )
  }

  private static func encodePNG(_ image: CGImage) -> Data? {
    let out = NSMutableData()
    guard let dest = CGImageDestinationCreateWithData(out, UTType.png.identifier as CFString, 1, nil) else {
      return nil
    }
    CGImageDestinationAddImage(dest, image, nil)
    guard CGImageDestinationFinalize(dest) else { return nil }
    return out as Data
  }

  private static func scaledCGImage(_ image: CGImage, width: Int, height: Int) -> CGImage? {
    let cs = CGColorSpaceCreateDeviceRGB()
    let info = CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)
    guard let ctx = CGContext(
      data: nil,
      width: width,
      height: height,
      bitsPerComponent: 8,
      bytesPerRow: width * 4,
      space: cs,
      bitmapInfo: info.rawValue
    ) else {
      return nil
    }
    ctx.interpolationQuality = .medium
    ctx.draw(image, in: CGRect(x: 0, y: 0, width: width, height: height))
    return ctx.makeImage()
  }

  private static func encodePNGFittingBudget(
    rgba: Data,
    width: Int,
    height: Int,
    maxBytes: Int
  ) throws -> (Int, Int, Data) {
    guard let cg = makeCGImage(rgba: rgba, width: width, height: height), let png = encodePNG(cg) else {
      throw HelperError(code: "internal", msg: "failed to encode PNG")
    }
    if png.count <= maxBytes {
      return (width, height, png)
    }

    if maxBytes >= 4096 && width > 240 {
      for scale in [0.85, 0.70, 0.55, 0.45, 0.35, 0.28] {
        let sw = max(160, Int((Double(width) * scale).rounded()))
        let sh = max(160, Int((Double(height) * scale).rounded()))
        if let scaled = scaledCGImage(cg, width: sw, height: sh), let encoded = encodePNG(scaled),
          encoded.count <= maxBytes
        {
          return (sw, sh, encoded)
        }
      }
    }

    throw HelperError(
      code: "resourceLimit",
      msg: "captured PNG (\(png.count) bytes) exceeds maxBytes (\(maxBytes))",
      reason: "maxBytesExceeded"
    )
  }
}

final class ScrollRouter {
  private let backend: WindowScrollBackend
  private let send: (Data) -> Void
  private let jsonEncoder: JSONEncoder

  init(backend: WindowScrollBackend, send: @escaping (Data) -> Void = { _ in }) {
    self.backend = backend
    self.send = send
    let je = JSONEncoder()
    je.outputFormatting = [.sortedKeys, .withoutEscapingSlashes]
    self.jsonEncoder = je
  }

  func lineTooLong() {
    emit(encodeError(id: nil, code: "badRequest", reason: "lineTooLong", msg: "line too long"))
  }

  func handle(line: Data) {
    emit(route(line: line))
  }

  func route(line: Data) -> Data {
    guard let obj = (try? JSONSerialization.jsonObject(with: line)) as? [String: Any] else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "not a JSON object")
    }
    guard let id = parseInt64(obj["id"]), id >= 0 else {
      return encodeError(id: nil, code: "badRequest", reason: "badParams", msg: "missing or invalid id")
    }
    guard let cmd = obj["cmd"] as? String else {
      return encodeError(id: id, code: "badRequest", reason: "badParams", msg: "missing cmd")
    }

    do {
      switch cmd {
      case "capture":
        let req = try parseRequest(obj)
        let out = try ScrollStitcher.captureAndStitch(req: req, backend: backend)
        return encode(
          ScrollSuccessResponse(
            id: id,
            width: out.width,
            height: out.height,
            stepsTaken: out.stepsTaken,
            overlapsPx: out.overlapsPx,
            stopReason: out.stopReason,
            format: "png",
            dataB64: out.pngData.base64EncodedString(),
            byteLen: out.pngData.count
          )
        )
      default:
        throw HelperError(code: "unsupported", msg: "unknown command")
      }
    } catch let e as HelperError {
      return encodeError(id: id, code: e.code, reason: e.reason, msg: e.msg)
    } catch {
      return encodeError(id: id, code: "internal", reason: nil, msg: "\(error)")
    }
  }

  private func parseRequest(_ obj: [String: Any]) throws -> ScrollCaptureRequest {
    let winStr = (obj["window"] as? String) ?? (obj["target"] as? String)
    guard let winStr, let wid = UInt32(winStr), wid > 0 else {
      throw HelperError(code: "badRequest", msg: "missing valid window id", reason: "badParams")
    }
    let direction: ScrollDirection
    if let rawDir = obj["direction"] {
      guard let s = rawDir as? String, let parsed = ScrollDirection(rawValue: s) else {
        throw HelperError(code: "badRequest", msg: "`direction` must be `down` or `up`", reason: "badParams")
      }
      direction = parsed
    } else {
      direction = .down
    }

    let stepPx = try parsePositiveInt(obj["stepPx"], default: ScrollLimits.defaultStepPx, ceiling: ScrollLimits.maxHeightPxCeiling, key: "stepPx")
    let maxSteps = try parsePositiveInt(obj["maxSteps"], default: ScrollLimits.defaultMaxSteps, ceiling: ScrollLimits.maxStepsCeiling, key: "maxSteps")
    let maxHeightPx = try parsePositiveInt(obj["maxHeightPx"], default: ScrollLimits.maxHeightPxCeiling, ceiling: ScrollLimits.maxHeightPxCeiling, key: "maxHeightPx")
    let maxBytes = try parsePositiveInt(obj["maxBytes"], default: ScrollLimits.defaultMaxBytes, ceiling: ScrollLimits.maxBytesCeiling, key: "maxBytes")
    let stopOnDuplicate = try parsePositiveInt(obj["stopOnDuplicate"], default: ScrollLimits.defaultStopOnDuplicate, ceiling: 100, key: "stopOnDuplicate")

    return ScrollCaptureRequest(
      windowId: wid,
      direction: direction,
      stepPx: stepPx,
      maxSteps: maxSteps,
      maxHeightPx: maxHeightPx,
      maxBytes: maxBytes,
      stopOnDuplicate: stopOnDuplicate
    )
  }

  private func parsePositiveInt(_ raw: Any?, default fallback: Int, ceiling: Int, key: String) throws -> Int {
    guard let raw, !(raw is NSNull) else { return fallback }
    guard let n = parseInt64(raw), n >= 1, n <= Int64(ceiling) else {
      throw HelperError(
        code: "badRequest",
        msg: "`\(key)` must be an integer in 1...\(ceiling)",
        reason: "badParams"
      )
    }
    return Int(n)
  }

  private func parseInt64(_ raw: Any?) -> Int64? {
    guard let num = raw as? NSNumber else { return nil }
    if CFGetTypeID(num) == CFBooleanGetTypeID() { return nil }
    let d = num.doubleValue
    guard d.isFinite, d.rounded() == d, d >= Double(Int64.min), d <= Double(Int64.max) else { return nil }
    return num.int64Value
  }

  private func encode<T: Encodable>(_ value: T) -> Data {
    (try? jsonEncoder.encode(value)) ?? Data("{\"error\":\"internal\",\"msg\":\"json encode failed\"}".utf8)
  }

  private func encodeError(id: Int64?, code: String, reason: String?, msg: String) -> Data {
    encode(ScrollErrorResponse(id: id, error: code, reason: reason, msg: msg))
  }

  private func emit(_ payload: Data) {
    var line = payload
    line.append(0x0A)
    send(line)
  }
}

struct LineSplitter {
  enum Item: Equatable { case line(Data), tooLong }
  let maxLine: Int
  private var buf = Data()
  private var skipping = false

  init(maxLine: Int = 64 * 1024) {
    self.maxLine = maxLine
  }

  mutating func feed(_ d: Data) -> [Item] {
    var out: [Item] = []
    for b in d {
      if b == 0x0A {
        if skipping {
          skipping = false
        } else {
          if buf.last == 0x0D { buf.removeLast() }
          if !buf.isEmpty { out.append(.line(buf)) }
        }
        buf.removeAll(keepingCapacity: true)
      } else if !skipping {
        buf.append(b)
        if buf.count > maxLine {
          out.append(.tooLong)
          buf.removeAll(keepingCapacity: true)
          skipping = true
        }
      }
    }
    return out
  }
}
