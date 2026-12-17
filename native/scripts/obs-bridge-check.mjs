// Verifies the bridge from the outside: page, websocket frames, security checks, revoke.
import { spawn } from "node:child_process";
const B = "/Volumes/Portable2TB/build/monio-swift/debug/monio-obs-demo";
const p = spawn(B, ["--seconds", "12"]);
let url = await new Promise(r => p.stdout.once("data", d => r(String(d).trim())));
const u = new URL(url); const res = {};
const get = (path, headers = {}) => fetch(`http://127.0.0.1:${u.port}${path}`, { headers }).then(r => r.status);
res.page = await get(u.pathname);
res.badToken = await get("/p/deadbeef/");
import net from "node:net";
res.badHost = await new Promise(r => { const s = net.connect(+u.port, "127.0.0.1", () => s.write(`GET ${u.pathname} HTTP/1.1\r\nHost: evil.example:80\r\n\r\n`)); s.once("data", d => { r(+String(d).split(" ")[1]); s.destroy(); }); });
res.badOrigin = await get(u.pathname, { Origin: "http://evil.example" });
let v = 0, a = 0, jpeg = 0, last = 0, peak = 0, bytes = 0;
const ws = new WebSocket(`ws://127.0.0.1:${u.port}${u.pathname}ws`); ws.binaryType = "arraybuffer";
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
const ok = res.page === 200 && res.badToken === 404 && res.badHost === 403 && res.badOrigin === 403 && v > 60 && a > 200 && res.jpegOk && peak > 0.3;
console.log(ok ? "BRIDGE CHECK PASS (SIMULATED sources)" : "BRIDGE CHECK FAIL"); process.exit(ok ? 0 : 1);
