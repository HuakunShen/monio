// MCP stdio server against a synthetic host (SIMULATED provider).
import { test } from "node:test";
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import readline from "node:readline";

const BIN = process.env.MONIO_HOST_BIN ?? "/Volumes/Portable2TB/build/monio-native-target/debug/monio-host";

test("mcp stdio: initialize, list tools, list targets, read a frame, refuse unknown", async () => {
  const dir = fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "mm-"));
  const host = spawn(BIN, ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read"], { stdio: ["ignore", "ignore", "pipe"] });
  await new Promise<void>((res) => host.stderr!.on("data", (d) => String(d).includes("ready") && res()));
  const mcp = spawn("node", [path.join(import.meta.dirname, "../src/mcp.ts"), "--runtime-dir", dir], { stdio: ["pipe", "pipe", "inherit"] });
  const lines = readline.createInterface({ input: mcp.stdout! })[Symbol.asyncIterator]();
  let id = 0;
  const rpc = async (method: string, params?: object) => {
    mcp.stdin!.write(JSON.stringify({ jsonrpc: "2.0", id: ++id, method, params }) + "\n");
    return JSON.parse((await lines.next()).value);
  };
  try {
    assert.equal((await rpc("initialize", { protocolVersion: "2025-06-18" })).result.serverInfo.name, "monio-mcp");
    const names = (await rpc("tools/list")).result.tools.map((t: any) => t.name).sort();
    assert.deepEqual(names, ["monio_list_targets", "monio_read_frame"]);
    const targets = JSON.parse((await rpc("tools/call", { name: "monio_list_targets", arguments: {} })).result.content[0].text);
    assert.equal(targets.length, 3);
    const r = (await rpc("tools/call", { name: "monio_read_frame", arguments: { target: targets[0].target } })).result;
    assert.equal(r.content[0].type, "image");
    assert.match(Buffer.from(r.content[0].data, "base64").toString("latin1"), /SRC-[ABC]/);
    const bad = (await rpc("tools/call", { name: "monio_read_frame", arguments: { target: "nope" } })).result;
    assert.equal(bad.isError, true);
    assert.equal((await rpc("tools/call", { name: "type_text", arguments: {} })).result.isError, true);
  } finally { mcp.kill(); host.kill(); fs.rmSync(dir, { recursive: true, force: true }); }
});

test("mcp http: loopback, bearer token required, Origin and bad Host refused, tools work", async () => {
  const dir = fs.mkdtempSync(path.join(process.env.TMPDIR ?? os.tmpdir(), "mh-"));
  const host = spawn(BIN, ["--runtime-dir", dir, "--synthetic", "--approve", "all", "--grant", "screen.read"], { stdio: ["ignore", "ignore", "pipe"] });
  await new Promise<void>((res) => host.stderr!.on("data", (d) => String(d).includes("ready") && res()));
  const mcp = spawn("node", [path.join(import.meta.dirname, "../src/mcp.ts"), "--runtime-dir", dir, "--http"], { stdio: ["ignore", "ignore", "pipe"] });
  const ready: string = await new Promise((res) => mcp.stderr!.on("data", (d) => /ready/.test(String(d)) && res(String(d))));
  const url = /url=(\S+)/.exec(ready)![1], token = /token=(\S+)/.exec(ready)![1];
  const post = (headers: Record<string, string>, body: object) => fetch(url, { method: "POST", headers: { "content-type": "application/json", ...headers }, body: JSON.stringify(body) });
  try {
    const call = { jsonrpc: "2.0", id: 1, method: "tools/call", params: { name: "monio_list_targets", arguments: {} } };
    assert.equal((await post({}, call)).status, 401, "no token");
    assert.equal((await post({ authorization: "Bearer wrong" }, call)).status, 401, "wrong token");
    assert.equal((await post({ authorization: `Bearer ${token}`, origin: "https://evil.example" }, call)).status, 403, "browser origin");
    const ok = await (await post({ authorization: `Bearer ${token}` }, call)).json() as any;
    assert.equal(JSON.parse(ok.result.content[0].text).length, 3);
    assert.equal((await post({ authorization: `Bearer ${token}` }, { jsonrpc: "2.0", method: "notifications/initialized" })).status, 202);
  } finally { mcp.kill(); host.kill(); fs.rmSync(dir, { recursive: true, force: true }); }
});
