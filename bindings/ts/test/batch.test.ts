// G11 batch.run TS client wrapper against a REAL monio-host child (SIMULATED provider via --synthetic).
// Needs MONIO_HOST_BIN=/path/to/monio-host (default build without the `record` feature); skipped when unset.
import { test } from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { HostHandle, MonioError, ERROR_REASONS, type HostOptions } from "../src/index.ts";

const BIN = process.env.MONIO_HOST_BIN;
const SKIP: string | false = BIN ? false : "MONIO_HOST_BIN is not set: build monio-host and point it there to run this test";

function tmpRoot(): string {
  return fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "bt-"));
}

function optsFor(root: string): HostOptions {
  return {
    hostBin: BIN!,
    runtimeDir: path.join(root, "rt"),
    args: ["--synthetic", "--approve", "all", "--grant", "screen.read"],
  };
}

function targetId(res: unknown, index = 0): string {
  assert.ok(typeof res === "object" && res !== null && "targets" in res);
  const targets = (res as { targets: unknown }).targets;
  assert.ok(Array.isArray(targets) && targets.length > index);
  const first = targets[index];
  assert.ok(typeof first === "object" && first !== null && "target" in first && typeof first.target === "string");
  return first.target;
}

test("ERROR_REASONS includes the G11 batch reasons", () => {
  for (const r of ["tooManySteps", "nestedBatch", "notBatchable", "batchResultTooLarge"]) {
    assert.ok((ERROR_REASONS as readonly string[]).includes(r), `missing reason ${r}`);
  }
});

test("batch runs steps in order and carries session state", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using c = await h.client("ts-batch-ok");
    await c.openSession();
    const targets = await c.targets();
    assert.ok(targets.length > 0);
    const res = await c.batch([
      { method: "targets.list" },
      { method: "permissions.check", params: {} },
      { method: "targets.pick", params: { target: targets[0]!.target } },
    ]);
    assert.equal(res.stopOnError, true);
    assert.equal(res.stoppedAt, null);
    assert.equal(res.steps.length, 3);
    assert.ok(res.steps.every((s) => s.ok));
    assert.equal(targetId(res.steps[0]!.ok ? res.steps[0]!.result : null), targets[0]!.target);
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("batch stopOnError stops on failure and matches single-call MonioError parity", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using c = await h.client("ts-batch-parity");
    await c.openSession();
    const aloneRecord = await c.call("record.start", {}).catch((e: unknown) => e);
    assert.ok(aloneRecord instanceof MonioError);
    const aloneAudio = await c.call("audio.subscribe", {}).catch((e: unknown) => e);
    assert.ok(aloneAudio instanceof MonioError);

    const r1 = await c.batch([
      { method: "targets.list" },
      { method: "record.start" },
      { method: "permissions.check" },
    ]);
    assert.equal(r1.stopOnError, true);
    assert.equal(r1.stoppedAt, 1);
    assert.equal(r1.steps.length, 2, "step after failure must not run");
    assert.equal(r1.steps[0]!.ok, true);
    assert.equal(r1.steps[1]!.ok, false);
    if (!r1.steps[1]!.ok) {
      assert.equal(r1.steps[1]!.error.code, "unsupported");
      assert.equal(r1.steps[1]!.error.reason, "notCompiledIn");
      assert.equal(r1.steps[1]!.error.code, aloneRecord.code);
      assert.equal(r1.steps[1]!.error.reason, aloneRecord.reason);
      assert.equal(r1.steps[1]!.error.stage, aloneRecord.stage);
    }

    const r2 = await c.batch([
      { method: "targets.list" },
      { method: "audio.subscribe" },
      { method: "permissions.check" },
    ]);
    assert.equal(r2.stoppedAt, 1);
    assert.equal(r2.steps.length, 2);
    assert.equal(r2.steps[1]!.ok, false);
    if (!r2.steps[1]!.ok) {
      assert.equal(r2.steps[1]!.error.code, "notAuthorized");
      assert.equal(r2.steps[1]!.error.code, aloneAudio.code);
      assert.equal(r2.steps[1]!.error.reason, aloneAudio.reason);
      assert.equal(r2.steps[1]!.error.stage, aloneAudio.stage);
    }
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("batch continues past failures when stopOnError is false", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using c = await h.client("ts-batch-cont");
    await c.openSession();
    const res = await c.batch(
      [
        { method: "targets.list" },
        { method: "audio.subscribe" },
        { method: "permissions.check" },
      ],
      { stopOnError: false },
    );
    assert.equal(res.stopOnError, false);
    assert.equal(res.stoppedAt, null);
    assert.equal(res.steps.length, 3);
    assert.equal(res.steps[0]!.ok, true);
    assert.equal(res.steps[1]!.ok, false);
    assert.equal(res.steps[2]!.ok, true);
    if (!res.steps[1]!.ok) {
      assert.equal(res.steps[1]!.error.code, "notAuthorized");
    }
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("batch enforces maxSteps, rejects nested batch.run, and blocks session.stop", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using c = await h.client("ts-batch-refusals");
    await c.openSession();
    await assert.rejects(
      c.batch([{ method: "targets.list" }, { method: "targets.list" }], { maxSteps: 1 }),
      (e: unknown) => e instanceof MonioError && e.code === "resourceLimit" && e.reason === "tooManySteps",
    );

    const res = await c.batch(
      [
        { method: "batch.run", params: { steps: [{ method: "targets.list" }] } },
        { method: "session.stop" },
        { method: "targets.list" },
      ],
      { stopOnError: false },
    );
    assert.equal(res.stoppedAt, null);
    assert.equal(res.steps.length, 3);
    assert.equal(res.steps[0]!.ok, false);
    if (!res.steps[0]!.ok) {
      assert.equal(res.steps[0]!.error.code, "badRequest");
      assert.equal(res.steps[0]!.error.reason, "nestedBatch");
    }
    assert.equal(res.steps[1]!.ok, false);
    if (!res.steps[1]!.ok) {
      assert.equal(res.steps[1]!.error.code, "badRequest");
      assert.equal(res.steps[1]!.error.reason, "notBatchable");
    }
    assert.equal(res.steps[2]!.ok, true, "session must still be open");
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("batch rejects with hostRestarted on a client invalidated by HostHandle.restart()", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    const old = await h.client("ts-batch-old");
    await old.openSession();
    await h.restart();
    await assert.rejects(
      old.batch([{ method: "targets.list" }]),
      (e: unknown) => e instanceof MonioError && e.code === "stopped" && e.reason === "hostRestarted",
    );
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
