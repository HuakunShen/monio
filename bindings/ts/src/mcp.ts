// Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0) in front of a running monio-host.
// Read-only: it can list the windows the host has approved and read one frame of one. No input injection, no
// camera, no microphone, no recording. Authority is the host's own session grants; this process never widens them.
// usage: node src/mcp.ts --runtime-dir DIR [--http [PORT]]   (or env MONIO_HOST_DIR)
// stdio by default. --http serves POST /mcp (Streamable-HTTP style, JSON replies) on 127.0.0.1 only, behind a random bearer
// token printed once on stderr; wrong Host or any Origin header is refused (DNS-rebinding / browser-page defence).
import readline from "node:readline";
import http from "node:http";
import crypto from "node:crypto";
import { MonioClient } from "./index.ts";

const dir = (() => { const i = process.argv.indexOf("--runtime-dir"); return i > 0 ? process.argv[i + 1] : process.env.MONIO_HOST_DIR; })();
if (!dir) { process.stderr.write("usage: mcp.ts --runtime-dir DIR\n"); process.exit(2); }

const TOOLS = [
  { name: "monio_list_targets", description: "List the windows this monio host has approved for reading.", inputSchema: { type: "object", properties: {}, additionalProperties: false } },
  { name: "monio_read_frame", description: "Read one current frame of an approved window. Returns an image.", inputSchema: { type: "object", properties: { target: { type: "string", description: "target id from monio_list_targets" } }, required: ["target"], additionalProperties: false } },
];

let client: MonioClient | undefined;
async function conn(): Promise<MonioClient> {
  if (!client) { client = await MonioClient.connect({ runtimeDir: dir!, name: "mcp" }); await client.openSession(); }
  return client;
}
type Content = { type: "text"; text: string } | { type: "image"; data: string; mimeType: string };
async function callTool(name: string, args: any): Promise<{ content: Content[]; isError?: boolean }> {
  try {
    const c = await conn();
    if (name === "monio_list_targets") return { content: [{ type: "text", text: JSON.stringify(await c.targets()) }] };
    if (name === "monio_read_frame") {
      if (typeof args?.target !== "string") throw new Error("target is required");
      await c.pick(args.target);
      await using sub = await c.subscribe(args.target, { maxFps: 5 });
      const f = await sub.next({ timeoutMs: 3000 });
      const mime = f.format.startsWith("image/") ? f.format : "application/octet-stream";
      return { content: [{ type: "image", data: Buffer.from(f.payload).toString("base64"), mimeType: mime }, { type: "text", text: `${f.pixelSize[0]}x${f.pixelSize[1]} ${f.format} seq=${f.seq}` }] };
    }
    return { content: [{ type: "text", text: `unknown tool ${name}` }], isError: true };
  } catch (e) {
    return { content: [{ type: "text", text: String((e as Error).message ?? e) }], isError: true };
  }
}

async function handle(m: any): Promise<object | undefined> {
  if (m?.id === undefined) return undefined; // notification
  const ok = (result: object) => ({ jsonrpc: "2.0", id: m.id, result });
  const err = (code: number, message: string) => ({ jsonrpc: "2.0", id: m.id, error: { code, message } });
  switch (m.method) {
    case "initialize": return ok({ protocolVersion: m.params?.protocolVersion ?? "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "monio-mcp", version: "0.0.1" } });
    case "ping": return ok({});
    case "tools/list": return ok({ tools: TOOLS });
    case "tools/call": return ok(await callTool(m.params?.name, m.params?.arguments));
    default: return err(-32601, `method not found: ${m.method}`);
  }
}

const hi = process.argv.indexOf("--http");
if (hi > 0) {
  const port = Number(process.argv[hi + 1]) || 0;
  const token = crypto.randomBytes(32).toString("hex");
  const server = http.createServer(async (req, res) => {
    const deny = (code: number, msg: string) => { res.writeHead(code, { "content-type": "text/plain" }); res.end(msg); };
    const addr = server.address() as { port: number };
    if (req.headers.origin !== undefined) return deny(403, "origin not allowed");
    if (req.headers.host !== `127.0.0.1:${addr.port}` && req.headers.host !== `localhost:${addr.port}`) return deny(403, "bad host");
    const given = Buffer.from(String(req.headers.authorization ?? ""));
    const want = Buffer.from(`Bearer ${token}`);
    if (given.length !== want.length || !crypto.timingSafeEqual(given, want)) return deny(401, "unauthorized");
    if (req.method !== "POST" || req.url !== "/mcp") return deny(404, "POST /mcp only");
    const chunks: Buffer[] = []; let n = 0;
    for await (const c of req) { n += c.length; if (n > 1 << 20) return deny(413, "too large"); chunks.push(c as Buffer); }
    let m: any; try { m = JSON.parse(Buffer.concat(chunks).toString()); } catch { return deny(400, "parse error"); }
    const out = await handle(m);
    if (!out) { res.writeHead(202); return res.end(); }
    res.writeHead(200, { "content-type": "application/json" }); res.end(JSON.stringify(out));
  });
  server.listen(port, "127.0.0.1", () => {
    const p = (server.address() as { port: number }).port;
    process.stderr.write(`monio-mcp http ready url=http://127.0.0.1:${p}/mcp token=${token}\n`);
  });
} else {
  const send = (m: object) => process.stdout.write(JSON.stringify(m) + "\n");
  readline.createInterface({ input: process.stdin }).on("line", async (line) => {
    let m: any; try { m = JSON.parse(line); } catch { return send({ jsonrpc: "2.0", id: null, error: { code: -32700, message: "parse error" } }); }
    const out = await handle(m); if (out) send(out);
  });
  process.stdin.on("end", () => { client?.dispose(); process.exit(0); });
}
