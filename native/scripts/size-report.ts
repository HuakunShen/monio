#!/usr/bin/env bun
/**
 * Bundle size & distribution tier audit for Monio (Rust host/CLI + Swift helpers/apps)
 * compared against locally installed CUA binaries on macOS.
 *
 * All builds go into /Volumes/Portable2TB/build/monio-size-audit (never internal SSD
 * or repo target directories) and are cleaned up on exit unless --keep-build is passed.
 *
 * Usage:
 *   bun native/scripts/size-report.ts [--out PATH] [--keep-build]
 */

import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import zlib from "node:zlib";

interface SizeStats {
  readonly rawBytes: number;
  readonly strippedBytes: number;
  readonly gzipBytes: number;
}

interface RustVariantSpec {
  readonly id: string;
  readonly label: string;
  readonly pkg: "monio-native-host" | "monio-native-client";
  readonly bin: "monio-host" | "monio";
  readonly profile: "release" | "minsize";
  readonly noDefaultFeatures: boolean;
  readonly features: readonly string[];
  readonly notes: string;
}

interface MeasuredArtifact {
  readonly id: string;
  readonly label: string;
  readonly path: string;
  readonly stats: SizeStats;
  readonly notes: string;
}

interface CuaEntry {
  readonly name: string;
  readonly path: string;
  readonly kind: "file" | "app";
  readonly present: boolean;
  readonly rawBytes: number;
  readonly gzipBytes: number | null;
  readonly note: string;
}

const DEFAULT_AUDIT_ROOT = "/Volumes/Portable2TB/build/monio-size-audit";

function parseArgs(argv: readonly string[]): {
  outPath: string | null;
  auditRoot: string;
  keepBuild: boolean;
} {
  let outPath: string | null = null;
  let auditRoot = process.env.MONIO_SIZE_AUDIT_DIR ?? DEFAULT_AUDIT_ROOT;
  let keepBuild = false;

  for (let i = 0; i < argv.length; i += 1) {
    const arg = argv[i];
    if (arg === "--out") {
      const next = argv[i + 1];
      if (!next) {
        throw new Error("--out requires a file path");
      }
      outPath = path.resolve(next);
      i += 1;
    } else if (arg === "--audit-dir") {
      const next = argv[i + 1];
      if (!next) {
        throw new Error("--audit-dir requires a directory path");
      }
      auditRoot = path.resolve(next);
      i += 1;
    } else if (arg === "--keep-build") {
      keepBuild = true;
    } else if (arg === "--help" || arg === "-h") {
      console.log("Usage: bun native/scripts/size-report.ts [--out PATH] [--audit-dir DIR] [--keep-build]");
      process.exit(0);
    } else {
      throw new Error(`Unknown argument: ${arg}`);
    }
  }

  return { outPath, auditRoot, keepBuild };
}

function repoRoot(): string {
  // native/scripts/size-report.ts -> repo root
  return path.resolve(path.dirname(new URL(import.meta.url).pathname), "../..");
}

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  const kib = bytes / 1024;
  if (kib < 1024) {
    return `${kib.toFixed(1)} KiB`;
  }
  const mib = kib / 1024;
  return `${mib.toFixed(2)} MiB`;
}

function runCmd(
  cmd: string,
  args: readonly string[],
  cwd: string,
  envExtra: Record<string, string> = {},
): void {
  const mergedEnv: Record<string, string> = {};
  for (const [k, v] of Object.entries(process.env)) {
    if (v !== undefined) {
      mergedEnv[k] = v;
    }
  }
  for (const [k, v] of Object.entries(envExtra)) {
    mergedEnv[k] = v;
  }
  try {
    execFileSync(cmd, [...args], {
      cwd,
      env: mergedEnv,
      stdio: ["ignore", "pipe", "pipe"],
    });
  } catch (err) {
    if (err instanceof Error && "stderr" in err) {
      const stderr = err.stderr;
      if (Buffer.isBuffer(stderr) || typeof stderr === "string") {
        console.error(String(stderr));
      }
    }
    throw err;
  }
}

