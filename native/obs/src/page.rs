//! The static HTML+JS page served by the OBS bridge (verbatim parity with `Page.swift`).

/// Returns the plain HTML + JS Browser Source page.
///
/// The page contains no token and no media; the token arrives in `location.hash`
/// and is presented in the `Sec-WebSocket-Protocol` subprotocol `monio.<token>`.
pub(crate) fn html() -> &'static str {
    concat!(
        "<!doctype html><meta charset=\"utf-8\"><title>Monio</title>\n",
        "<style>html,body{margin:0;height:100%;background:transparent;overflow:hidden}canvas{width:100%;height:100%;object-fit:contain;display:block}\n",
        "#st{position:fixed;left:8px;bottom:8px;font:12px -apple-system,sans-serif;color:#fff;background:#000a;padding:3px 8px;border-radius:10px;display:none}</style>\n",
        "<canvas id=\"c\"></canvas><div id=\"st\"></div>\n",
        "<script>\n",
        "const DELAY=120; let WANT_AUDIO=false; // ms of play-out delay shared by video and audio\n",
        "const cv=document.getElementById('c'),g=cv.getContext('2d'),st=document.getElementById('st');\n",
        "let base=null; // performance.now() - captureTimeMs, set on first packet\n",
        "function note(t){st.textContent=t;st.style.display=t?'block':'none'}\n",
        "let actx=null,node=null;\n",
        "async function initAudio(rate,ch){\n",
        "  if(actx)return;\n",
        "  actx=new AudioContext({sampleRate:rate,latencyHint:'interactive'});\n",
        "  const src=`class R extends AudioWorkletProcessor{constructor(){super();this.q=[];this.cur=null;this.pos=0;this.ch=2;\n",
        "   this.port.onmessage=e=>{this.q.push(e.data);while(this.q.length>60)this.q.shift()}}\n",
        "   process(i,o){const out=o[0];const n=out[0].length;for(let s=0;s<n;s++){\n",
        "     if(!this.cur||this.pos>=this.cur.frames){this.cur=this.q.shift()||null;this.pos=0}\n",
        "     if(this.cur){for(let c=0;c<out.length;c++)out[c][s]=this.cur.d[this.pos*this.cur.ch+Math.min(c,this.cur.ch-1)];this.pos++}\n",
        "     else{for(let c=0;c<out.length;c++)out[c][s]=0}}return true}}\n",
        "   registerProcessor('r',R)`;\n",
        "  await actx.audioWorklet.addModule(URL.createObjectURL(new Blob([src],{type:'text/javascript'})));\n",
        "  node=new AudioWorkletNode(actx,'r',{outputChannelCount:[2]});node.connect(actx.destination);\n",
        "  if(actx.state!=='running')actx.resume();\n",
        "}\n",
        "const vq=[];let vid=0;\n",
        "function draw(){const now=performance.now();\n",
        "  while(vq.length&&vq[0].t<=now){const f=vq.shift();if(vq.length&&vq[0].t<=now)continue;\n",
        "    if(cv.width!==f.w||cv.height!==f.h){cv.width=f.w;cv.height=f.h}g.drawImage(f.bmp,0,0);f.bmp.close&&f.bmp.close()}\n",
        "  requestAnimationFrame(draw)}\n",
        "requestAnimationFrame(draw);\n",
        "function connect(){\n",
        "  const tok=location.hash.slice(1);if(!tok){note('Monio: missing token');return}\n",
        "  const ws=new WebSocket('ws://'+location.host+'/ws',['monio.'+tok]);ws.binaryType='arraybuffer';\n",
        "  ws.onopen=()=>note('');\n",
        "  ws.onclose=()=>{note('Monio: reconnecting');setTimeout(connect,1000)};\n",
        "  ws.onmessage=async ev=>{\n",
        "    if(typeof ev.data==='string'){try{const h=JSON.parse(ev.data);WANT_AUDIO=!!h.audio}catch(e){}return}\n",
        "    const dv=new DataView(ev.data),kind=dv.getUint8(0);\n",
        "    const pts=Number(dv.getBigUint64(1))/1e6; // ms\n",
        "    if(base===null)base=performance.now()-pts;\n",
        "    const playAt=base+pts+DELAY;\n",
        "    if(kind===1){const w=dv.getUint32(9),h=dv.getUint32(13);\n",
        "      const bmp=await createImageBitmap(new Blob([ev.data.slice(17)],{type:'image/jpeg'}));\n",
        "      vq.push({t:playAt,w,h,bmp});while(vq.length>8){vq.shift().bmp.close()}}\n",
        "    else if(kind===2&&WANT_AUDIO){const rate=dv.getUint32(9),ch=dv.getUint16(13),frames=dv.getUint32(15);\n",
        "      await initAudio(rate,ch);\n",
        "      const d=new Float32Array(ev.data.slice(19,19+frames*ch*4));\n",
        "      // hold audio until its play time so it lines up with video\n",
        "      const wait=playAt-performance.now();\n",
        "      if(wait>1)setTimeout(()=>node.port.postMessage({d,frames,ch}),wait);else node.port.postMessage({d,frames,ch});}\n",
        "  };\n",
        "}\n",
        "connect();\n",
        "</script>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_matches_expected_structure() {
        let h = html();
        assert!(h.starts_with("<!doctype html><meta charset=\"utf-8\"><title>Monio</title>\n"));
        assert!(h.ends_with("</script>"));
        assert!(h.contains("this.ch=2;"));
        assert!(h.contains("new WebSocket('ws://'+location.host+'/ws',['monio.'+tok]);"));
        assert!(h.contains("ev.data.slice(17)"));
        assert!(h.contains("ev.data.slice(19,19+frames*ch*4)"));
    }
}
