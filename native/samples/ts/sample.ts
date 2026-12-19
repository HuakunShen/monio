// Clean-consumer sample: imports only the packaged client source. Run: node sample.ts <runtime-dir>
import { MonioClient } from "./index.ts";

const dir = process.argv[2];
await using c = await MonioClient.connect({ runtimeDir: dir, name: "ts-sample" });
await c.openSession();
const markers: string[] = [];
for (const t of await c.targets()) {
  await c.pick(t.target);
  await using sub = await c.subscribe(t.target, { maxFps: 30 });
  const f = await sub.next({ timeoutMs: 2000 });
  markers.push(Buffer.from(f.payload).subarray(4, f.payload.length - 8).toString());
  console.log(markers.at(-1), `seq=${f.seq}`, `status=${f.status}`, `ageMs=${f.ageMs}`);
}
markers.sort();
if (markers.join() !== "SRC-A,SRC-B,SRC-C") throw new Error(`unexpected windows ${markers}`);
console.log("TS SAMPLE PASS (SIMULATED provider)");
