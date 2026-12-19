// Soak: monio-obs-demo (SIMULATED sources) with two websocket viewers; samples fps, pts gaps and demo RSS every 30 s.
// usage: node bridge-soak.mjs [seconds=600]
import { spawn, execSync } from "node:child_process";
const secs = +(process.argv[2] ?? 600);
const p = spawn(`${process.env.MONIO_BUILD_DIR ?? "/Volumes/Portable2TB/build"}/monio-swift/debug/monio-obs-demo`, ["--seconds", String(secs + 20)]);
const url = await new Promise(r => p.stdout.once("data", d => r(String(d).trim())));
const u = new URL(url), tok = u.hash.slice(1);
const mk = () => { const s = { v: 0, a: 0, lastV: 0, gaps: 0, maxGapMs: 0, bytes: 0 };
  const ws = new WebSocket(`ws://127.0.0.1:${u.port}/ws`, ["monio." + tok]); ws.binaryType = "arraybuffer";
  ws.onmessage = e => { if (typeof e.data === "string") return; const d = new DataView(e.data), k = d.getUint8(0); s.bytes += e.data.byteLength;
    if (k === 1) { s.v++; const pts = Number(d.getBigUint64(1)); if (s.lastV) { const g = (pts - s.lastV) / 1e6; if (g > 100) s.gaps++; s.maxGapMs = Math.max(s.maxGapMs, g); } s.lastV = pts; }
    if (k === 2) s.a++; };
  return s; };
const A = mk(), B = mk(); const rss = () => +execSync(`ps -o rss= -p ${p.pid}`).toString().trim() / 1024;
const t0 = Date.now(); let prev = { a: 0, b: 0, ra: 0, rb: 0 }; const rows = [];
const iv = setInterval(() => { const dt = 30;
  rows.push({ t: Math.round((Date.now() - t0) / 1000), fpsA: +((A.v - prev.a) / dt).toFixed(1), fpsB: +((B.v - prev.b) / dt).toFixed(1), audioA: +((A.a - prev.ra) / dt).toFixed(1), gapsA: A.gaps, maxGapMs: +A.maxGapMs.toFixed(0), rssMiB: +rss().toFixed(1) });
  prev = { a: A.v, b: B.v, ra: A.a, rb: B.a }; console.log(JSON.stringify(rows.at(-1))); }, 30000);
await new Promise(r => setTimeout(r, secs * 1000)); clearInterval(iv);
console.log(JSON.stringify({ done: true, secs, videoA: A.v, videoB: B.v, audioA: A.a, gapsOver100msA: A.gaps, maxGapMsA: +A.maxGapMs.toFixed(0), rssFirst: rows[0]?.rssMiB, rssLast: rows.at(-1)?.rssMiB, mbpsA: +(A.bytes * 8 / secs / 1e6).toFixed(1) }));
p.kill(); process.exit(0);