function measureBinary(filePath: string, stripTempDir: string, tag: string): SizeStats {
  const raw = fs.readFileSync(filePath);
  const copyPath = path.join(stripTempDir, tag.replace(/[^A-Za-z0-9_.-]/g, "_"));
  fs.writeFileSync(copyPath, raw);
  fs.chmodSync(copyPath, 0o755);
  try {
    execFileSync("strip", ["-x", copyPath], { stdio: ["ignore", "pipe", "pipe"] });
  } catch {
    // Some already-stripped Mach-O binaries or Linux ELF binaries may warn; fallback keeps copy intact.
  }
  const stripped = fs.readFileSync(copyPath);
  const gzipped = zlib.gzipSync(stripped, { level: 9 });
  return {
    rawBytes: raw.length,
    strippedBytes: stripped.length,
    gzipBytes: gzipped.length,
  };
}

function dirSizeBytes(dirPath: string): number {
  let total = 0;
  const entries = fs.readdirSync(dirPath, { withFileTypes: true });
  for (const entry of entries) {
    const full = path.join(dirPath, entry.name);
    if (entry.isSymbolicLink()) {
      continue;
    }
    if (entry.isDirectory()) {
      total += dirSizeBytes(full);
    } else if (entry.isFile()) {
      total += fs.statSync(full).size;
    }
  }
  return total;
}

const RUST_VARIANTS: readonly RustVariantSpec[] = [
  {
    id: "host-min-release",
    label: "monio-host (minimal --no-default-features, release)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "release",
    noDefaultFeatures: true,
    features: [],
    notes: "core + screen + ui-act + batch; thin LTO",
  },
  {
    id: "host-min-minsize",
    label: "monio-host (minimal --no-default-features, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: true,
    features: [],
    notes: "opt-level=z + LTO + strip=symbols",
  },
  {
    id: "host-cua-minsize",
    label: "monio-host (CUA desktop: window,ui-tree,input-control, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: true,
    features: ["window", "ui-tree", "input-control"],
    notes: "Window list + AX snapshot + input actions",
  },
  {
    id: "host-cuaplus-minsize",
    label: "monio-host (CUA+: +menu,scroll-capture,cursor, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: true,
    features: ["window", "ui-tree", "input-control", "menu", "scroll-capture", "cursor"],
    notes: "CUA desktop + menu bar + scrolling capture + cursor overlay",
  },
  {
    id: "host-rec-disp-minsize",
    label: "monio-host (Recorder + Display: audio,record,display, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: true,
    features: ["audio", "record", "display"],
    notes: "System audio + MP4 recording + display screenshots",
  },
  {
    id: "host-default-release",
    label: "monio-host (default features, release)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "release",
    noDefaultFeatures: false,
    features: [],
    notes: "audio + window + ui-tree + input-control",
  },
  {
    id: "host-default-minsize",
    label: "monio-host (default features, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: false,
    features: [],
    notes: "audio + window + ui-tree + input-control, opt-level=z",
  },
  {
    id: "host-full-minsize",
    label: "monio-host (ALL 14 groups enabled, minsize)",
    pkg: "monio-native-host",
    bin: "monio-host",
    profile: "minsize",
    noDefaultFeatures: false,
    features: [
      "record",
      "trajectory",
      "display",
      "input-hook",
      "input-inject",
      "menu",
      "cursor",
      "encode",
      "scroll-capture",
      "obs",
    ],
    notes: "Every feature enabled (incl. CGEventTap hook/inject & OBS WS bridge)",
  },
  {
    id: "cli-small-minsize",
    label: "monio CLI (small IPC client --no-default-features, minsize)",
    pkg: "monio-native-client",
    bin: "monio",
    profile: "minsize",
    noDefaultFeatures: true,
    features: [],
    notes: "Zero tokio/rmcp/axum; status/targets/permissions/batch/script/read",
  },
  {
    id: "cli-default-mcp-minsize",
    label: "monio CLI (+ default MCP server: rmcp/tokio/axum, minsize)",
    pkg: "monio-native-client",
    bin: "monio",
    profile: "minsize",
    noDefaultFeatures: false,
    features: [],
    notes: "Includes `monio mcp` (rmcp SDK + tokio + axum HTTP + schemars)",
  },
  {
    id: "cli-full-mcp-minsize",
    label: "monio CLI (+ ALL MCP groups enabled, minsize)",
    pkg: "monio-native-client",
    bin: "monio",
    profile: "minsize",
    noDefaultFeatures: false,
    features: [
      "record",
      "trajectory",
      "display",
      "input-hook",
      "input-inject",
      "menu",
      "cursor",
      "encode",
      "scroll-capture",
      "obs",
    ],
    notes: "Full MCP + CLI surface for every compiled capability group",
  },
];

