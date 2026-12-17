// REAL capture check (not SIMULATED): reads the two fixture windows through the Swift helper and
// verifies the PNG centre colours. Run by native/scripts/real-capture-e2e.sh. No dependencies.
import { MonioClient } from "../src/index.ts";
import zlib from "node:zlib";

function pngCenter(b: Buffer): [number, number, number] {
  if (b.subarray(1, 4).toString() !== "PNG") throw new Error("not a PNG");
  let o = 8, w = 0, h = 0; const idat: Buffer[] = [];
  while (o < b.length) {
    const n = b.readUInt32BE(o), t = b.subarray(o + 4, o + 8).toString();
    const d = b.subarray(o + 8, o + 8 + n);
    if (t === "IHDR") { w = d.readUInt32BE(0); h = d.readUInt32BE(4); if (d[8] !== 8 || d[9] !== 6 || d[12] !== 0) throw new Error("expected 8-bit RGBA non-interlaced"); }
    if (t === "IDAT") idat.push(d);
    o += 12 + n;
  }
  const raw = zlib.inflateSync(Buffer.concat(idat)), bpp = 4, stride = w * bpp;
  const rows: Buffer[] = [];
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)], line = Buffer.from(raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
    const up = y ? rows[y - 1] : Buffer.alloc(stride);
    for (let x = 0; x < stride; x++) {
      const a = x >= bpp ? line[x - bpp] : 0, c = x >= bpp ? up[x - bpp] : 0;
      const p = f === 0 ? 0 : f === 1 ? a : f === 2 ? up[x] : f === 3 ? (a + up[x]) >> 1
        : (() => { const pa = Math.abs(up[x] - c), pb = Math.abs(a - c), pc = Math.abs(a + up[x] - 2 * c); return pa <= pb && pa <= pc ? a : pb <= pc ? up[x] : c; })();
      line[x] = (line[x] + p) & 255;
    }
    rows.push(line);
  }
  const m = rows[h >> 1], i = (w >> 1) * bpp;
  return [m[i], m[i + 1], m[i + 2]];
}

const near = (a: number[], e: number[]) => a.every((v, i) => Math.abs(v - e[i]) <= 60);
await using c = await MonioClient.connect({ runtimeDir: process.argv[2], name: "real-capture" });
await c.openSession();
const perm = await c.permission("screen.read");
console.log("permissions.check screen.read:", perm.state, "evidence", perm.evidence, "owner", perm.owner);
if (perm.evidence === "simulated") { console.log("FAIL: permission evidence is simulated with a real provider"); process.exit(1); }
const ts = await c.targets();
const fixtures = ts.filter((t) => t.app === process.env.FIXTURE_APP);
console.log("listed windows:", ts.length, "fixture windows:", fixtures.length, "(titles of other apps stay hidden)");
const want: Record<string, number[]> = { "Monio Fixture A": [255, 0, 0], "Monio Fixture B": [0, 0, 255] };
let ok = 0;
for (const t0 of fixtures) {
  const t = await c.pick(t0.target); // approval reveals the title
  const exp = want[t.title ?? ""]; if (!exp) continue;
  await using sub = await c.subscribe(t.target, { maxFps: 10 });
  const f = await sub.next({ timeoutMs: 5000 });
  const rgb = pngCenter(Buffer.from(f.payload));
  console.log(t.title, "format", f.format, "size", f.pixelSize, "centre", rgb, near(rgb, exp) ? "PASS" : "FAIL");
  if (!near(rgb, exp)) process.exit(1);
  ok++;
}
if (ok !== 2) { console.log("FAIL: expected both fixture windows, got", ok); process.exit(1); }
// Start/stop race regression (round-5 must-fix): rapid subscribe, dispose, resubscribe of one window.
{
  const t = await c.pick(fixtures[0].target);
  for (let k = 0; k < 3; k++) {
    const quick = await c.subscribe(t.target, { maxFps: 10 });
    quick.dispose(); // stop may land while the helper is still starting the stream
  }
  await using again = await c.subscribe(t.target, { maxFps: 10 });
  const f = await again.next({ timeoutMs: 5000 });
  const rgb = pngCenter(Buffer.from(f.payload));
  if (f.status !== "live" || !rgb.some((v) => v > 100)) { console.log("FAIL: restart", f.status, rgb); process.exit(1); }
  console.log("restart after rapid subscribe/dispose: live frame PASS");
  // DEF-swift-2: a perfectly static window must stay live (ScreenCaptureKit idle confirmations), not go stale.
  await new Promise((r) => setTimeout(r, 4000));
  const later = await again.latest();
  console.log("static window after 4 s:", later.status, "ageMs", later.ageMs, "seq", later.seq);
  if (later.status !== "live") { console.log("FAIL: static window went stale"); process.exit(1); }
}
console.log("REAL CAPTURE PASS (ScreenCaptureKit via Swift helper, Rust host, TS client)");
