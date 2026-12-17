// Minimal PNG centre-pixel decoder (8-bit RGBA, non-interlaced) shared by the real-capture checks.
import zlib from "node:zlib";

export function pngCenter(b: Buffer): [number, number, number] {
  if (b.subarray(1, 4).toString() !== "PNG") throw new Error("not a PNG");
  let o = 8, w = 0, h = 0; const idat: Buffer[] = [];
  while (o < b.length) {
    const n = b.readUInt32BE(o), t = b.subarray(o + 4, o + 8).toString();
    const d = b.subarray(o + 8, o + 8 + n);
    if (t === "IHDR") { w = d.readUInt32BE(0); h = d.readUInt32BE(4); if (d[8] !== 8 || d[9] !== 6 || d[12] !== 0) throw new Error("expected 8-bit RGBA non-interlaced"); }
    if (t === "IDAT") idat.push(d);
    o += 12 + n;
  }
  const raw = zlib.inflateSync(Buffer.concat(idat)), bpp = 4, stride = w * bpp;
  const rows: Buffer[] = [];
  for (let y = 0; y < h; y++) {
    const f = raw[y * (stride + 1)], line = Buffer.from(raw.subarray(y * (stride + 1) + 1, (y + 1) * (stride + 1)));
    const up = y ? rows[y - 1] : Buffer.alloc(stride);
    for (let x = 0; x < stride; x++) {
      const a = x >= bpp ? line[x - bpp] : 0, c = x >= bpp ? up[x - bpp] : 0;
      const p = f === 0 ? 0 : f === 1 ? a : f === 2 ? up[x] : f === 3 ? (a + up[x]) >> 1
        : (() => { const pa = Math.abs(up[x] - c), pb = Math.abs(a - c), pc = Math.abs(a + up[x] - 2 * c); return pa <= pb && pa <= pc ? a : pb <= pc ? up[x] : c; })();
      line[x] = (line[x] + p) & 255;
    }
    rows.push(line);
  }
  const m = rows[h >> 1], i = (w >> 1) * bpp;
  return [m[i], m[i + 1], m[i + 2]];
}
