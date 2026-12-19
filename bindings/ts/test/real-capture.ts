// REAL capture check (not SIMULATED): reads the two fixture windows through the Swift helper and
// verifies the PNG centre colours. Run by native/scripts/real-capture-e2e.sh. No dependencies.
import { MonioClient } from "../src/index.ts";
import { pngCenter } from "./png.ts";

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
