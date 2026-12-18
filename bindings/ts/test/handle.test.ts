// HostHandle lifecycle against a REAL monio-host child (SIMULATED provider via --synthetic).
// Needs MONIO_HOST_BIN=/path/to/monio-host; without it the tests are skipped with a message.
import { test } from "node:test";
import assert from "node:assert/strict";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {
  HostHandle, HostError, MonioError, ERROR_CODES, ERROR_REASONS, type ErrorCode, type HostExitStatus, type HostOptions,
} from "../src/index.ts";

const BIN = process.env.MONIO_HOST_BIN;
const SKIP: string | false = BIN ? false : "MONIO_HOST_BIN is not set: build monio-host and point it there to run this test";

function tmpRoot(): string {
  return fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "ht-"));
}
function optsFor(root: string): HostOptions {
  return {
    hostBin: BIN!,
    runtimeDir: path.join(root, "rt"),
    args: ["--synthetic", "--approve", "all", "--grant", "screen.read"],
  };
}
function alive(pid: number): boolean {
  try { process.kill(pid, 0); return true; } catch (e) { return (e as NodeJS.ErrnoException).code === "EPERM"; }
}
/** Resolves with the event payload, or rejects after `ms` (timer cleared either way). */
function nextEvent<T>(h: HostHandle, name: "restarted" | "exited", ms: number): Promise<T> {
  return new Promise<T>((resolve, reject) => {
    const timer = setTimeout(() => reject(new Error(`no ${name} event within ${ms} ms`)), ms);
    const cb = (payload: T) => { clearTimeout(timer); off(); resolve(payload); };
    const off = h.on(name, cb as never);
  });
}

test("start gives generation 1 and a working authenticated client", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    assert.equal(h.generation, 1);
    assert.equal(h.isRunning, true);
    await using c = await h.client();
    const d = await c.call("host.describe");
    assert.ok(d.methods.includes("host.describe"));
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("eight concurrent starts for one runtime dir share one child", { skip: SKIP, timeout: 30_000 }, async () => {
  const root = tmpRoot();
  // allSettled + finally: a failing run must still stop every child it started, or the process never exits.
  const results = await Promise.allSettled(Array.from({ length: 8 }, () => HostHandle.start(optsFor(root))));
  const hs = results.flatMap((r) => (r.status === "fulfilled" ? [r.value] : []));
  try {
    assert.ok(results.every((r) => r.status === "fulfilled"), "all eight starts succeed");
    assert.equal(new Set(hs.map((h) => h.pid)).size, 1, "exactly one host process");
    assert.ok(hs.every((h) => h.generation === 1));
    assert.ok(hs.every((h) => h === hs[0]), "every caller gets the same live handle");
  } finally {
    await Promise.allSettled([...new Set(hs)].map((h) => h.stop()));
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("restart bumps the generation, old client fails, new client works, restarted fires once, no exited", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  const restarted: number[] = [];
  let exited = 0;
  h.on("restarted", (g: number) => restarted.push(g));
  h.on("exited", () => { exited++; });
  try {
    const old = await h.client();
    await old.call("host.describe");
    assert.equal(await h.restart(), 2);
    assert.equal(h.generation, 2);
    await assert.rejects(old.call("host.describe"), "a client connected before restart must fail its next call");
    await using fresh = await h.client();
    assert.ok((await fresh.call("host.describe")).methods.includes("host.describe"));
    assert.deepEqual(restarted, [2], "restarted fired exactly once");
    assert.equal(exited, 0, "a restart this handle started is not an exit");
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("stop is idempotent; the next use reports notRunning; no exited event for our own stop", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  let exited = 0;
  h.on("exited", () => { exited++; });
  const pid = h.pid;
  try {
    await h.stop();
    await h.stop();
    assert.equal(h.isRunning, false);
    await assert.rejects(h.client(), (e: unknown) => e instanceof HostError && e.kind === "notRunning");
    assert.equal(alive(pid), false, "the child is gone after stop");
    assert.equal(exited, 0);
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("kill -9 of the host is detected as exited within 3 s", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    const ev = nextEvent<HostExitStatus>(h, "exited", 3000);
    process.kill(h.pid, "SIGKILL");
    const got = await ev;
    assert.equal(got.signal, "SIGKILL");
    assert.equal(h.isRunning, false);
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("dispose kills the child and leaves no process behind", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  const pid = h.pid;
  let exited = 0;
  h.on("exited", () => { exited++; });
  try {
    await h[Symbol.asyncDispose]();
    assert.equal(alive(pid), false, "no host process may outlive dispose");
    assert.equal(h.isRunning, false);
    assert.equal(exited, 0, "dispose is our own kill, not an exit");
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("missing binary is a typed spawn error, not a crash", { skip: SKIP }, async () => {
  const root = tmpRoot();
  try {
    await assert.rejects(
      HostHandle.start({ hostBin: path.join(root, "no-such-monio-host"), runtimeDir: path.join(root, "rt") }),
      (e: unknown) => e instanceof HostError && e.kind === "spawn",
    );
  } finally {
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("the token is never in the child's argv", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    const args = execFileSync("ps", ["-o", "args=", "-p", String(h.pid)], { encoding: "utf8" });
    assert.ok(args.includes("--token-fd 3"), `the real child was inspected: ${args}`);
    // The token is 32 random bytes (64 hex digits). No such run may appear in the child's argv.
    assert.doesNotMatch(args, /[0-9a-f]{64}/, "token must not appear in argv");
    assert.equal(fs.existsSync(path.join(root, "rt", "host.token")), false, "no token file with --token-fd");
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("the error code union includes the record and trajectory codes added in R2 and R7", () => {
  for (const c of ["conflict", "internal", "unsupported", "notAuthorized", "stopped"] satisfies ErrorCode[]) {
    assert.ok((ERROR_CODES as readonly string[]).includes(c), `missing code ${c}`);
  }
  assert.equal(new Set(ERROR_CODES).size, ERROR_CODES.length, "no duplicate codes");
  assert.equal(ERROR_CODES.length, 20, "the host's closed code set has 20 codes");
  for (const r of ["notCompiledIn", "wrongState", "alreadyRecording", "limitAboveCeiling", "limitReached",
    "notSupported", "indicatorMissing", "storageUnavailable", "consentNeeded", "alreadyActive"]) {
    assert.ok((ERROR_REASONS as readonly string[]).includes(r), `missing reason ${r}`);
  }
});

test("a real refusal from a host without the record group parses into a typed MonioError", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using c = await h.client();
    await assert.rejects(c.call("record.start", {}), (e: unknown) =>
      e instanceof MonioError && e.code === "unsupported" && e.reason === "notCompiledIn" && e.stage.length > 0);
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
