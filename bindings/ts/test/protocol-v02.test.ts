// Protocol 0.2 client behaviour: hostId pinning, protocolVersion at session.open, typed hostRestarted and
// versionMismatch, unknownCapability decoding. Real-host tests need MONIO_HOST_BIN (skipped with a message otherwise);
// the scripted-host tests answer the handshake themselves and need nothing.
import { test } from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import { HostHandle, MonioClient, MonioError, ERROR_REASONS, type HostOptions } from "../src/index.ts";

const BIN = process.env.MONIO_HOST_BIN;
const SKIP: string | false = BIN ? false : "MONIO_HOST_BIN is not set: build monio-host and point it there to run this test";
const SCRIPT_EPOCH = "feedfacefeedface";
const SERVER_NONCE = "scripted-server-nonce";
const SCRIPT_TOKEN = "scripted-token-0123456789abcdef";

function tmpRoot(prefix = "p2-"): string {
  return fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), prefix));
}
function optsFor(root: string): HostOptions {
  return { hostBin: BIN!, runtimeDir: path.join(root, "rt"), args: ["--synthetic", "--approve", "all", "--grant", "screen.read"] };
}
/** The host's HMAC proof (must match monio-native-core `proof`). */
function proof(token: string, label: string, parts: string[]): string {
  const h = crypto.createHmac("sha256", token);
  for (const p of [label, ...parts]) {
    const b = Buffer.from(p, "utf8");
    const len = Buffer.alloc(4); len.writeUInt32BE(b.length);
    h.update(len); h.update(b);
  }
  return h.digest("hex");
}

interface Scripted { dir: string; opens: Record<string, unknown>[]; close(): Promise<void> }

/**
 * A scripted host on a private unix socket: answers `host.challenge` and `host.hello` with `hello` (plus the
 * proof and hostEpoch), records every `session.open` params object, and refuses it with `openError` when given.
 */
async function scriptedHost(hello: Record<string, unknown>, openError?: Record<string, unknown>): Promise<Scripted> {
  const dir = tmpRoot("ps-");
  fs.chmodSync(dir, 0o700);
  fs.writeFileSync(path.join(dir, "host.token"), SCRIPT_TOKEN, { mode: 0o600 });
  const opens: Record<string, unknown>[] = [];
  const sockets = new Set<net.Socket>();
  const server = net.createServer((sock) => {
    let buf = Buffer.alloc(0);
    sockets.add(sock);
    sock.on("close", () => sockets.delete(sock));
    sock.on("error", () => {});
    sock.on("data", (d: Buffer) => {
      buf = Buffer.concat([buf, d]);
      while (buf.length >= 4 && buf.length >= 4 + buf.readUInt32BE(0)) {
        const n = buf.readUInt32BE(0);
        const msg = JSON.parse(buf.subarray(4, 4 + n).toString("utf8"));
        buf = buf.subarray(4 + n);
        const reply: Record<string, unknown> = { jsonrpc: "2.0", id: msg.id };
        if (msg.method === "host.challenge") reply.result = { serverNonce: SERVER_NONCE };
        else if (msg.method === "host.hello") {
          const epoch = SCRIPT_EPOCH;
          reply.result = { ...hello, hostEpoch: epoch, features: ["capture.simulated"],
            hostProof: proof(SCRIPT_TOKEN, "host", [msg.params.clientNonce, SERVER_NONCE, epoch]) };
        } else if (msg.method === "session.open") {
          opens.push(msg.params);
          reply.error = openError
            ? { code: -32000, message: "refused", data: openError }
            : undefined;
          if (!openError) reply.result = { session: `${SCRIPT_EPOCH}.scripted` };
        } else reply.error = { code: -32601, message: "unknown", data: { code: "unsupported", stage: msg.method, message: "unknown", retryable: false } };
        const body = Buffer.from(JSON.stringify(reply));
        const head = Buffer.alloc(4); head.writeUInt32BE(body.length);
        sock.write(Buffer.concat([head, body]));
      }
    });
  });
  await new Promise<void>((res) => server.listen(path.join(dir, "host.sock"), () => res()));
  fs.chmodSync(path.join(dir, "host.sock"), 0o600);
  return {
    dir, opens,
    close: () => new Promise<void>((res) => {
      for (const s of sockets) s.destroy(); // a client that did not dispose must not keep the server open
      server.close(() => res());
    }),
  };
}

const CURRENT = { major: 0, minor: 2, protocolVersion: "0.2", minClientVersion: "0.1", hostId: SCRIPT_EPOCH,
  limits: { maxFrameBytes: 262144, maxSubscriptionsPerSession: 8, maxInFlightReads: 1 } };

/** Validator for assert.rejects: the error must be the typed `stopped` + `hostRestarted` refusal. */
function assertHostRestarted(e: unknown): true {
  assert.ok(e instanceof MonioError, `expected a typed MonioError, got ${String(e)}`);
  assert.equal(e.code, "stopped");
  assert.equal(e.reason, "hostRestarted");
  return true;
}

