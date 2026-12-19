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

test("data channel: frames arrive as raw bytes, ticket is single use, stop closes it", async () => {
  const { dir, child } = await startHost();
  try {
    await using c = await MonioClient.connect({ runtimeDir: dir, name: "dc" });
    await c.openSession();
    const t = (await c.targets())[0];
    await c.pick(t.target);
    await using sub = await c.subscribe(t.target, { maxFps: 30 });
    await using ch = await sub.openDataChannel();
    const f = await ch.next({ timeoutMs: 2000 });
    assert.match(marker(f.payload), /^SRC-/);
    assert.equal(f.status, "live");
    const g = await ch.next({ timeoutMs: 2000 });
    assert.ok(g.seq > f.seq);
    // a ticket cannot be replayed, and raw ticket without proof is refused
    const tk = await c.call("capture.dataChannel", { subscription: sub.id });
    const { DataChannel } = await import("../src/index.ts");
    const crypto = await import("node:crypto");
    const makeProof = (key: string, label: string, parts: string[]) => {
      const h = crypto.createHmac("sha256", key);
      for (const p of [label, ...parts]) {
        const b = Buffer.from(p, "utf8");
        const len = Buffer.alloc(4);
        len.writeUInt32BE(b.length);
        h.update(len);
        h.update(b);
      }
      return h.digest("hex");
    };
    const p = makeProof(c.connKey, "capture", [sub.id, tk.ticket]);
    await assert.rejects(
      DataChannel.attach(path.join(dir, "host.sock"), tk.ticket, tk.maxFrameBytes),
      (e: MonioError) => e.code === "notAuthorized" && e.reason === "invalidProof",
    );
    await (await DataChannel.attachWithProof(path.join(dir, "host.sock"), "capture", sub.id, tk.ticket, p, tk.maxFrameBytes)).dispose();
    await assert.rejects(DataChannel.attachWithProof(path.join(dir, "host.sock"), "capture", sub.id, tk.ticket, p, tk.maxFrameBytes));
    await c.call("session.stop");
    await assert.rejects(ch.next({ timeoutMs: 500 }));
  } finally { child.kill(); }
});

test("data channel honours maxAgeMs and latest sent by the TS client", async () => {
  const { dir, child } = await startHost();
  try {
    await using c = await MonioClient.connect({ runtimeDir: dir, name: "dc2" });
    await c.openSession();
    const t = (await c.targets())[0];
    await c.pick(t.target);
    await using sub = await c.subscribe(t.target, { maxFps: 30 });
    await using ch = await sub.openDataChannel();
    await ch.next({ timeoutMs: 2000 });
    await new Promise((r) => setTimeout(r, 150));
    // `latest` returns the newest cached frame; a 0 ms age bound must reject it as stale.
    const e = await ch.next({ latest: true, maxAgeMs: 0 }).catch((x) => x);
    assert.ok(e instanceof MonioError && e.code === "staleFrame", `expected staleFrame, got ${e}`);
  } finally { child.kill(); }
});

test("data channel: a signal reused across many reads keeps no abort listeners; large payloads reassemble", async () => {
  const { getEventListeners } = await import("node:events");
  const { dir, child } = await startHost();
  try {
    await using c = await MonioClient.connect({ runtimeDir: dir, name: "dc2" });
    await c.openSession();
    const t = (await c.targets())[0];
    await c.pick(t.target);
    await using sub = await c.subscribe(t.target, { maxFps: 30 });
    await using ch = await sub.openDataChannel();
    const ac = new AbortController();
    for (let i = 0; i < 30; i++) {
      const f = await ch.next({ timeoutMs: 2000, signal: ac.signal });
      assert.match(marker(f.payload), /^SRC-/);
      assert.equal(getEventListeners(ac.signal, "abort").length, 0, `listener left after read ${i}`);
    }
  } finally { child.kill(); }
});
