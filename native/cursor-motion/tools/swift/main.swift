// Swift cross-check of native/cursor-motion/testdata/golden-vectors.txt against the Swift
// CursorMotion.swift. Reads the inputs (`case`) from the vector file, recomputes each `plan`
// and `sample` line with the Swift code, and fails on any difference above 1e-9 or any
// flag mismatch. It does not modify any Swift source.
//
// Build and run on a Mac (temporary output outside the home directory is recommended):
//   swiftc swift/Sources/MonioAgentCursor/CursorMotion.swift \
//          native/cursor-motion/tools/swift/main.swift -o <tmp>/cm-golden-check
//   <tmp>/cm-golden-check native/cursor-motion/testdata/golden-vectors.txt
// Exit status 0 means every vector matches. NOT YET RUN: no Swift toolchain on the Linux host.
import Foundation

let eps = 1e-9

func fail(_ message: String) -> Never {
    FileHandle.standardError.write((message + "\n").data(using: .utf8)!)
    exit(2)
}

guard CommandLine.arguments.count == 2 else {
    fail("usage: cm-golden-check <golden-vectors.txt>")
}
guard let text = try? String(contentsOfFile: CommandLine.arguments[1], encoding: .utf8) else {
    fail("cannot read \(CommandLine.arguments[1])")
}

func number(_ s: String) -> Double {
    guard let v = Double(s) else { fail("bad number \(s)") }
    return v
}

func style(_ s: String) -> MotionStyle {
    switch s {
    case "arc": return .arc
    case "springSettle": return .springSettle
    case "straight": return .straight
    default: fail("unknown style \(s)")
    }
}

struct Spec {
    let from: Pt
    let to: Pt
    let params: MotionParams
}

var specs: [String: Spec] = [:]
var checks = 0
var failures = 0

func close(_ what: String, _ got: Double, _ want: Double) {
    checks += 1
    if !(abs(got - want) <= eps) {
        failures += 1
        print("FAIL \(what): got \(got) expected \(want)")
    }
}

func flag(_ what: String, _ got: Bool, _ want: String) {
    checks += 1
    if got != (want == "1") {
        failures += 1
        print("FAIL \(what): got \(got) expected \(want)")
    }
}

for rawLine in text.split(separator: "\n", omittingEmptySubsequences: true) {
    let line = rawLine.trimmingCharacters(in: .whitespaces)
    if line.isEmpty || line.hasPrefix("#") { continue }
    let f = line.split(separator: " ").map(String.init)
    switch f[0] {
    case "case":
        guard f.count == 12 else { fail("case line needs 11 fields: \(line)") }
        var p = MotionParams()
        p.style = style(f[2])
        p.arcSize = number(f[7])
        p.fixedMs = f[8] == "none" ? nil : number(f[8])
        p.targetWidth = number(f[9])
        p.minMs = number(f[10])
        p.maxMs = number(f[11])
        specs[f[1]] = Spec(from: Pt(number(f[3]), number(f[4])),
                           to: Pt(number(f[5]), number(f[6])),
                           params: p)
    case "plan":
        guard f.count == 5, let s = specs[f[1]] else { fail("bad plan line: \(line)") }
        let tr = MotionPlanner.plan(from: s.from, to: s.to, params: s.params)
        close("\(f[1]) travel", tr.travelSeconds, number(f[2]))
        close("\(f[1]) settle", tr.settleSeconds, number(f[3]))
        close("\(f[1]) total", tr.totalSeconds, number(f[4]))
    case "sample":
        guard f.count == 9, let s = specs[f[1]] else { fail("bad sample line: \(line)") }
        let tr = MotionPlanner.plan(from: s.from, to: s.to, params: s.params)
        let smp = tr.sample(at: number(f[2]))
        let what = "\(f[1]) t=\(f[2])"
        close("\(what) x", smp.pos.x, number(f[3]))
        close("\(what) y", smp.pos.y, number(f[4]))
        close("\(what) heading", smp.heading, number(f[5]))
        close("\(what) speed", smp.speed, number(f[6]))
        flag("\(what) arrived", smp.arrived, f[7])
        flag("\(what) finished", smp.finished, f[8])
    default:
        fail("unknown vector keyword \(f[0])")
    }
}

print("checks \(checks) failures \(failures)")
exit(failures == 0 ? 0 : 1)
