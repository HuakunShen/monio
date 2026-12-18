// G11 batch.script TS client wrapper tests: `parseScriptResult` + local scripted Unix socket host.
// Runs without MONIO_HOST_BIN.
import { test } from "node:test";
import assert from "node:assert/strict";
import crypto from "node:crypto";
import fs from "node:fs";
import net from "node:net";
import os from "node:os";
import path from "node:path";
import {
  HostHandle,
  MonioClient,
  MonioError,
  parseScriptResult,
  type HostOptions,
  type ScriptOp,
} from "../src/index.ts";

const HOST_BIN = process.env.MONIO_HOST_BIN;
const SKIP_REAL_HOST: string | false = HOST_BIN
  ? false
  : "MONIO_HOST_BIN is not set: build monio-host and point it there to run real-host script tests";

const SCRIPT_EPOCH = "feedfacefeedface";
const SERVER_NONCE = "scripted-server-nonce";
const SCRIPT_TOKEN = "scripted-token-0123456789abcdef";

function tmpRoot(prefix = "sc-"): string {
  return fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), prefix));
}

function isRecord(v: unknown): v is Record<string, unknown> {
  return typeof v === "object" && v !== null && !Array.isArray(v);
}

/** HMAC proof matching `monio-native-core::protocol::proof`. */
function proof(token: string, label: string, parts: string[]): string {
  const h = crypto.createHmac("sha256", token);
  for (const p of [label, ...parts]) {
    const b = Buffer.from(p, "utf8");
    const len = Buffer.alloc(4);
    len.writeUInt32BE(b.length);
    h.update(len);
    h.update(b);
  }
  return h.digest("hex");
}

type ScriptReplySpec =
  | { kind: "result"; value: unknown }
  | { kind: "error"; data: Record<string, unknown> };

interface ScriptedServer {
  dir: string;
  scriptCalls: Record<string, unknown>[];
  close(): Promise<void>;
}

async function scriptedScriptHost(
  onScript: (params: Record<string, unknown>) => ScriptReplySpec,
): Promise<ScriptedServer> {
  const dir = tmpRoot();
  fs.chmodSync(dir, 0o700);
  fs.writeFileSync(path.join(dir, "host.token"), SCRIPT_TOKEN, { mode: 0o600 });
  const scriptCalls: Record<string, unknown>[] = [];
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
        const parsed: unknown = JSON.parse(buf.subarray(4, 4 + n).toString("utf8"));
        buf = buf.subarray(4 + n);
        if (!isRecord(parsed)) continue;
        const id = parsed.id;
        const method = typeof parsed.method === "string" ? parsed.method : "";
        const params = isRecord(parsed.params) ? parsed.params : {};
        const reply: Record<string, unknown> = { jsonrpc: "2.0", id };

        if (method === "host.challenge") {
          reply.result = { serverNonce: SERVER_NONCE };
        } else if (method === "host.hello") {
          const clientNonce = typeof params.clientNonce === "string" ? params.clientNonce : "";
          reply.result = {
            major: 0,
            minor: 2,
            protocolVersion: "0.2",
            minClientVersion: "0.1",
            hostId: SCRIPT_EPOCH,
            hostEpoch: SCRIPT_EPOCH,
            features: ["capture.simulated"],
            limits: { maxFrameBytes: 262144, maxSubscriptionsPerSession: 8, maxInFlightReads: 1 },
            hostProof: proof(SCRIPT_TOKEN, "host", [clientNonce, SERVER_NONCE, SCRIPT_EPOCH]),
          };
        } else if (method === "session.open") {
          reply.result = { session: `${SCRIPT_EPOCH}.scripted`, granted: ["metadata.list", "target.select"] };
        } else if (method === "batch.script") {
          scriptCalls.push(params);
          const out = onScript(params);
          if (out.kind === "result") {
            reply.result = out.value;
          } else {
            reply.error = { code: -32000, message: String(out.data.message ?? "script error"), data: out.data };
          }
        } else {
          reply.error = {
            code: -32601,
            message: "unknown",
            data: { code: "unsupported", stage: method, message: "unknown", retryable: false, correlationId: "", effect: "none" },
          };
        }

        const body = Buffer.from(JSON.stringify(reply));
        const head = Buffer.alloc(4);
        head.writeUInt32BE(body.length);
        sock.write(Buffer.concat([head, body]));
      }
    });
  });

  await new Promise<void>((res) => server.listen(path.join(dir, "host.sock"), () => res()));
  fs.chmodSync(path.join(dir, "host.sock"), 0o600);

  return {
    dir,
    scriptCalls,
    close: () =>
      new Promise<void>((res) => {
        for (const s of sockets) s.destroy();
        server.close(() => res());
      }),
  };
}

