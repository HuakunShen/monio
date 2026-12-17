// REAL large-frame check (not SIMULATED): a 700x500 fixture window with incompressible noise yields a PNG of
// several MB at full resolution. The control channel must refuse it with a typed error; the data channel must
// deliver it intact (PNG decodes, the solid centre block has the expected colour). Run by real-capture-e2e.sh.
import { MonioClient, MonioError } from "../src/index.ts";
import { pngCenter } from "./png.ts";

await using c = await MonioClient.connect({ runtimeDir: process.argv[2], name: "real-big" });
await c.openSession();
const fixtures = (await c.targets()).filter((t) => t.app === process.env.FIXTURE_APP);
let ok = 0;
const want: Record<string, number[]> = { "Monio Fixture A": [255, 0, 0], "Monio Fixture B": [0, 0, 255] };
for (const t0 of fixtures) {
  const t = await c.pick(t0.target);
  const exp = want[t.title ?? ""]; if (!exp) continue;
  await using sub = await c.subscribe(t.target, { maxFps: 2 });
  // Control channel: refused with a typed limit error, connection stays usable.
  try { await sub.next({ timeoutMs: 8000 }); console.log("FAIL: control channel returned a multi-MB frame"); process.exit(1); }
  catch (e) { if (!(e instanceof MonioError) || e.code !== "resourceLimit") { console.log("FAIL: expected resourceLimit, got", e); process.exit(1); } }
  await using ch = await sub.openDataChannel();
  const f = await ch.next({ timeoutMs: 8000 });
  const rgb = pngCenter(Buffer.from(f.payload));
  const good = f.payload.length > 1_000_000 && f.pixelSize[0] >= 1000 && rgb.every((v, i) => Math.abs(v - exp[i]) <= 60);
  console.log(t.title, "bytes", f.payload.length, "size", f.pixelSize, "centre", rgb, good ? "PASS" : "FAIL");
  if (!good) process.exit(1);
  ok++;
}
if (ok !== 2) { console.log("FAIL: expected both fixture windows, got", ok); process.exit(1); }
console.log("REAL LARGE-FRAME PASS (data channel, full resolution)");
