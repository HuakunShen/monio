// The page OBS loads. Plain HTML + JS, no external resources. Video: JPEG over WebSocket -> canvas. Audio: float32
// PCM over WebSocket -> AudioWorklet ring buffer. Both are played with the same fixed delay so picture and sound stay
// aligned: each packet carries the capture time, and the page maps it to a local play time = first-arrival offset + DELAY.
enum BridgePage {
  static func html() -> String {
    return """
<!doctype html><meta charset="utf-8"><title>Monio</title>
<style>html,body{margin:0;height:100%;background:transparent;overflow:hidden}canvas{width:100%;height:100%;object-fit:contain;display:block}
#st{position:fixed;left:8px;bottom:8px;font:12px -apple-system,sans-serif;color:#fff;background:#000a;padding:3px 8px;border-radius:10px;display:none}</style>
<canvas id="c"></canvas><div id="st"></div>
<script>
const DELAY=120; let WANT_AUDIO=false; // ms of play-out delay shared by video and audio
const cv=document.getElementById('c'),g=cv.getContext('2d'),st=document.getElementById('st');
let base=null; // performance.now() - captureTimeMs, set on first packet
function note(t){st.textContent=t;st.style.display=t?'block':'none'}
let actx=null,node=null;
async function initAudio(rate,ch){
  if(actx)return;
  actx=new AudioContext({sampleRate:rate,latencyHint:'interactive'});
  const src=`class R extends AudioWorkletProcessor{constructor(){super();this.q=[];this.cur=null;this.pos=0;this.ch=\(2);
   this.port.onmessage=e=>{this.q.push(e.data);while(this.q.length>60)this.q.shift()}}
   process(i,o){const out=o[0];const n=out[0].length;for(let s=0;s<n;s++){
     if(!this.cur||this.pos>=this.cur.frames){this.cur=this.q.shift()||null;this.pos=0}
     if(this.cur){for(let c=0;c<out.length;c++)out[c][s]=this.cur.d[this.pos*this.cur.ch+Math.min(c,this.cur.ch-1)];this.pos++}
     else{for(let c=0;c<out.length;c++)out[c][s]=0}}return true}}
   registerProcessor('r',R)`;
  await actx.audioWorklet.addModule(URL.createObjectURL(new Blob([src],{type:'text/javascript'})));
  node=new AudioWorkletNode(actx,'r',{outputChannelCount:[2]});node.connect(actx.destination);
  if(actx.state!=='running')actx.resume();
}
const vq=[];let vid=0;
function draw(){const now=performance.now();
  while(vq.length&&vq[0].t<=now){const f=vq.shift();if(vq.length&&vq[0].t<=now)continue;
    if(cv.width!==f.w||cv.height!==f.h){cv.width=f.w;cv.height=f.h}g.drawImage(f.bmp,0,0);f.bmp.close&&f.bmp.close()}
  requestAnimationFrame(draw)}
requestAnimationFrame(draw);
function connect(){
  const tok=location.hash.slice(1);if(!tok){note('Monio: missing token');return}
  const ws=new WebSocket('ws://'+location.host+'/ws',['monio.'+tok]);ws.binaryType='arraybuffer';
  ws.onopen=()=>note('');
  ws.onclose=()=>{note('Monio: reconnecting');setTimeout(connect,1000)};
  ws.onmessage=async ev=>{
    if(typeof ev.data==='string'){try{const h=JSON.parse(ev.data);WANT_AUDIO=!!h.audio}catch(e){}return}
    const dv=new DataView(ev.data),kind=dv.getUint8(0);
    const pts=Number(dv.getBigUint64(1))/1e6; // ms
    if(base===null)base=performance.now()-pts;
    const playAt=base+pts+DELAY;
    if(kind===1){const w=dv.getUint32(9),h=dv.getUint32(13);
      const bmp=await createImageBitmap(new Blob([ev.data.slice(17)],{type:'image/jpeg'}));
      vq.push({t:playAt,w,h,bmp});while(vq.length>8){vq.shift().bmp.close()}}
    else if(kind===2&&WANT_AUDIO){const rate=dv.getUint32(9),ch=dv.getUint16(13),frames=dv.getUint32(15);
      await initAudio(rate,ch);
      const d=new Float32Array(ev.data.slice(19,19+frames*ch*4));
      // hold audio until its play time so it lines up with video
      const wait=playAt-performance.now();
      if(wait>1)setTimeout(()=>node.port.postMessage({d,frames,ch}),wait);else node.port.postMessage({d,frames,ch});}
  };
}
connect();
</script>
"""
  }
}
