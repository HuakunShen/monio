import { spawn } from "node:child_process";
const p = spawn(`${process.env.MONIO_BUILD_DIR ?? "/Volumes/Portable2TB/build"}/monio-swift/debug/monio-obs-demo`, ["--seconds","14"]);
const url = await new Promise(r => p.stdout.once("data", d => r(String(d).trim())));
const u = new URL(url), tok = u.hash.slice(1);
const ws = new WebSocket(`ws://127.0.0.1:${u.port}/ws`, ["monio."+tok]); ws.binaryType="arraybuffer";
const on=(pts)=>pts%1e9<1e8; const V=[],A=[];
ws.onmessage=e=>{ if(typeof e.data==="string")return; const d=new DataView(e.data),k=d.getUint8(0),pts=Number(d.getBigUint64(1));
 if(k===1) V.push(pts); if(k===2){ const f=new Float32Array(e.data.slice(19)); let pk=0; for(const x of f)pk=Math.max(pk,Math.abs(x)); A.push({pts,pk}); } };
await new Promise(r=>setTimeout(r,10000));
// first video frame pts per second where flash starts vs first audio chunk with click peak
const fv=V.filter((t,i)=>on(t)&&(i===0||!on(V[i-1]))).map(t=>t);
const ca=A.filter((a,i)=>a.pk>0.3&&(i===0||A[i-1].pk<=0.3)).map(a=>a.pts);
const off=[]; for(const c of ca){ const near=fv.reduce((b,t)=>Math.abs(t-c)<Math.abs(b-c)?t:b,fv[0]); if(Math.abs(near-c)<5e8) off.push((c-near)/1e6); }
off.sort((a,b)=>a-b);
console.log(JSON.stringify({flashes:fv.length,clicks:ca.length,pairs:off.length,offsetMs:{min:off[0],median:off[off.length>>1],max:off[off.length-1]}}));
p.kill(); process.exit(0);