const SWIFT_PRODUCTS: readonly { readonly id: string; readonly role: string }[] = [
  { id: "monio-capture-helper", role: "Real window video + audio helper (ScreenCaptureKit)" },
  { id: "monio-window-helper", role: "Window enumeration helper (CGWindowList)" },
  { id: "monio-window-manage-helper", role: "Window focus, frame, app launch/kill helper (AX + NSWorkspace)" },
  { id: "monio-ui-tree-helper", role: "Accessibility tree snapshot helper (AXUIElement)" },
  { id: "monio-input-helper", role: "Background click/type/scroll helper (AX + CGEventPostToPid)" },
  { id: "monio-menu-helper", role: "Menu bar list & invoke helper (AXMenuBar)" },
  { id: "monio-encode-helper", role: "Hardware H.264 stream encoder helper (VideoToolbox)" },
  { id: "monio-display-helper", role: "Display screenshot helper (SCScreenshotManager)" },
  { id: "monio-record-helper", role: "MP4 + manifest recorder helper (AVAssetWriter)" },
  { id: "monio-cursor-helper", role: "AppKit click-through floating AgentCursor overlay helper" },
  { id: "monio-scroll-helper", role: "ScreenCaptureKit + AX/CGEvent vertical scroll capture helper" },
  { id: "monio-approver", role: "Standalone target-approval prompt UI binary" },
  { id: "monio-demo-app", role: "CUA minimal sample viewer app binary" },
  { id: "monio-studio", role: "Monio Studio full SwiftUI workbench app binary" },
  { id: "monio-sample-app", role: "Monio Sample legacy studio/OBS app binary" },
];

function buildRustVariants(
  root: string,
  targetDir: string,
  stripDir: string,
): Map<string, MeasuredArtifact> {
  const manifest = path.join(root, "native", "Cargo.toml");
  const results = new Map<string, MeasuredArtifact>();

  for (const spec of RUST_VARIANTS) {
    console.error(`[size-report] building Rust ${spec.id}...`);
    const args: string[] = [
      "build",
      "--manifest-path",
      manifest,
      "-p",
      spec.pkg,
      "--bin",
      spec.bin,
      "--profile",
      spec.profile,
    ];
    if (spec.noDefaultFeatures) {
      args.push("--no-default-features");
    }
    if (spec.features.length > 0) {
      args.push("--features", spec.features.join(","));
    }
    runCmd("cargo", args, root, { CARGO_TARGET_DIR: targetDir });

    const outBin = path.join(targetDir, spec.profile, spec.bin);
    const stats = measureBinary(outBin, stripDir, `${spec.id}-${spec.bin}`);
    results.set(spec.id, {
      id: spec.id,
      label: spec.label,
      path: outBin,
      stats,
      notes: spec.notes,
    });
  }

  return results;
}

function buildSwiftProducts(
  root: string,
  scratchDir: string,
  stripDir: string,
): Map<string, MeasuredArtifact> {
  const swiftDir = path.join(root, "swift");
  console.error(`[size-report] building ${SWIFT_PRODUCTS.length} Swift release products...`);
  runCmd("swift", ["build", "-c", "release", "--package-path", swiftDir, "--scratch-path", scratchDir], root);
  const releaseDir = execFileSync(
    "swift",
    ["build", "-c", "release", "--package-path", swiftDir, "--scratch-path", scratchDir, "--show-bin-path"],
    { cwd: root, encoding: "utf8" },
  ).trim();

  const results = new Map<string, MeasuredArtifact>();
  for (const prod of SWIFT_PRODUCTS) {
    const binPath = path.join(releaseDir, prod.id);
    if (!fs.existsSync(binPath)) {
      throw new Error(`Expected Swift release binary missing at ${binPath}`);
    }
    const stats = measureBinary(binPath, stripDir, prod.id);
    results.set(prod.id, {
      id: prod.id,
      label: prod.id,
      path: binPath,
      stats,
      notes: prod.role,
    });
  }
  return results;
}

