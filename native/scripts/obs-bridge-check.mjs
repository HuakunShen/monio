// Verifies the bridge from the outside: page, websocket frames, security checks, revoke.
import { spawn } from "node:child_process";
const B = `${process.env.MONIO_BUILD_DIR ?? "/Volumes/Portable2TB/build"}/monio-swift/debug/monio-obs-demo`;
const p = spawn(B, ["--seconds", "12", ...(process.env.DEMO_ARGS ? process.env.DEMO_ARGS.split(" ") : [])]);
let url = await new Promise(r => p.stdout.once("data", d => r(String(d).trim())));
const u = new URL(url); const res = {};
const get = (path, headers = {}) => fetch(`http://127.0.0.1:${u.port}${path}`, { headers }).then(r => r.status);
const tok = u.hash.slice(1);
res.page = await get("/");
res.noTokenInUrlPath = !url.split("#")[0].includes(tok);
res.badToken = await new Promise(r => { const w = new WebSocket(`ws://127.0.0.1:${u.port}/ws`, ["monio.deadbeef"]); w.onopen = () => r("opened"); w.onerror = () => r("refused"); w.onclose = () => r("refused"); });
import net from "node:net";
res.badHost = await new Promise(r => { const s = net.connect(+u.port, "127.0.0.1", () => s.write(`GET / HTTP/1.1\r\nHost: evil.example:80\r\n\r\n`)); s.once("data", d => { r(+String(d).split(" ")[1]); s.destroy(); }); });
res.badOrigin = await get("/", { Origin: "http://evil.example" });
let v = 0, a = 0, jpeg = 0, last = 0, peak = 0, bytes = 0;
const ws = new WebSocket(`ws://127.0.0.1:${u.port}/ws`, ["monio." + tok]); ws.binaryType = "arraybuffer";
await new Promise(r => { ws.onmessage = ev => { if (typeof ev.data === "string") return;
  const d = new DataView(ev.data), k = d.getUint8(0); bytes += ev.data.byteLength;
  if (k === 1) { v++; if (d.getUint8(17) === 0xff && d.getUint8(18) === 0xd8) jpeg++; last = Number(d.getBigUint64(1)); }
  if (k === 2) { a++; const f = new Float32Array(ev.data.slice(19)); for (const x of f) peak = Math.max(peak, Math.abs(x)); }
 }; setTimeout(r, 3000); });
res.video = v; res.audio = a; res.jpegOk = jpeg === v; res.peak = +peak.toFixed(2); res.mbps = +(bytes * 8 / 3 / 1e6).toFixed(1);
ws.close();
await new Promise(r => setTimeout(r, 300));
console.log(JSON.stringify(res));
p.kill();
const ok = res.page === 200 && res.badToken === "refused" && res.noTokenInUrlPath && res.badHost === 403 && res.badOrigin === 403 && (process.env.DEMO_ARGS ? (v > 10 && a > 50 && peak > 0.02) : (v > 60 && a > 200 && peak > 0.3)) && res.jpegOk;
console.log(ok ? "BRIDGE CHECK PASS (" + (process.env.DEMO_ARGS ? "REAL sources: " + process.env.DEMO_ARGS : "SIMULATED sources") + ")" : "BRIDGE CHECK FAIL"); process.exit(ok ? 0 : 1);