test("hostId is stable within one host and hostVersion is exposed", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    await using a = await h.client("p2a");
    await using b = await h.client("p2b");
    assert.match(a.hostId, /^[0-9a-f]{16}$/);
    assert.equal(a.hostId, b.hostId);
    assert.equal(a.hostVersion, "0.3");
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("openSession sends the pinned hostId and protocolVersion 0.3", async () => {
  const s = await scriptedHost(CURRENT);
  try {
    await using c = await MonioClient.connect({ runtimeDir: s.dir, name: "p2-open", token: SCRIPT_TOKEN });
    assert.equal(c.hostId, SCRIPT_EPOCH);
    await c.openSession();
    assert.equal(s.opens.length, 1);
    assert.equal(s.opens[0].hostId, SCRIPT_EPOCH);
    assert.equal(s.opens[0].protocolVersion, "0.3");
    // A6.2: against a 0.2 host lacking data.attach.connKey.v1, openDataChannel refuses locally.
    await assert.rejects(c.openDataChannel("sub-1"), (e: unknown) =>
      e instanceof MonioError && e.code === "unsupported" && e.reason === "versionMismatch");
  } finally {
    await s.close();
    fs.rmSync(s.dir, { recursive: true, force: true });
  }
});

test("a host that needs a newer client is refused locally, before any session", async () => {
  const s = await scriptedHost({ ...CURRENT, minClientVersion: "0.4", protocolVersion: "0.4", minor: 4 });
  try {
    await assert.rejects(MonioClient.connect({ runtimeDir: s.dir, name: "p2-future", token: SCRIPT_TOKEN }), (e: unknown) =>
      e instanceof MonioError && e.code === "unsupported" && e.reason === "versionMismatch");
    assert.equal(s.opens.length, 0, "no session.open may reach a host that needs a newer client");
  } finally {
    await s.close();
    fs.rmSync(s.dir, { recursive: true, force: true });
  }
});

test("a host that needs a new major version is refused locally too", async () => {
  const s = await scriptedHost({ ...CURRENT, minClientVersion: "1.0" });
  try {
    await assert.rejects(MonioClient.connect({ runtimeDir: s.dir, name: "p2-major", token: SCRIPT_TOKEN }), (e: unknown) =>
      e instanceof MonioError && e.reason === "versionMismatch");
  } finally {
    await s.close();
    fs.rmSync(s.dir, { recursive: true, force: true });
  }
});

test("an older host without hostId pins its hostEpoch", async () => {
  const s = await scriptedHost({ major: 0, minor: 1, limits: CURRENT.limits });
  try {
    await using c = await MonioClient.connect({ runtimeDir: s.dir, name: "p2-old", token: SCRIPT_TOKEN });
    assert.equal(c.hostId, SCRIPT_EPOCH);
  } finally {
    await s.close();
    fs.rmSync(s.dir, { recursive: true, force: true });
  }
});

test("an unknownCapability refusal is decoded into the typed reason", async () => {
  const s = await scriptedHost(CURRENT, { code: "unsupported", stage: "session.open", message: "denied",
    retryable: false, reason: "unknownCapability", effect: "none" });
  try {
    await using c = await MonioClient.connect({ runtimeDir: s.dir, name: "p2-cap", token: SCRIPT_TOKEN });
    await assert.rejects(c.call("session.open", { purpose: "preview", request: ["future.capability"] }), (e: unknown) =>
      e instanceof MonioError && e.code === "unsupported" && e.reason === "unknownCapability");
  } finally {
    await s.close();
    fs.rmSync(s.dir, { recursive: true, force: true });
  }
});

test("the reason list names hostRestarted, versionMismatch and unknownCapability", () => {
  for (const r of ["hostRestarted", "versionMismatch", "unknownCapability"]) {
    assert.ok((ERROR_REASONS as readonly string[]).includes(r), `missing reason ${r}`);
  }
});

test("a client pinned to an earlier host id is refused with hostRestarted", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    const old = await h.client("p2-pin-old");
    const pinned = old.hostId;
    old.dispose();
    await h.restart();
    await assert.rejects(h.client("p2-pin-new", { expectedHostId: pinned }), assertHostRestarted);
    await using fresh = await h.client("p2-pin-fresh");
    assert.notEqual(fresh.hostId, pinned);
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});

test("a session minted by an earlier host is refused by the new host with hostRestarted", { skip: SKIP }, async () => {
  const rootA = tmpRoot();
  const rootB = tmpRoot();
  const a = await HostHandle.start(optsFor(rootA));
  const b = await HostHandle.start(optsFor(rootB));
  try {
    await using ca = await a.client("p2-s-a");
    const session = await ca.openSession();
    await using cb = await b.client("p2-s-b");
    assert.notEqual(cb.hostId, ca.hostId);
    await assert.rejects(cb.call("session.stop", { session }), assertHostRestarted);
  } finally {
    await a.stop();
    await b.stop();
    fs.rmSync(rootA, { recursive: true, force: true });
    fs.rmSync(rootB, { recursive: true, force: true });
  }
});

test("restart invalidates the old client with a typed hostRestarted and gives a new hostId", { skip: SKIP }, async () => {
  const root = tmpRoot();
  const h = await HostHandle.start(optsFor(root));
  try {
    const old = await h.client("p2-r-old");
    const before = old.hostId;
    assert.equal(await h.restart(), 2);
    await assert.rejects(old.call("host.describe"), assertHostRestarted);
    await assert.rejects(old.openSession(), assertHostRestarted);
    await using fresh = await h.client("p2-r-new");
    assert.notEqual(fresh.hostId, before, "a restarted host is a new process with a new hostId");
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