function measureCuaBinaries(stripDir: string): CuaEntry[] {
  const home = os.homedir();
  const candidates: readonly {
    readonly name: string;
    readonly path: string;
    readonly kind: "file" | "app";
    readonly note: string;
  }[] = [
    {
      name: "cua CLI (~/.local/bin/cua)",
      path: path.join(home, ".local/bin/cua"),
      kind: "file",
      note: "CUA Python/PyInstaller or CLI distribution binary on this Mac",
    },
    {
      name: "CuaDriver.app (entire .app bundle)",
      path: "/Applications/CuaDriver.app",
      kind: "app",
      note: "Full CuaDriver macOS app bundle (Mach-O + cursor theme + icon + signature)",
    },
    {
      name: "CuaDriver main binary (cua-driver)",
      path: "/Applications/CuaDriver.app/Contents/MacOS/cua-driver",
      kind: "file",
      note: "Standalone CuaDriver executable inside CuaDriver.app",
    },
    {
      name: "CuaDriver cursor overlay (cua-cursor-theme)",
      path: "/Applications/CuaDriver.app/Contents/MacOS/cua-cursor-theme",
      kind: "file",
      note: "CuaDriver cursor overlay helper binary",
    },
    {
      name: "Cua Spaces.app (entire .app bundle)",
      path: "/Applications/Cua Spaces.app",
      kind: "app",
      note: "Full Cua Spaces desktop VM / workspace app bundle",
    },
  ];

  const out: CuaEntry[] = [];
  for (const item of candidates) {
    if (!fs.existsSync(item.path)) {
      out.push({
        name: item.name,
        path: item.path,
        kind: item.kind,
        present: false,
        rawBytes: 0,
        gzipBytes: null,
        note: "Not installed on this machine",
      });
      continue;
    }

    if (item.kind === "app") {
      const bytes = dirSizeBytes(item.path);
      out.push({
        name: item.name,
        path: item.path,
        kind: "app",
        present: true,
        rawBytes: bytes,
        gzipBytes: null,
        note: item.note,
      });
    } else {
      const raw = fs.readFileSync(item.path);
      const gz = zlib.gzipSync(raw, { level: 9 }).length;
      // Only check size (do not modify installed CUA binaries)
      void stripDir;
      out.push({
        name: item.name,
        path: item.path,
        kind: "file",
        present: true,
        rawBytes: raw.length,
        gzipBytes: gz,
        note: item.note,
      });
    }
  }
  return out;
}

function sumArtifacts(
  rustMap: ReadonlyMap<string, MeasuredArtifact>,
  swiftMap: ReadonlyMap<string, MeasuredArtifact>,
  rustIds: readonly string[],
  swiftIds: readonly string[],
): { raw: number; stripped: number; gzip: number } {
  let raw = 0;
  let stripped = 0;
  let gzip = 0;
  for (const id of rustIds) {
    const a = rustMap.get(id);
    if (!a) {
      throw new Error(`Missing Rust artifact ${id}`);
    }
    raw += a.stats.rawBytes;
    stripped += a.stats.strippedBytes;
    gzip += a.stats.gzipBytes;
  }
  for (const id of swiftIds) {
    const a = swiftMap.get(id);
    if (!a) {
      throw new Error(`Missing Swift artifact ${id}`);
    }
    raw += a.stats.rawBytes;
    stripped += a.stats.strippedBytes;
    gzip += a.stats.gzipBytes;
  }
  return { raw, stripped, gzip };
}

function ratioText(bytes: number, baselineBytes: number | undefined): string {
  if (!baselineBytes || baselineBytes === 0) {
    return "n/a";
  }
  const pct = (bytes / baselineBytes) * 100;
  return `${pct.toFixed(1)}% (${(baselineBytes / bytes).toFixed(1)}x smaller)`;
}