test("parseScriptResult validates and decodes ok and error steps", () => {
  const parsed = parseScriptResult({
    steps: [
      { ok: true, method: "targets.list", result: { targets: ["t1"] }, saveAs: "listed" },
      {
        ok: false,
        method: "audio.subscribe",
        saveAs: "sub",
        error: {
          code: "notAuthorized",
          stage: "audio.subscribe",
          message: "missing grant",
          retryable: false,
          nextAction: null,
          correlationId: "abc123",
          effect: "none",
          reason: "notGranted",
        },
      },
    ],
    vars: { listed: { targets: ["t1"] } },
    executedCalls: 2,
    stoppedAt: 1,
    stopOnError: true,
  });

  assert.equal(parsed.executedCalls, 2);
  assert.equal(parsed.stoppedAt, 1);
  assert.equal(parsed.stopOnError, true);
  assert.deepEqual(parsed.vars, { listed: { targets: ["t1"] } });
  assert.equal(parsed.steps.length, 2);

  const first = parsed.steps[0];
  assert.ok(first);
  assert.equal(first.ok, true);
  assert.equal(first.method, "targets.list");
  assert.equal(first.saveAs, "listed");
  if (first.ok) {
    assert.deepEqual(first.result, { targets: ["t1"] });
  }

  const second = parsed.steps[1];
  assert.ok(second);
  assert.equal(second.ok, false);
  assert.equal(second.method, "audio.subscribe");
  assert.equal(second.saveAs, "sub");
  if (!second.ok) {
    assert.ok(second.error instanceof MonioError);
    assert.equal(second.error.code, "notAuthorized");
    assert.equal(second.error.reason, "notGranted");
    assert.equal(second.error.correlationId, "abc123");
  }
});

test("parseScriptResult rejects malformed replies", () => {
  const badReplies: unknown[] = [
    null,
    [],
    {},
    { steps: [], vars: {}, executedCalls: -1, stoppedAt: null, stopOnError: true },
    { steps: [], vars: [], executedCalls: 0, stoppedAt: null, stopOnError: true },
    { steps: [], vars: {}, executedCalls: 0, stoppedAt: 1.5, stopOnError: true },
    { steps: [], vars: {}, executedCalls: 0, stoppedAt: null, stopOnError: "true" },
    { steps: [{ ok: true }], vars: {}, executedCalls: 1, stoppedAt: null, stopOnError: true },
    { steps: [{ ok: true, method: "x", saveAs: 123 }], vars: {}, executedCalls: 1, stoppedAt: null, stopOnError: true },
    {
      steps: [{ ok: false, method: "x", error: { code: "notARealCode", stage: "x", message: "m", retryable: false } }],
      vars: {},
      executedCalls: 1,
      stoppedAt: 0,
      stopOnError: true,
    },
  ];
  for (const bad of badReplies) {
    assert.throws(() => parseScriptResult(bad), /malformed batch\.script reply/);
  }
});

test("runScript serializes call/if/repeat ops and decodes vars and step results", async () => {
  const host = await scriptedScriptHost((_params) => ({
    kind: "result",
    value: {
      steps: [
        { ok: true, method: "targets.list", result: { targets: [{ target: "win-1" }] }, saveAs: "listed" },
        { ok: true, method: "targets.pick", result: { approved: true } },
        { ok: true, method: "host.health", result: { ok: true } },
        { ok: true, method: "host.health", result: { ok: true } },
      ],
      vars: { listed: { targets: [{ target: "win-1" }] } },
      executedCalls: 4,
      stoppedAt: null,
      stopOnError: false,
    },
  }));

  try {
    await using c = await MonioClient.connect({ runtimeDir: host.dir, name: "ts-script-ok", token: SCRIPT_TOKEN });
    await c.openSession();

    const ops: ScriptOp[] = [
      { op: "call", method: "targets.list", saveAs: "listed" },
      {
        op: "if",
        var: "listed.targets.0.target",
        exists: true,
        then: [{ op: "call", method: "targets.pick", params: { target: "$listed.targets.0.target" } }],
        else: [{ op: "call", method: "host.health" }],
      },
      {
        op: "repeat",
        times: 2,
        steps: [{ op: "call", method: "host.health" }],
      },
    ];

    const res = await c.runScript(ops, { stopOnError: false, maxSteps: 10 });
    assert.equal(host.scriptCalls.length, 1);
    const sent = host.scriptCalls[0];
    assert.ok(sent);
    assert.equal(sent.stopOnError, false);
    assert.equal(sent.maxSteps, 10);
    assert.deepEqual(sent.steps, ops);

    assert.equal(res.executedCalls, 4);
    assert.equal(res.stoppedAt, null);
    assert.equal(res.stopOnError, false);
    assert.equal(res.steps.length, 4);
    assert.equal(res.steps[0]?.saveAs, "listed");
    assert.deepEqual(res.vars, { listed: { targets: [{ target: "win-1" }] } });
  } finally {
    await host.close();
    fs.rmSync(host.dir, { recursive: true, force: true });
  }
});

