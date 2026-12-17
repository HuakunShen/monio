// Synthetic smoke (SIMULATED): spawns monio-host --synthetic and drives it from TS.
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn, type ChildProcess } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { MonioClient, MonioError } from "../src/index.ts";

const BIN = process.env.MONIO_HOST_BIN ?? "/Volumes/Portable2TB/build/monio-native-target/debug/monio-host";

async function startHost(approve = "all"): Promise<{ dir: string; child: ChildProcess }> {
  const dir = fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "mt-"));
  const child = spawn(BIN, ["--runtime-dir", dir, "--synthetic", "--approve", approve, "--grant", "screen.read,ui.act"], { stdio: ["ignore", "ignore", "pipe"] });
  await new Promise<void>((res, rej) => {
    child.stderr!.on("data", (d) => String(d).includes("ready") && res());
    child.once("exit", (c) => rej(new Error(`host exited ${c}`)));
  });
  return { dir, child };
}
const marker = (p: Uint8Array) => Buffer.from(p).subarray(4, p.length - 8).toString();

test("reads windows A, B, C independently and two clients share one host", async () => {
  const { dir, child } = await startHost();
  try {
    await using c1 = await MonioClient.connect({ runtimeDir: dir, name: "one" });
    await using c2 = await MonioClient.connect({ runtimeDir: dir, name: "two" });
    assert.ok(c1.hello.features.some((f) => f.includes("simulated")), "features say simulated");
    await c1.openSession();
    await c2.openSession();
    const seen = new Set<string>();
    for (const t of await c1.targets()) {
      await c1.pick(t.target);
      await using sub = await c1.subscribe(t.target, { maxFps: 30 });
      seen.add(marker((await sub.next({ timeoutMs: 2000 })).payload));
    }
    assert.deepEqual([...seen].sort(), ["SRC-A", "SRC-B", "SRC-C"]);
    const t2 = (await c2.targets())[0];
    await c2.pick(t2.target);
    await using s2 = await c2.subscribe(t2.target);
    assert.match(marker((await s2.next({ timeoutMs: 2000 })).payload), /^SRC-/);
  } finally { child.kill(); }
});

test("unapproved target gives typed errors and no frames", async () => {
  const { dir, child } = await startHost("none");
  try {
    await using c = await MonioClient.connect({ runtimeDir: dir });
    await c.openSession();
    const [t] = await c.targets();
    await assert.rejects(c.pick(t.target), (e: MonioError) => e.code === "consentNeeded");
    await assert.rejects(c.subscribe(t.target), (e: MonioError) => e.code === "notAuthorized");
  } finally { child.kill(); }
});

test("AbortSignal ends iteration, dispose releases the subscription, bad token is rejected", async () => {
  const { dir, child } = await startHost();
  try {
    await using c = await MonioClient.connect({ runtimeDir: dir });
    await c.openSession();
    const [t] = await c.targets();
    await c.pick(t.target);
    const sub = await c.subscribe(t.target, { maxFps: 60 });
    const ac = new AbortController();
    let n = 0;
    for await (const f of sub.frames({ signal: ac.signal })) { assert.equal(f.status, "live"); if (++n === 3) ac.abort(); }
    assert.equal(n, 3);
    await sub.dispose();
    await assert.rejects(sub.next(), (e: MonioError) => e.code === "notAuthorized"); // gone, not revealed
    fs.writeFileSync(path.join(dir, "host.token"), "wrong");
    await assert.rejects(MonioClient.connect({ runtimeDir: dir }), (e: MonioError) => e.code === "notAuthorized");
  } finally { child.kill(); }
});