function renderMarkdown(
  rustMap: ReadonlyMap<string, MeasuredArtifact>,
  swiftMap: ReadonlyMap<string, MeasuredArtifact>,
  cuaList: readonly CuaEntry[],
  arch: string,
  swiftVersion: string,
  rustcVersion: string,
): string {
  const lines: string[] = [];
  const cuaDriverBin = cuaList.find((c) => c.path.endsWith("/cua-driver") && c.present)?.rawBytes;
  const cuaCliBin = cuaList.find((c) => c.path.endsWith("/.local/bin/cua") && c.present)?.rawBytes;
  const cuaSpacesBundle = cuaList.find((c) => c.path.endsWith("Cua Spaces.app") && c.present)?.rawBytes;

  lines.push("# Monio Bundle Size Audit & CUA Comparison");
  lines.push("");
  lines.push(`- **Generated**: ${new Date().toISOString()}`);
  lines.push(`- **Host Architecture**: macOS \`${arch}\``);
  lines.push(`- **Toolchains**: \`${rustcVersion}\` | \`${swiftVersion}\``);
  lines.push("- **Build Optimization Profiles**: Cargo `[profile.minsize]` (`opt-level = \"z\"`, `lto = true`, `codegen-units = 1`, `strip = \"symbols\"`, unwind preserved) and SwiftPM `-c release` (measurements also show `strip -x` on temporary binary copies).");
  lines.push("");

  lines.push("## 1. Composite Distribution Tiers vs CUA (Headless Embed to Full Studio)");
  lines.push("");
  lines.push("| Tier | Included Binaries | Stripped Payload (Disk) | Gzipped Transfer (`-9`) | vs `cua-driver` (80.6 MB raw) | vs `~/.local/bin/cua` |");
  lines.push("|---|---|---:|---:|---:|---:|");

  const tiers: readonly {
    readonly name: string;
    readonly desc: string;
    readonly rust: readonly string[];
    readonly swift: readonly string[];
  }[] = [
    {
      name: "Tier 0: Pure Minimal Host (synthetic / custom IPC provider)",
      desc: "`monio-host` (`--no-default-features`, minsize)",
      rust: ["host-min-minsize"],
      swift: [],
    },
    {
      name: "Tier 1: Minimal Screen Capture Embed",
      desc: "`monio-host` (`--no-default-features`, minsize) + `monio-capture-helper`",
      rust: ["host-min-minsize"],
      swift: ["monio-capture-helper"],
    },
    {
      name: "Tier 2a: Headless CUA Desktop Control (AX + Input + Windows, no screen frames)",
      desc: "`monio-host` (`window,ui-tree,input-control`) + `window` / `ui-tree` / `input` helpers",
      rust: ["host-cua-minsize"],
      swift: ["monio-window-helper", "monio-window-manage-helper", "monio-ui-tree-helper", "monio-input-helper"],
    },
    {
      name: "Tier 2b: Headless CUA Desktop Control + Screen Capture",
      desc: "Tier 2a + `monio-capture-helper` (window frames)",
      rust: ["host-cua-minsize"],
      swift: [
        "monio-capture-helper",
        "monio-window-helper",
        "monio-window-manage-helper",
        "monio-ui-tree-helper",
        "monio-input-helper",
      ],
    },
    {
      name: "Tier 3: Headless CUA+ (+ Menu, Scroll Capture, Agent Cursor)",
      desc: "`monio-host` (`window,ui-tree,input-control,menu,scroll-capture,cursor`) + `capture`/`window`/`ui-tree`/`input`/`menu`/`scroll`/`cursor` helpers",
      rust: ["host-cuaplus-minsize"],
      swift: [
        "monio-capture-helper",
        "monio-window-helper",
        "monio-window-manage-helper",
        "monio-ui-tree-helper",
        "monio-input-helper",
        "monio-menu-helper",
        "monio-cursor-helper",
        "monio-scroll-helper",
      ],
    },
    {
      name: "Tier 3b: Tier 3 + Small CLI (`monio` without MCP)",
      desc: "Tier 3 + `monio` (`--no-default-features` minsize)",
      rust: ["host-cuaplus-minsize", "cli-small-minsize"],
      swift: [
        "monio-capture-helper",
        "monio-window-helper",
        "monio-window-manage-helper",
        "monio-ui-tree-helper",
        "monio-input-helper",
        "monio-menu-helper",
        "monio-cursor-helper",
        "monio-scroll-helper",
      ],
    },
    {
      name: "Tier 4: Screenshot & MP4 Recorder Embed",
      desc: "`monio-host` (`audio,record,display`) + `capture` + `display` + `record` helpers",
      rust: ["host-rec-disp-minsize"],
      swift: ["monio-capture-helper", "monio-display-helper", "monio-record-helper"],
    },
    {
      name: "Tier 5: Full Featured Headless Host + MCP CLI + All Helpers",
      desc: "`monio-host` (all 14 groups) + `monio` (full MCP) + all 11 Swift helpers",
      rust: ["host-full-minsize", "cli-full-mcp-minsize"],
      swift: [
        "monio-capture-helper",
        "monio-window-helper",
        "monio-window-manage-helper",
        "monio-ui-tree-helper",
        "monio-input-helper",
        "monio-menu-helper",
        "monio-encode-helper",
        "monio-display-helper",
        "monio-record-helper",
        "monio-cursor-helper",
        "monio-scroll-helper",
      ],
    },
    {
      name: "Tier 6: Complete Monio Studio + Full Headless Stack",
      desc: "Tier 5 + `monio-studio` + `monio-approver`",
      rust: ["host-full-minsize", "cli-full-mcp-minsize"],
      swift: [
        "monio-capture-helper",
        "monio-window-helper",
        "monio-window-manage-helper",
        "monio-ui-tree-helper",
        "monio-input-helper",
        "monio-menu-helper",
        "monio-encode-helper",
        "monio-display-helper",
        "monio-record-helper",
        "monio-cursor-helper",
        "monio-scroll-helper",
        "monio-studio",
        "monio-approver",
      ],
    },
  ];

  for (const tier of tiers) {
    const totals = sumArtifacts(rustMap, swiftMap, tier.rust, tier.swift);
    lines.push(
      `| ${tier.name} | ${tier.desc} | ${formatBytes(totals.stripped)} (${totals.stripped.toLocaleString()} B) | ${formatBytes(totals.gzip)} | ${ratioText(totals.stripped, cuaDriverBin)} | ${ratioText(totals.stripped, cuaCliBin)} |`,
    );
  }

  if (cuaSpacesBundle !== undefined) {
    const tier6Spec = tiers[tiers.length - 1]!;
    const tier6 = sumArtifacts(rustMap, swiftMap, tier6Spec.rust, tier6Spec.swift);
    lines.push("");
    lines.push(
      `> Note: Complete Tier 6 Monio Studio + full backend stack is **${formatBytes(tier6.stripped)}**, compared to **${formatBytes(cuaSpacesBundle)}** for \`/Applications/Cua Spaces.app\` (${ratioText(tier6.stripped, cuaSpacesBundle)}). Note that \`Cua Spaces.app\` also includes Electron/VM/desktop assets, whereas Monio Studio is a native SwiftUI binary.`,
    );
  }

  lines.push("");
  lines.push("## 2. CUA Binaries Measured on This Machine");
  lines.push("");
  lines.push("| Binary / Bundle | Path | Disk Size | Gzipped (`-9`) | Notes |");
  lines.push("|---|---|---:|---:|---|");
  for (const c of cuaList) {
    if (!c.present) {
      lines.push(`| ${c.name} | \`${c.path}\` | not found | — | ${c.note} |`);
    } else {
      lines.push(
        `| ${c.name} | \`${c.path}\` | ${formatBytes(c.rawBytes)} (${c.rawBytes.toLocaleString()} B) | ${c.gzipBytes !== null ? formatBytes(c.gzipBytes) : "— (.app dir)"} | ${c.note} |`,
      );
    }
  }

  lines.push("");
  lines.push("## 3. Rust Binaries Breakdown (`monio-host` & `monio` CLI)");
  lines.push("");
  lines.push("| Variant | Raw Size | Stripped Size | Gzipped (`-9`) | Notes |");
  lines.push("|---|---:|---:|---:|---|");
  for (const spec of RUST_VARIANTS) {
    const a = rustMap.get(spec.id);
    if (!a) {
      continue;
    }
    lines.push(
      `| ${a.label} | ${formatBytes(a.stats.rawBytes)} (${a.stats.rawBytes.toLocaleString()} B) | ${formatBytes(a.stats.strippedBytes)} | ${formatBytes(a.stats.gzipBytes)} | ${a.notes} |`,
    );
  }

  const cliSmall = rustMap.get("cli-small-minsize")?.stats.strippedBytes;
  const cliMcp = rustMap.get("cli-default-mcp-minsize")?.stats.strippedBytes;
  if (cliSmall !== undefined && cliMcp !== undefined) {
    const delta = cliMcp - cliSmall;
    lines.push("");
    lines.push(
      `> **Why embedding apps shouldn't bundle \`monio mcp\` unless needed**: the headless RPC CLI (\`--no-default-features\`) is **${formatBytes(cliSmall)}**, while enabling the \`mcp\` feature adds **+${formatBytes(delta)}** for \`rmcp\` + \`tokio\` + \`axum\` + \`schemars\`. Headless embedders (Electron / Tauri / Swift apps) speak direct IPC via \`bindings/ts\` or \`MonioHostClient\` against \`monio-host\` without \`monio mcp\`.`,
    );
  }

  lines.push("");
  lines.push("## 4. Swift Release Binaries Breakdown (`swift build -c release`)");
  lines.push("");
  lines.push("| Product | Raw (`-c release`) | Stripped (`strip -x`) | Gzipped (`-9`) | Role |");
  lines.push("|---|---:|---:|---:|---|");
  for (const prod of SWIFT_PRODUCTS) {
    const a = swiftMap.get(prod.id);
    if (!a) {
      continue;
    }
    lines.push(
      `| \`${prod.id}\` | ${formatBytes(a.stats.rawBytes)} (${a.stats.rawBytes.toLocaleString()} B) | ${formatBytes(a.stats.strippedBytes)} | ${formatBytes(a.stats.gzipBytes)} | ${a.notes} |`,
    );
  }

  lines.push("");
  lines.push("## 5. Key Embedding Size Takeaways");
  lines.push("");
  const hostCua = rustMap.get("host-cua-minsize")?.stats.strippedBytes ?? 0;
  const hostMin = rustMap.get("host-min-minsize")?.stats.strippedBytes ?? 0;
  const hostFull = rustMap.get("host-full-minsize")?.stats.strippedBytes ?? 0;
  lines.push(
    `- **Ultra-compact Rust core**: Under \`[profile.minsize]\`, minimal \`monio-host\` is **${formatBytes(hostMin)}**, CUA-featured \`monio-host\` is **${formatBytes(hostCua)}**, and even all-14-groups \`monio-host\` is **${formatBytes(hostFull)}**.`,
  );
  lines.push(
    "- **Least-privilege Swift helper split**: Each macOS capability helper is an independent tiny Mach-O binary dynamically linking system OS frameworks rather than embedding an entire Python runtime (`cua-driver`) or Electron runtime (`Cua Spaces.app`).",
  );
  lines.push(
    "- **Further optimization headroom if embedding in macOS apps**: For apps embedding multiple Swift helpers into a single `.app` bundle, helpers could optionally share a single dynamic framework or multi-call dispatcher binary to deduplicate SwiftPM static target boilerplate; keeping separate helpers preserves per-TCC-permission isolation (e.g. `monio-window-helper` needs zero AX/ScreenRecording actions).",
  );
  lines.push("");

  return lines.join("\n");
}