test("runScript decodes step-level errors, whole-script RPC errors, abort signal, and hostRestarted", async () => {
  let mode: "stepErr" | "rpcErr" = "stepErr";
  const host = await scriptedScriptHost((_params) => {
    if (mode === "stepErr") {
      return {
        kind: "result",
        value: {
          steps: [
            {
              ok: false,
              method: "batch.run",
              error: {
                code: "badRequest",
                stage: "batch.script",
                message: "a batch cannot contain a batch",
                retryable: false,
                nextAction: null,
                correlationId: "c1",
                effect: "none",
                reason: "nestedBatch",
              },
            },
          ],
          vars: {},
          executedCalls: 1,
          stoppedAt: 0,
          stopOnError: true,
        },
      };
    }
    return {
      kind: "error",
      data: {
        code: "resourceLimit",
        stage: "batch.script",
        message: "too many steps",
        retryable: false,
        nextAction: null,
        correlationId: "c2",
        effect: "none",
        reason: "tooManySteps",
      },
    };
  });

  try {
    await using c = await MonioClient.connect({ runtimeDir: host.dir, name: "ts-script-err", token: SCRIPT_TOKEN });
    await c.openSession();

    const stepFail = await c.runScript([{ op: "call", method: "batch.run", params: { steps: [] } }]);
    assert.equal(stepFail.stoppedAt, 0);
    const s0 = stepFail.steps[0];
    assert.ok(s0);
    assert.equal(s0.ok, false);
    if (!s0.ok) {
      assert.equal(s0.error.code, "badRequest");
      assert.equal(s0.error.reason, "nestedBatch");
    }

    mode = "rpcErr";
    await assert.rejects(
      c.runScript([{ op: "call", method: "targets.list" }], { maxSteps: 1 }),
      (e: unknown) => e instanceof MonioError && e.code === "resourceLimit" && e.reason === "tooManySteps",
    );

    const ac = new AbortController();
    ac.abort(new Error("cancelled"));
    await assert.rejects(
      c.runScript([{ op: "call", method: "targets.list" }], { signal: ac.signal }),
      /cancelled/,
    );

    c.invalidateForRestart();
    await assert.rejects(
      c.runScript([{ op: "call", method: "targets.list" }]),
      (e: unknown) => e instanceof MonioError && e.code === "stopped" && e.reason === "hostRestarted",
    );
  } finally {
    await host.close();
    fs.rmSync(host.dir, { recursive: true, force: true });
  }
});

test("runScript executes real monio-host batch.script with saveAs, if, $var, and repeat", { skip: SKIP_REAL_HOST }, async () => {
  const root = tmpRoot("ts-rscr-");
  const opts: HostOptions = {
    hostBin: HOST_BIN!,
    runtimeDir: path.join(root, "rt"),
    args: ["--synthetic", "--approve", "all", "--grant", "screen.read,window.list"],
  };
  const h = await HostHandle.start(opts);
  try {
    await using c = await h.client("ts-real-script");
    await c.openSession(["metadata.list", "target.select", "window.list"]);
    const res = await c.runScript([
      { op: "call", method: "targets.list", saveAs: "listed" },
      {
        op: "if",
        var: "listed.targets.0.target",
        exists: true,
        then: [
          {
            op: "call",
            method: "targets.pick",
            params: { target: "$listed.targets.0.target" },
            saveAs: "picked",
          },
        ],
        else: [{ op: "call", method: "host.health" }],
      },
      {
        op: "repeat",
        times: 2,
        steps: [{ op: "call", method: "window.list" }],
      },
    ]);
    assert.equal(res.stoppedAt, null);
    assert.equal(res.executedCalls, 4);
    assert.equal(res.steps.length, 4);
    assert.ok(res.steps.every((s) => s.ok));
    const picked = res.vars.picked;
    assert.ok(isRecord(picked));
    assert.equal(typeof picked.target, "string");
    assert.equal(typeof picked.title, "string");
    if (typeof picked.title === "string") {
      assert.ok(picked.title.length > 0);
    }
  } finally {
    await h.stop();
    fs.rmSync(root, { recursive: true, force: true });
  }
});
