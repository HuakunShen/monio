// Minimal MCP server over stdio (newline-delimited JSON-RPC 2.0) in front of a running monio-host.
// Read-only: it can list the windows the host has approved and read one frame of one. No input injection, no
// camera, no microphone, no recording. Authority is the host's own session grants; this process never widens them.
// usage: node src/mcp.ts --runtime-dir DIR        (or env MONIO_HOST_DIR)
import readline from "node:readline";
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

const send = (m: object) => process.stdout.write(JSON.stringify({ jsonrpc: "2.0", ...m }) + "\n");
readline.createInterface({ input: process.stdin }).on("line", async (line) => {
  let m: any; try { m = JSON.parse(line); } catch { return send({ id: null, error: { code: -32700, message: "parse error" } }); }
  if (m.id === undefined) return; // notification
  switch (m.method) {
    case "initialize": return send({ id: m.id, result: { protocolVersion: m.params?.protocolVersion ?? "2025-06-18", capabilities: { tools: {} }, serverInfo: { name: "monio-mcp", version: "0.0.1" } } });
    case "ping": return send({ id: m.id, result: {} });
    case "tools/list": return send({ id: m.id, result: { tools: TOOLS } });
    case "tools/call": return send({ id: m.id, result: await callTool(m.params?.name, m.params?.arguments) });
    default: return send({ id: m.id, error: { code: -32601, message: `method not found: ${m.method}` } });
  }
});
process.stdin.on("end", () => { client?.dispose(); process.exit(0); });