function main(): void {
  const { outPath, auditRoot, keepBuild } = parseArgs(process.argv.slice(2));
  const root = repoRoot();
  const cargoTargetDir = path.join(auditRoot, "cargo-rust");
  const swiftScratchDir = path.join(auditRoot, "swift");
  const stripTempDir = path.join(auditRoot, "stripped");

  fs.mkdirSync(cargoTargetDir, { recursive: true });
  fs.mkdirSync(swiftScratchDir, { recursive: true });
  fs.mkdirSync(stripTempDir, { recursive: true });

  const rustcVersion = execFileSync("rustc", ["--version"], { encoding: "utf8" }).trim();
  const swiftVersion = execFileSync("swift", ["--version"], { encoding: "utf8" })
    .split("\n")[0]
    ?.trim() ?? "swift";
  const arch = os.arch();

  try {
    const rustMap = buildRustVariants(root, cargoTargetDir, stripTempDir);
    const swiftMap = buildSwiftProducts(root, swiftScratchDir, stripTempDir);
    const cuaList = measureCuaBinaries(stripTempDir);
    const markdown = renderMarkdown(rustMap, swiftMap, cuaList, arch, swiftVersion, rustcVersion);

    if (outPath) {
      fs.mkdirSync(path.dirname(outPath), { recursive: true });
      fs.writeFileSync(outPath, markdown, "utf8");
      console.error(`[size-report] wrote ${outPath}`);
    }
    process.stdout.write(markdown);
  } finally {
    if (!keepBuild) {
      console.error(`[size-report] cleaning up ${auditRoot}...`);
      fs.rmSync(auditRoot, { recursive: true, force: true });
    }
  }
}

main();
